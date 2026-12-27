//! Files on Android: reads and writes go straight to storage, and a pick (Open, Save, a folder)
//! waits for the user in an in-app browser of the phone's storage, drawn at the end of every pass.
//!
//! Android's own document picker hands back content URIs through a Java callback, and this app has
//! no Java code, so it browses paths instead. Paths outside the app's own folder need the "All files
//! access" permission (Settings › Apps › PhotoCraft › Permissions › Files); without it a folder
//! reads as empty, and the browser says how to allow it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use craft::host::{FileError, Files, PendingPick, PickId, PickKind, PickRequest, Picked, WriteIntent};
use photocraft_ui_egui::i18n::t;

/// The phone's shared storage.
const STORAGE: &str = "/storage/emulated/0";

/// The browser's shortcuts: a name and a folder under [`STORAGE`].
const PLACES: [(&str, &str); 5] = [("Pictures", "Pictures"), ("Camera", "DCIM"), ("Downloads", "Download"), ("Documents", "Documents"), ("Phone", "")];

/// One pick waiting for the user.
struct Pending {
    id: PickId,
    request: PickRequest,
    /// The folder shown.
    dir: PathBuf,
    /// The file name typed (Save).
    name: String,
    /// The files ticked (Open several).
    ticked: Vec<PathBuf>,
    /// For a Save that carries its bytes: written to the chosen path before it answers.
    bytes: Option<Vec<u8>>,
    /// What went wrong last (a write that failed).
    error: Option<String>,
}

#[derive(Default)]
struct State {
    next: u64,
    pending: Vec<Pending>,
    answered: Vec<(PickId, Picked)>,
    /// The folder each purpose last chose.
    last: HashMap<String, PathBuf>,
}

/// The app's [`Files`] service.
pub(crate) struct AndroidFiles {
    state: Mutex<State>,
    ctx: egui::Context,
}

impl AndroidFiles {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        Self { state: Mutex::default(), ctx }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn queue(&self, request: PickRequest, bytes: Option<Vec<u8>>) -> PickId {
        let mut st = self.state();
        st.next += 1;
        let id = PickId(st.next);
        let dir = request
            .directory
            .clone()
            .or_else(|| st.last.get(&request.purpose).cloned())
            .or_else(|| request.default_directory.clone())
            .filter(|d| d.is_dir())
            .unwrap_or_else(|| first_place());
        let name = request.file_name.clone().unwrap_or_default();
        st.pending.push(Pending { id, request, dir, name, ticked: Vec::new(), bytes, error: None });
        drop(st);
        self.ctx.request_repaint();
        id
    }

    /// Answers the oldest pick and remembers its folder.
    fn answer_first(&self, picked: Picked) {
        let mut st = self.state();
        if st.pending.is_empty() {
            return;
        }
        let p = st.pending.remove(0);
        let folder = match &picked {
            Picked::Paths(paths) => paths.first().map(|f| if f.is_dir() { f.clone() } else { f.parent().map_or_else(|| p.dir.clone(), Path::to_path_buf) }),
            Picked::Saved { path, .. } => path.parent().map(Path::to_path_buf),
            _ => None,
        };
        if let Some(folder) = folder {
            st.last.insert(p.request.purpose.clone(), folder);
        }
        st.answered.push((p.id, picked));
        drop(st);
        self.ctx.request_repaint();
    }
}

/// The first shortcut folder that exists, else the app's own home.
fn first_place() -> PathBuf {
    PLACES
        .iter()
        .map(|(_, sub)| Path::new(STORAGE).join(sub))
        .find(|d| d.is_dir())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl Files for AndroidFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        self.queue(request, None)
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        let mut st = self.state();
        let at = st.answered.iter().position(|(i, _)| *i == id)?;
        Some(st.answered.remove(at).1)
    }

    fn forget(&self, id: PickId) {
        let mut st = self.state();
        st.pending.retain(|p| p.id != id);
        st.answered.retain(|(i, _)| *i != id);
    }

    fn pending_pick(&self) -> Option<PendingPick> {
        self.state().pending.first().map(|p| PendingPick { request: p.request.clone(), sheet: false })
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        std::fs::read(path).map_err(FileError::from)
    }

    fn write(&self, path: &Path, bytes: &[u8], _intent: WriteIntent) -> Result<bool, FileError> {
        crate::android::write_atomic(path, bytes).map_err(|e| FileError::from(std::io::Error::other(e)))?;
        Ok(false)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn last_folder(&self, purpose: &str) -> Option<PathBuf> {
        self.state().last.get(purpose).cloned()
    }

    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        self.queue(request, Some(bytes))
    }

    fn can_pick(&self) -> bool {
        true
    }

    fn browser_saves(&self) -> bool {
        false
    }

    fn answer_next(&self, picked: Picked) -> Result<(), FileError> {
        self.answer_first(picked);
        Ok(())
    }
}

/// Draws the browser at the end of every pass while a pick waits.
pub(crate) fn install_browser(ctx: &egui::Context, files: Arc<AndroidFiles>) {
    ctx.on_end_pass("photocraft-android-files", Arc::new(move |ctx| show(ctx, &files)));
}

/// One entry of the folder shown.
struct Entry {
    path: PathBuf,
    name: String,
    dir: bool,
}

/// The folder's entries a pick may use: folders, then files of the pick's types (all files when
/// it names none), each by name. `Err` when the folder can't be read.
fn entries(dir: &Path, request: &PickRequest) -> std::io::Result<Vec<Entry>> {
    let exts: Vec<&str> = request.filters.iter().flat_map(|f| f.extensions.iter().map(String::as_str)).collect();
    let mut out: Vec<Entry> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let dir = path.is_dir();
            let keep = dir
                || (request.kind != PickKind::Folder
                    && (exts.is_empty()
                        || exts.contains(&"*")
                        || path.extension().and_then(|x| x.to_str()).is_some_and(|x| exts.iter().any(|e| e.eq_ignore_ascii_case(x)))));
            keep.then_some(Entry { path, name, dir })
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

/// What a tap in the browser decided.
enum Act {
    Go(PathBuf),
    Answer(Picked),
    SaveTo(PathBuf),
}

fn show(ctx: &egui::Context, files: &AndroidFiles) {
    let mut act = None;
    {
        let mut st = files.state();
        let Some(p) = st.pending.first_mut() else { return };
        let screen = ctx.content_rect();
        let size = egui::vec2((screen.width() - 24.0).clamp(240.0, 760.0), (screen.height() - 24.0).clamp(200.0, 620.0));
        let title = p.request.title.clone().unwrap_or_else(|| {
            match p.request.kind {
                PickKind::Open | PickKind::OpenMany => t("Open"),
                PickKind::Save => t("Save"),
                PickKind::Folder => t("Choose a Folder"),
            }
            .to_string()
        });
        egui::Window::new(title)
            .id(egui::Id::new("photocraft-android-files"))
            .collapsible(false)
            .resizable(false)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| act = browser(ui, p, size));
    }
    match act {
        Some(Act::Go(dir)) => {
            if let Some(p) = files.state().pending.first_mut() {
                p.dir = dir;
                p.ticked.clear();
            }
        }
        Some(Act::Answer(picked)) => files.answer_first(picked),
        Some(Act::SaveTo(path)) => {
            let bytes = files.state().pending.first_mut().and_then(|p| p.bytes.take());
            let written = bytes.map_or(Ok(()), |b| crate::android::write_atomic(&path, &b));
            match written {
                Ok(()) => files.answer_first(Picked::Saved { path, file_type: None }),
                Err(e) => {
                    if let Some(p) = files.state().pending.first_mut() {
                        p.error = Some(e);
                    }
                }
            }
        }
        None => {}
    }
}

/// The browser's contents; returns what a tap decided.
fn browser(ui: &mut egui::Ui, p: &mut Pending, size: egui::Vec2) -> Option<Act> {
    // finger-sized targets
    ui.spacing_mut().interact_size.y = 40.0;
    ui.spacing_mut().button_padding = egui::vec2(12.0, 8.0);
    ui.set_min_size(size);
    let mut act = None;
    ui.horizontal_wrapped(|ui| {
        for (label, sub) in PLACES {
            let dir = Path::new(STORAGE).join(sub);
            if ui.selectable_label(p.dir == dir, t(label)).clicked() {
                act = Some(Act::Go(dir));
            }
        }
    });
    ui.horizontal(|ui| {
        let up = p.dir.parent().map(Path::to_path_buf);
        if ui.add_enabled(up.is_some(), egui::Button::new(format!("⬆ {}", t("Up")))).clicked() {
            act = up.map(Act::Go);
        }
        ui.add(egui::Label::new(p.dir.display().to_string()).truncate());
    });
    ui.separator();
    let save = p.request.kind == PickKind::Save;
    let footer = if save || p.request.kind != PickKind::Open { 104.0 } else { 56.0 };
    let listing = entries(&p.dir, &p.request);
    egui::ScrollArea::vertical().max_height((ui.available_height() - footer).max(80.0)).auto_shrink([false, false]).show(ui, |ui| match &listing {
        Err(_) => {
            ui.label(t("PhotoCraft can't read this folder."));
            ui.label(t("To open and save photos, allow file access: Settings › Apps › PhotoCraft › Permissions › Files › Allow management of all files."));
        }
        Ok(list) if list.is_empty() => {
            ui.weak(t("Nothing here."));
        }
        Ok(list) => {
            for e in list {
                let ticked = p.ticked.contains(&e.path);
                let label = if e.dir {
                    format!("📁  {}", e.name)
                } else if ticked {
                    format!("☑  {}", e.name)
                } else {
                    format!("🖼  {}", e.name)
                };
                let r = ui.add_sized([ui.available_width(), 40.0], egui::Button::selectable(ticked || (save && p.name == e.name), label));
                if !r.clicked() {
                    continue;
                }
                act = match (e.dir, p.request.kind) {
                    (true, _) => Some(Act::Go(e.path.clone())),
                    (false, PickKind::Open) => Some(Act::Answer(Picked::Paths(vec![e.path.clone()]))),
                    (false, PickKind::OpenMany) => {
                        if ticked {
                            p.ticked.retain(|x| x != &e.path);
                        } else {
                            p.ticked.push(e.path.clone());
                        }
                        None
                    }
                    (false, PickKind::Save) => {
                        p.name = e.name.clone();
                        None
                    }
                    (false, PickKind::Folder) => None,
                };
            }
        }
    });
    ui.separator();
    if save {
        ui.horizontal(|ui| {
            ui.label(t("Name:"));
            ui.add_sized([ui.available_width(), 40.0], egui::TextEdit::singleline(&mut p.name));
        });
    }
    if let Some(e) = &p.error {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
    ui.horizontal(|ui| {
        if ui.button(t("Cancel")).clicked() {
            act = Some(Act::Answer(Picked::Cancelled));
        }
        match p.request.kind {
            PickKind::OpenMany => {
                if ui.add_enabled(!p.ticked.is_empty(), egui::Button::new(t("Open"))).clicked() {
                    act = Some(Act::Answer(Picked::Paths(p.ticked.clone())));
                }
            }
            PickKind::Folder => {
                if ui.button(t("Use This Folder")).clicked() {
                    act = Some(Act::Answer(Picked::Paths(vec![p.dir.clone()])));
                }
            }
            PickKind::Save => {
                let name = p.name.trim();
                if ui.add_enabled(!name.is_empty(), egui::Button::new(t("Save"))).clicked() {
                    act = Some(Act::SaveTo(p.dir.join(with_extension(name, p.request.suggested_extension.as_deref()))));
                }
            }
            PickKind::Open => {}
        }
    });
    act
}

/// `name`, with `ext` added when it has no extension of its own.
fn with_extension(name: &str, ext: Option<&str>) -> String {
    match ext {
        Some(ext) if Path::new(name).extension().is_none() => format!("{name}.{}", ext.trim_start_matches('.')),
        _ => name.to_string(),
    }
}
