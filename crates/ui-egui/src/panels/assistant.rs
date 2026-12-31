//! PhotoCraft Pro: the Assistant panel. A chat with an AI model that operates PhotoCraft through the
//! same tools outside agents use ([`crate::assistant`]). The model runs on this computer (Ollama,
//! LM Studio, llama.cpp or another OpenAI-style server) or in the cloud (Anthropic, OpenAI or
//! another OpenAI-style service, with the person's own key); the panel says which, and so whether
//! the project and screenshots leave the computer.
//!
//! Plain egui widgets: each control is in the accessibility tree with its visible label.

use egui::{RichText, vec2};

use crate::PhotocraftApp;

#[cfg(target_arch = "wasm32")]
pub(crate) fn body(_app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    ui.label(tl!("The assistant runs in the desktop app."));
}

/// The providers offered, as (prefs value, shown name).
const PROVIDERS: [(&str, &str); 6] = [
    ("ollama", "On this computer: Ollama"),
    ("lmStudio", "On this computer: LM Studio"),
    ("local", "On this computer: other server"),
    ("anthropic", "Cloud: Claude (Anthropic)"),
    ("openai", "Cloud: OpenAI"),
    ("cloud", "Cloud: other service"),
];

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn body(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let dim = ui.visuals().weak_text_color();
    settings_bar(app, ui);
    if app.assistant.settings_open {
        settings(app, ui);
    }
    let local = crate::assistant::is_local(&app.assistant.prefs().clone());
    let where_text = if local {
        tl!("Runs on this computer: your project and screenshots stay here.")
    } else {
        tl!("Runs in the cloud: your messages, project details and screenshots are sent to the provider.")
    };
    ui.label(RichText::new(where_text).small().color(dim));
    if let Some(notice) = app.assistant.notice.clone() {
        ui.label(RichText::new(notice).small());
    }
    ui.separator();

    let input_h = 64.0;
    let approval_h = if app.assistant.approval.is_some() { 64.0 } else { 0.0 };
    let list_h = (ui.available_height() - input_h - approval_h - 12.0).max(40.0);
    transcript(app, ui, list_h);
    approval(app, ui);
    input(app, ui);
}

#[cfg(not(target_arch = "wasm32"))]
fn settings_bar(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let mut prefs = app.assistant.prefs().clone();
    ui.horizontal(|ui| {
        let shown = PROVIDERS.iter().find(|(k, _)| *k == prefs.provider).map_or(PROVIDERS[0].1, |(_, v)| *v);
        // the model's location, as a menu of the providers (its button shows the one in use)
        ui.menu_button(format!("{} ⏷", crate::i18n::t(shown)), |ui| {
            for (k, v) in PROVIDERS {
                if ui.selectable_value(&mut prefs.provider, k.to_string(), crate::i18n::t(v)).clicked() {
                    ui.close();
                }
            }
        });
        let hint = crate::assistant::provider(&prefs).model;
        let mut model = prefs.model.clone();
        let r =
            ui.add(egui::TextEdit::singleline(&mut model).hint_text(if hint.is_empty() { tl!("model name").to_string() } else { hint }).desired_width(140.0));
        if r.changed() {
            prefs.model = model;
        }
        let r = ui.selectable_label(app.assistant.settings_open, "⚙").on_hover_text(tl!("Assistant settings"));
        if r.clicked() {
            app.assistant.settings_open = !app.assistant.settings_open;
        }
        let r = ui.button(tl!("New chat"));
        if r.clicked() {
            app.assistant.new_chat();
        }
    });
    save(app, prefs);
}

#[cfg(not(target_arch = "wasm32"))]
fn save(app: &mut PhotocraftApp, prefs: crate::assistant::AssistantPrefs) {
    if let Err(e) = app.assistant.set_prefs(prefs) {
        app.assistant.notice = Some(format!("{}: {e}", tl!("Could not save the assistant settings")));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn settings(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let mut prefs = app.assistant.prefs().clone();
    let default_url = crate::assistant::provider(&crate::assistant::AssistantPrefs { base_url: String::new(), ..prefs.clone() }).base_url;
    egui::Grid::new("assistant-settings").num_columns(2).spacing(vec2(8.0, 4.0)).show(ui, |ui| {
        ui.label(tl!("Address"));
        let mut url = prefs.base_url.clone();
        let r = ui.add(egui::TextEdit::singleline(&mut url).hint_text(default_url).desired_width(240.0));
        if r.changed() {
            prefs.base_url = url;
        }
        ui.end_row();
        if crate::assistant::needs_key(&prefs) {
            ui.label(tl!("API key"));
            ui.horizontal(|ui| {
                let source = crate::assistant::key_source(&prefs.provider);
                let hint = match source {
                    Some("environment") => tl!("set in the environment"),
                    Some(_) => tl!("saved in the system's credential store"),
                    None => tl!("paste your key"),
                };
                ui.add(egui::TextEdit::singleline(&mut app.assistant.key_draft).password(true).hint_text(hint).desired_width(180.0));
                let r = ui.button(if app.assistant.key_draft.is_empty() && source == Some("store") { tl!("Forget") } else { tl!("Save key") });
                if r.clicked() {
                    let key = std::mem::take(&mut app.assistant.key_draft);
                    app.assistant.notice = Some(match crate::assistant::save_key(&prefs.provider, &key) {
                        Ok(()) if key.trim().is_empty() => tl!("The API key was removed.").to_string(),
                        Ok(()) => tl!("The API key is saved in the system's credential store.").to_string(),
                        Err(e) => format!("{}: {e}", tl!("Could not save the API key")),
                    });
                }
            });
            ui.end_row();
        }
        ui.label("");
        ui.checkbox(&mut prefs.vision, tl!("Send screenshots (the model reads images)"));
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut prefs.confirm_all, tl!("Ask before every change"));
        ui.end_row();
    });
    if matches!(prefs.provider.as_str(), "anthropic" | "openai") && !prefs.vision {
        // these cloud models all read images
        prefs.vision = true;
    }
    save(app, prefs);
}

#[cfg(not(target_arch = "wasm32"))]
fn transcript(app: &mut PhotocraftApp, ui: &mut egui::Ui, height: f32) {
    use crate::assistant::Line;
    let (text, dim, danger) = (ui.visuals().text_color(), ui.visuals().weak_text_color(), ui.visuals().error_fg_color);
    egui::ScrollArea::vertical().id_salt("assistant-transcript").max_height(height).min_scrolled_height(height).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        if app.assistant.lines.is_empty() {
            ui.label(RichText::new(tl!("Ask the assistant to edit for you: \"cut the first clip at 3 seconds\", \"add a cross dissolve between every clip\", \"make the title bigger and centre it\".")).color(dim));
        }
        let lines = app.assistant.lines.clone();
        for line in &lines {
            match line {
                Line::User(s) => ui.add(egui::Label::new(RichText::new(s).strong().color(text)).wrap()),
                Line::Reply(s) => ui.add(egui::Label::new(RichText::new(s).color(text)).wrap()),
                Line::Tool { detail, ok, summary, .. } => {
                    let mark = match ok {
                        None => "…",
                        Some(true) => "✓",
                        Some(false) => "✗",
                    };
                    let colour = if *ok == Some(false) { danger } else { dim };
                    ui.add(egui::Label::new(RichText::new(format!("{mark} {detail}")).small().monospace().color(colour)).wrap()).on_hover_text(summary.as_str())
                }
                Line::Error(s) => ui.add(egui::Label::new(RichText::new(format!("{}: {s}", tl!("Problem"))).color(danger)).wrap()),
            };
            ui.add_space(4.0);
        }
        if app.assistant.busy() && app.assistant.approval.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tl!("Working…")).color(dim));
            });
        }
    });
    // the newest reply, for screen readers: a polite live region away from the person's focus
    if let Some(text) = app.assistant.announce.take() {
        let id = egui::Id::unique("assistant-announce");
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_live(egui::accesskit::Live::Polite);
            node.set_label(text);
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn approval(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let Some(summary) = app.assistant.approval.as_ref().map(|a| a.summary.clone()) else { return };
    let accent = ui.visuals().selection.stroke.color;
    egui::Frame::group(ui.style()).stroke(egui::Stroke::new(1.0, accent)).show(ui, |ui| {
        ui.label(RichText::new(tl!("The assistant wants to run:")).strong());
        ui.label(RichText::new(&summary).monospace().small());
        ui.horizontal(|ui| {
            let r = ui.button(tl!("Allow"));
            if r.clicked() {
                app.assistant.answer(true);
            }
            let r = ui.button(tl!("Don't allow"));
            if r.clicked() {
                app.assistant.answer(false);
            }
        });
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn input(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let busy = app.assistant.busy();
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 70.0).max(80.0);
        let r = ui.add(
            egui::TextEdit::multiline(&mut app.assistant.input)
                .id_salt("assistant-input")
                .hint_text(tl!("Message the assistant (Enter sends, Shift+Enter for a new line)"))
                .desired_rows(2)
                .desired_width(w),
        );
        let enter = r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        if busy {
            let b = ui.button(tl!("Stop"));
            if b.clicked() {
                app.assistant.stop();
            }
        } else {
            let b = ui.button(tl!("Send"));
            if b.clicked() || enter {
                // Enter has already put a line break in the text
                let text = std::mem::take(&mut app.assistant.input);
                let prefs = app.assistant.prefs().clone();
                app.assistant.send(text, &prefs, ui.ctx());
                r.request_focus();
            }
        }
    });
}
