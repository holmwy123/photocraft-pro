//! PhotoCraft Pro: the in-app AI assistant. The Assistant panel ([`crate::panels::assistant`])
//! sends the person's message to a worker thread, which asks the chosen model
//! ([`filmcraft_assistant`]) and runs the tools it calls. Every tool is a control request on the
//! assistant's own control channel, running the same methods outside agents reach through `photocraft-cli mcp`, so the
//! assistant can do whatever they can: run any engine command, inspect the project, look at the
//! window and use the UI. Commands that write, move or delete files, or quit, wait for the
//! person's approval in the panel (every change does, with "Ask before every change").
//!
//! API keys come from the environment (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
//! `OPENROUTER_API_KEY`) or the system's credential store, never from a settings file. The other
//! settings are kept in `assistant.json` in the settings folder, outside the preferences, so
//! agents (which can set preferences) cannot point the assistant at another server.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use craft::automation::{ControlChannel, ControlRequest};
use photocraft_assistant::{Event, Msg, Provider, ProviderKind, Setup, ToolHost, ToolOutput, ToolSpec};
use serde_json::{Value, json};

/// One line of the panel's transcript.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    User(String),
    Reply(String),
    Tool { name: String, detail: String, ok: Option<bool>, summary: String },
    Error(String),
}

/// A tool call waiting for the person's yes or no.
pub struct Approval {
    pub summary: String,
    pub answer: Sender<bool>,
}

enum FromWorker {
    Event(Event),
    Approve(Approval),
    Finished { history: Vec<Msg>, result: Result<(), String> },
}

/// The assistant's conversation and its worker.
#[derive(Default)]
pub struct Assistant {
    pub lines: Vec<Line>,
    pub input: String,
    history: Vec<Msg>,
    worker: Option<Worker>,
    pub approval: Option<Approval>,
    /// The panel's settings section is open.
    pub settings_open: bool,
    /// The key being typed in settings (moved into the credential store on Save).
    pub key_draft: String,
    /// The newest reply, announced to screen readers once.
    pub announce: Option<String>,
    /// A message about the settings (a key saved, a file that could not be written).
    pub notice: Option<String>,
    /// The assistant's own control channel (its own screenshot queue and waiters); `app/control.rs`
    /// runs it beside the transport's, with the person's file authority rather than the agents'.
    pub(crate) channel: Option<ControlChannel>,
    control_tx: Option<Sender<ControlRequest>>,
    /// The settings, loaded from `assistant.json` on first use.
    prefs: Option<AssistantPrefs>,
}

/// The Assistant panel's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AssistantPrefs {
    /// `ollama`, `lmStudio`, `local` (another OpenAI-style server here), `anthropic`, `openai`,
    /// `cloud` (another OpenAI-style service).
    pub provider: String,
    /// The API root for `local` and `cloud`, or a changed address for the others ("" = default).
    pub base_url: String,
    pub model: String,
    /// Send screenshots to the model (it must read images).
    pub vision: bool,
    /// Ask before every change, not only before writing files.
    pub confirm_all: bool,
    /// Most model requests in one turn.
    pub max_steps: u32,
}

impl Default for AssistantPrefs {
    fn default() -> Self {
        Self { provider: "ollama".into(), base_url: String::new(), model: String::new(), vision: false, confirm_all: false, max_steps: 40 }
    }
}

fn prefs_file() -> Option<std::path::PathBuf> {
    photocraft_engine::installed_profiles::user_dir().and_then(|p| p.parent().map(|d| d.join("assistant.json")))
}

struct Worker {
    rx: Receiver<FromWorker>,
    cancel: Arc<AtomicBool>,
}

impl Assistant {
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }

    /// The settings (read from disk the first time).
    pub fn prefs(&mut self) -> &AssistantPrefs {
        self.prefs.get_or_insert_with(|| prefs_file().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
    }

    /// Change the settings and save them; an error names why the file could not be written.
    pub fn set_prefs(&mut self, prefs: AssistantPrefs) -> Result<(), String> {
        if self.prefs.as_ref() == Some(&prefs) {
            return Ok(());
        }
        self.prefs = Some(prefs.clone());
        let Some(path) = prefs_file() else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, serde_json::to_vec_pretty(&prefs).unwrap_or_default()).map_err(|e| e.to_string())
    }

    /// Settings for tests and the first run, without reading or writing the file.
    pub fn set_prefs_in_memory(&mut self, prefs: AssistantPrefs) {
        self.prefs = Some(prefs);
    }

    pub fn stop(&mut self) {
        if let Some(w) = &self.worker {
            w.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(a) = self.approval.take() {
            let _ = a.answer.send(false);
        }
    }

    /// Forget the conversation (stopping a running turn first).
    pub fn new_chat(&mut self) {
        self.stop();
        self.worker = None;
        self.lines.clear();
        self.history.clear();
    }

    /// Send `text` to the model configured in `prefs`.
    pub fn send(&mut self, text: String, prefs: &AssistantPrefs, ctx: &egui::Context) {
        let text = text.trim().to_string();
        if text.is_empty() || self.busy() {
            return;
        }
        self.lines.push(Line::User(text.clone()));
        let provider = provider(prefs);
        if self.control_tx.is_none() {
            let (tx, rx) = channel();
            self.control_tx = Some(tx);
            self.channel = Some(ControlChannel::new(rx));
        }
        let mut history = std::mem::take(&mut self.history);
        history.push(Msg::user(text));
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let host = AppTools {
            control: self.control_tx.clone().unwrap_or_else(|| channel().0),
            out: tx.clone(),
            ctx: ctx.clone(),
            confirm_all: prefs.confirm_all,
            cancel: cancel.clone(),
        };
        let max_steps = prefs.max_steps.clamp(1, 200) as usize;
        let ctx = ctx.clone();
        let stop = cancel.clone();
        let spawned = std::thread::Builder::new().name("assistant".into()).spawn(move || {
            let mut host = host;
            let http = photocraft_assistant::UreqHttp::default();
            let tools = tools();
            let setup = Setup { http: &http, provider: &provider, system: SYSTEM, tools: &tools, max_steps };
            let events = tx.clone();
            let repaint = ctx.clone();
            let result = photocraft_assistant::run_turn(&setup, &mut host, &mut history, &stop, &mut |e| {
                let _ = events.send(FromWorker::Event(e));
                repaint.request_repaint();
            });
            let _ = tx.send(FromWorker::Finished { history, result });
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.worker = Some(Worker { rx, cancel }),
            Err(e) => self.lines.push(Line::Error(format!("could not start the assistant: {e}"))),
        }
    }

    /// Take in what the worker reported since the last frame.
    pub fn poll(&mut self) {
        let Some(w) = &self.worker else { return };
        let msgs: Vec<FromWorker> = w.rx.try_iter().collect();
        for m in msgs {
            match m {
                FromWorker::Event(Event::Text(t)) => {
                    self.announce = Some(t.clone());
                    self.lines.push(Line::Reply(t));
                }
                FromWorker::Event(Event::ToolCall { name, args }) => {
                    self.lines.push(Line::Tool { detail: describe(&name, &args), name, ok: None, summary: String::new() })
                }
                FromWorker::Event(Event::ToolResult { name, ok, summary }) => {
                    if let Some(Line::Tool { name: n, ok: slot @ None, summary: s, .. }) =
                        self.lines.iter_mut().rev().find(|l| matches!(l, Line::Tool { ok: None, .. }))
                        && *n == name
                    {
                        *slot = Some(ok);
                        *s = summary;
                    }
                }
                FromWorker::Event(Event::Step(_)) => {}
                FromWorker::Approve(a) => self.approval = Some(a),
                FromWorker::Finished { history, result } => {
                    self.history = history;
                    self.worker = None;
                    self.approval = None;
                    if let Err(e) = result {
                        self.lines.push(Line::Error(e.clone()));
                        self.announce = Some(e);
                    }
                }
            }
        }
    }

    pub fn answer(&mut self, yes: bool) {
        if let Some(a) = self.approval.take() {
            let _ = a.answer.send(yes);
        }
    }
}

/// The provider `prefs` choose, with its key.
pub fn provider(prefs: &AssistantPrefs) -> Provider {
    let mut p = match prefs.provider.as_str() {
        "anthropic" => Provider::anthropic(),
        "openai" => Provider::openai(),
        "lmStudio" => Provider::local_lm_studio(),
        "local" => Provider { base_url: "http://localhost:8080/v1".into(), ..Provider::local_ollama() },
        "cloud" => Provider { base_url: String::new(), ..Provider::openai() },
        _ => Provider::local_ollama(),
    };
    if !prefs.base_url.trim().is_empty() {
        p.base_url = prefs.base_url.trim().to_string();
    }
    if !prefs.model.trim().is_empty() {
        p.model = prefs.model.trim().to_string();
    }
    if matches!(prefs.provider.as_str(), "ollama" | "lmStudio" | "local" | "cloud") || !prefs.base_url.is_empty() {
        p.vision = prefs.vision;
    }
    p.api_key = key(&prefs.provider);
    p
}

/// Whether a provider runs on this computer.
pub fn is_local(prefs: &AssistantPrefs) -> bool {
    provider(prefs).is_local()
}

pub fn needs_key(prefs: &AssistantPrefs) -> bool {
    let p = provider(prefs);
    p.kind == ProviderKind::Anthropic || !p.is_local()
}

const KEYRING_SERVICE: &str = "PhotoCraft Pro assistant";

fn env_key(provider: &str) -> Option<String> {
    let names: &[&str] = match provider {
        "anthropic" => &["ANTHROPIC_API_KEY"],
        "openai" => &["OPENAI_API_KEY"],
        "cloud" => &["OPENROUTER_API_KEY", "OPENAI_API_KEY"],
        _ => &[],
    };
    names.iter().find_map(|n| std::env::var(n).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
}

/// The key for `provider`: the environment's, else the credential store's.
pub fn key(provider: &str) -> Option<String> {
    env_key(provider).or_else(|| keyring::Entry::new(KEYRING_SERVICE, provider).ok()?.get_password().ok())
}

/// Where the key for `provider` comes from, for the settings line.
pub fn key_source(provider: &str) -> Option<&'static str> {
    if env_key(provider).is_some() {
        Some("environment")
    } else if keyring::Entry::new(KEYRING_SERVICE, provider).ok().and_then(|e| e.get_password().ok()).is_some() {
        Some("store")
    } else {
        None
    }
}

/// Keep `key` for `provider` in the system's credential store (empty: forget it).
pub fn save_key(provider: &str, key: &str) -> Result<(), String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, provider).map_err(|e| e.to_string())?;
    if key.trim().is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        entry.set_password(key.trim()).map_err(|e| e.to_string())
    }
}

/// Runs the model's tool calls as control requests on the app's queue.
struct AppTools {
    control: Sender<ControlRequest>,
    out: Sender<FromWorker>,
    ctx: egui::Context,
    confirm_all: bool,
    cancel: Arc<AtomicBool>,
}

impl AppTools {
    fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let (req, rx) = ControlRequest::new(method, params);
        self.control.send(req).map_err(|_| "the app is closing".to_string())?;
        self.ctx.request_repaint();
        let reply = rx.recv_timeout(Duration::from_secs(180)).map_err(|_| format!("{method} did not answer in time"))?;
        if reply.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(reply.get("error").and_then(Value::as_str).unwrap_or("failed").to_string());
        }
        Ok(reply.get("result").cloned().unwrap_or(reply))
    }

    /// Ask the person in the panel; `false` when they say no or stop.
    fn approve(&self, summary: String) -> bool {
        let (tx, rx) = channel();
        if self.out.send(FromWorker::Approve(Approval { summary, answer: tx })).is_err() {
            return false;
        }
        self.ctx.request_repaint();
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(yes) => return yes,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !self.cancel.load(Ordering::Relaxed) => {}
                Err(_) => return false,
            }
        }
    }

    fn run_command(&self, id: &str, params: Value) -> ToolOutput {
        if id == "app.quit" || id == "file.exit" {
            return ToolOutput::error("the assistant may not quit PhotoCraft");
        }
        if (self.confirm_all || writes_files(id)) && !self.approve(format!("{id} {}", compact(&params))) {
            return ToolOutput::error("the person did not allow this command; ask them or do something else");
        }
        result(self.request("engine.execute", json!({"command": id, "params": params})))
    }
}

/// Commands that write, move or delete files on disk, or leave the project: these wait for the
/// person's approval.
pub fn writes_files(id: &str) -> bool {
    const WORDS: [&str; 12] = ["save", "export", "render", "close", "revert", "delete", "trash", "consolidate", "collect", "transcode", "move", "rename"];
    let lower = id.to_ascii_lowercase();
    let file_cmd = lower.starts_with("file.") && !lower.starts_with("file.import") && !lower.starts_with("file.new");
    (file_cmd && WORDS.iter().any(|w| lower.contains(w)))
        || lower.contains("fromdisk")
        || lower.contains("deletemodel")
        || lower.starts_with("selfupdate")
        || lower.starts_with("update.")
}

fn result(r: Result<Value, String>) -> ToolOutput {
    match r {
        Ok(v) => ToolOutput::text(if v.is_null() { "done".into() } else { v.to_string() }),
        Err(e) => ToolOutput::error(e),
    }
}

fn compact(v: &Value) -> String {
    if v.is_null() || v.as_object().is_some_and(serde_json::Map::is_empty) { String::new() } else { photocraft_assistant::clip(&v.to_string(), 300) }
}

/// The tool call as one line for the transcript.
fn describe(name: &str, args: &Value) -> String {
    match name {
        "run_command" => format!("{} {}", args.get("id").and_then(Value::as_str).unwrap_or("?"), compact(args.get("params").unwrap_or(&Value::Null))),
        "run_commands" => format!("{} commands", args.get("steps").and_then(Value::as_array).map_or(0, Vec::len)),
        _ => compact(args),
    }
}

impl ToolHost for AppTools {
    fn call(&mut self, name: &str, args: &Value) -> ToolOutput {
        let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
        match name {
            "find_commands" => match self.request("engine.commands", json!({})) {
                Ok(list) => ToolOutput::text(find_commands(&list, s("query"), args.get("enabled_only").and_then(Value::as_bool).unwrap_or(false))),
                Err(e) => ToolOutput::error(e),
            },
            "run_command" => self.run_command(s("id"), args.get("params").cloned().unwrap_or(json!({}))),
            "run_commands" => {
                let mut out = Vec::new();
                for step in args.get("steps").and_then(Value::as_array).into_iter().flatten() {
                    let id = step.get("id").and_then(Value::as_str).unwrap_or("");
                    let r = self.run_command(id, step.get("params").cloned().unwrap_or(json!({})));
                    let failed = r.is_error;
                    out.push(format!("{id}: {}{}", if failed { "error: " } else { "" }, photocraft_assistant::clip(&r.text, 2000)));
                    if failed {
                        out.push("stopped at the first error".into());
                        break;
                    }
                }
                ToolOutput::text(out.join("\n"))
            }
            "inspect" => match s("what") {
                "ui" => result(self.request("ui.inspect", json!({}))),
                _ => result(self.request("engine.execute", json!({"command": "document.inspect", "params": {}}))),
            },
            "screenshot" => {
                let params = match args.get("window").and_then(Value::as_u64) {
                    Some(w) => json!({"window": w}),
                    None => json!({}),
                };
                match self.request("ui.screenshot", params) {
                    Ok(v) => match v.get("base64").and_then(Value::as_str) {
                        Some(png) => {
                            ToolOutput { text: format!("screenshot {}×{}", v["width"], v["height"]), png_base64: Some(png.to_string()), is_error: false }
                        }
                        None => ToolOutput::error("the screenshot came back without a picture"),
                    },
                    Err(e) => ToolOutput::error(e),
                }
            }
            "ui" => {
                let method = s("method");
                if !method.starts_with("ui.") || matches!(method, "ui.menu.invoke" | "ui.gpu.simulateLoss") {
                    return ToolOutput::error("`method` must be a ui.* control method (use run_command for menu commands)");
                }
                if self.confirm_all
                    && !matches!(method, "ui.inspect" | "ui.screenshot" | "ui.menu.list")
                    && !self.approve(format!("{method} {}", compact(&args["params"])))
                {
                    return ToolOutput::error("the person did not allow this");
                }
                result(self.request(method, args.get("params").cloned().unwrap_or(json!({}))))
            }
            other => ToolOutput::error(format!("unknown tool `{other}`")),
        }
    }
}

/// Commands whose id, label or menu has every word of `query`, one per line.
pub fn find_commands(list: &Value, query: &str, enabled_only: bool) -> String {
    let words: Vec<String> = query.split_whitespace().map(str::to_ascii_lowercase).collect();
    let mut lines = Vec::new();
    let mut total = 0;
    for c in list.as_array().into_iter().flatten() {
        let hay = format!("{} {} {}", c["id"].as_str().unwrap_or(""), c["label"].as_str().unwrap_or(""), c["menu"]).to_ascii_lowercase();
        let enabled = c["enabled"].as_bool().unwrap_or(true);
        if !words.iter().all(|w| hay.contains(w.as_str())) || (enabled_only && !enabled) {
            continue;
        }
        total += 1;
        if lines.len() < 80 {
            let params = c["params"].as_str().filter(|p| *p != "{}" && !p.is_empty()).map(|p| format!(" params {p}")).unwrap_or_default();
            lines.push(format!(
                "{} — {}{}{}",
                c["id"].as_str().unwrap_or(""),
                c["label"].as_str().unwrap_or(""),
                params,
                if enabled { "" } else { " (not available now)" }
            ));
        }
    }
    if total > lines.len() {
        lines.push(format!("… {} more; narrow the query", total - lines.len()));
    }
    if lines.is_empty() { format!("no command matches `{query}`") } else { lines.join("\n") }
}

const SYSTEM: &str = "You are the assistant inside PhotoCraft Pro, an image editor. You operate the app for the person with tools, and do the work yourself instead of explaining how.\n\
Every action in PhotoCraft is a command: menu items, adjustments, filters, layers, selections, masks, type, transforms. Find commands with find_commands (search words such as 'curves', 'gaussian blur', 'new layer', 'select subject'), then run them with run_command {id, params}. Params follow the shape find_commands shows.\n\
Before editing, inspect the document to learn its size, layers (with ids), selection and active layer.\n\
For tools that paint or drag on the canvas (brush, eraser, gradient, clone stamp, lasso, move), use the ui tool with ui.pointer {tool, events: [{kind: down|move|up, x, y, pressure?}]} in document pixels, after setting colours or brush settings with commands or ui.set.\n\
After a visible change, check it: inspect again, or take a screenshot when you can see images. If a result is wrong, undo with run_command edit.undo and try another way.\n\
Commands that write or delete files wait for the person's approval; if they say no, don't retry it. Never claim something worked unless a tool result shows it did. Keep replies short: say what you did, or what you need from the person.";

/// The tools the model is offered.
pub fn tools() -> Vec<ToolSpec> {
    let t = |name: &str, description: &str, schema: Value| ToolSpec { name: name.into(), description: description.into(), schema };
    vec![
        t(
            "find_commands",
            "Search PhotoCraft's commands (every menu item, adjustment, filter and edit) by words in their id, label or menu. Returns id, label, params shape and whether each can run now.",
            json!({"type": "object", "properties": {"query": {"type": "string", "description": "words to match, e.g. 'hue saturation' or 'layer mask'; empty lists everything"}, "enabled_only": {"type": "boolean"}}, "required": ["query"]}),
        ),
        t(
            "run_command",
            "Run one PhotoCraft command by id with its params. Edits are undoable (edit.undo).",
            json!({"type": "object", "properties": {"id": {"type": "string"}, "params": {"type": "object"}}, "required": ["id"]}),
        ),
        t(
            "run_commands",
            "Run several commands in order, stopping at the first error.",
            json!({"type": "object", "properties": {"steps": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"}, "params": {"type": "object"}}, "required": ["id"]}}}, "required": ["steps"]}),
        ),
        t(
            "inspect",
            "Read state as JSON: 'document' (size, mode, layers with ids, selection, active layer) or 'ui' (tool, panels, views, dialogs, windows).",
            json!({"type": "object", "properties": {"what": {"type": "string", "enum": ["document", "ui"]}}, "required": ["what"]}),
        ),
        t(
            "screenshot",
            "A picture of the PhotoCraft window, or of document window `window`.",
            json!({"type": "object", "properties": {"window": {"type": "integer"}}}),
        ),
        t(
            "ui",
            "Call a ui.* control method: ui.pointer {tool?, events: [{kind, x, y, pressure?}]} to paint or drag on the canvas in document pixels, ui.set {tool?, zoom?, ...}, ui.click {x, y, button?, count?}, ui.key {key}, ui.type {text}, ui.wheel, ui.dialog.open/set/confirm/cancel, ui.window.open.",
            json!({"type": "object", "properties": {"method": {"type": "string"}, "params": {"type": "object"}}, "required": ["method"]}),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_writing_commands_wait_for_approval() {
        for id in ["file.save", "file.saveAs", "file.export.quickExport", "file.close", "file.revert", "ai.deleteModel"] {
            assert!(writes_files(id), "{id}");
        }
        for id in ["edit.undo", "file.new", "image.adjustments.curves", "layer.new"] {
            assert!(!writes_files(id), "{id}");
        }
    }

    #[test]
    fn find_commands_matches_every_word_and_flags_unavailable_ones() {
        let list = json!([
            {"id": "edit.rippleDelete", "label": "Ripple Delete", "menu": ["Edit"], "params": "{}", "enabled": false},
            {"id": "edit.undo", "label": "Undo", "menu": ["Edit"], "params": "{}", "enabled": true},
            {"id": "clip.speed", "label": "Speed/Duration…", "menu": ["Clip"], "params": "{\"speed\":num}", "enabled": true},
        ]);
        let r = find_commands(&list, "ripple delete", false);
        assert!(r.contains("edit.rippleDelete") && r.contains("not available") && !r.contains("edit.undo"));
        assert!(!find_commands(&list, "ripple", true).contains("rippleDelete"));
        assert!(find_commands(&list, "speed", false).contains("params {\"speed\":num}"));
        assert!(find_commands(&list, "nothing", false).starts_with("no command"));
    }

    #[test]
    fn local_providers_need_no_key() {
        let local = AssistantPrefs::default();
        assert!(is_local(&local) && !needs_key(&local));
        let cloud = AssistantPrefs { provider: "anthropic".into(), ..AssistantPrefs::default() };
        assert!(!is_local(&cloud) && needs_key(&cloud));
        let lan = AssistantPrefs { provider: "local".into(), base_url: "http://127.0.0.1:9000/v1".into(), model: "m".into(), ..AssistantPrefs::default() };
        let p = provider(&lan);
        assert_eq!((p.base_url.as_str(), p.model.as_str()), ("http://127.0.0.1:9000/v1", "m"));
    }
}
