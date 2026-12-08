//! PhotoCraft Pro: the selection's contextual task bar. While a selection is active it floats
//! under the selection, as Photoshop's does: Select and Mask, Modify (Expand, Contract, Feather,
//! Smooth, Border), Invert, Create mask, Fill and Deselect, then the ••• menu. It takes the place
//! of the image layer's bar while there is a selection.

use craft::keymap::CommandRef;
use craft::theme::Variant;
use craft::ui::buttons::Button;
use craft::ui::canvas_controls::TaskBar;
use craft::ui::contract::{Bind, Entry, PopupKind, Props as _, Show as _, Trigger};
use craft::ui::menu::{Menu, PanelRow};
use photocraft_geom::Rect;
use serde_json::json;

use crate::PhotocraftApp;

/// The selection's bounds in document pixels, when there is one.
fn selection_bounds(app: &PhotocraftApp) -> Option<Rect> {
    let st = app.session.active()?;
    let b = st.doc.selection.as_ref()?.content_bounds();
    (b.x1 > b.x0 && b.y1 > b.y0).then_some(b)
}

/// Whether the bar shows: the task bar is on, nothing modal is open, and there is a selection.
fn wanted(app: &PhotocraftApp) -> bool {
    app.ui.panels.context_task_bar
        && !app.dialog_open()
        && app.ui.transform.is_none()
        && !(app.ui.tool == crate::state::Tool::Crop && app.canvas_tools.crop.tool.frame().is_some())
        && !(app.ui.tool.is_type() && app.ui.text_edit.is_some())
        && selection_bounds(app).is_some()
}

/// Whether the bar can show now (for `ui.inspect`).
pub fn eligible(app: &PhotocraftApp) -> bool {
    wanted(app)
}

/// Draws the bar under the selection. Returns whether it drew (the image bar then stays away).
pub fn draw(app: &mut PhotocraftApp, ui: &mut egui::Ui, area: egui::Rect) -> bool {
    if !wanted(app) {
        return false;
    }
    let (Some(b), Some(doc)) = (selection_bounds(app), app.session.active().map(|st| st.doc.id.0)) else { return false };
    let p = |x: f32, y: f32| craft::behavior::kurbo::Point::new(f64::from(x), f64::from(y));
    let corners = [p(b.x0 as f32, b.y0 as f32), p(b.x1 as f32, b.y0 as f32), p(b.x1 as f32, b.y1 as f32), p(b.x0 as f32, b.y1 as f32)];
    app.ui.enter_task_bar_context(crate::state::TaskBarContext::Selection { doc });
    let ctx = ui.ctx().clone();
    let mut place = app.ui.panels.task_bar;
    let mut run: Option<&'static str> = None;
    let shown = TaskBar::new(tl!("Contextual Task Bar"), &corners, Bind::bound(&mut place))
        .more_rows(vec![PanelRow::Command(CommandRef::with_params("window.panel.properties", json!({"show": true})))])
        .show(ui, area, |ui, cx| {
            if Button::new(tl!("Select and Mask")).show(ui).clicked() {
                run = Some("select.selectAndMask");
            }
            let modify = Button::new(tl!("Modify")).popup(PopupKind::Menu).show(ui);
            let entries = [
                Entry::new("select.modify.expand", tl!("Expand…").to_string()),
                Entry::new("select.modify.contract", tl!("Contract…").to_string()),
                Entry::new("select.modify.feather", tl!("Feather…").to_string()),
                Entry::new("select.modify.smooth", tl!("Smooth…").to_string()),
                Entry::new("select.modify.border", tl!("Border…").to_string()),
            ];
            if let Some(picked) = Menu::new(tl!("Modify").to_string()).opened_by(&modify, Trigger::Click).pick(ui, &entries).picked {
                run = ["select.modify.expand", "select.modify.contract", "select.modify.feather", "select.modify.smooth", "select.modify.border"]
                    .into_iter()
                    .find(|id| picked == *id);
            }
            for (label, id) in [(tl!("Invert"), "select.inverse"), (tl!("Create mask"), "layer.layerMask.revealSelection"), (tl!("Fill"), "edit.fill")] {
                if Button::new(label).enabled(crate::menus::is_enabled(app, id)).show(ui).clicked() {
                    run = Some(id);
                }
            }
            if Button::new(tl!("Deselect")).variant(Variant::PRIMARY).show(ui).clicked() {
                run = Some("select.deselect");
            }
            cx.more_menu(ui);
        });
    app.ui.panels.task_bar = place;
    if let Some(id) = run
        && let Err(e) = crate::menus::invoke(app, &ctx, id, json!({}))
    {
        crate::notices::error(app, e);
    }
    if shown.output.hide {
        app.ui.panels.context_task_bar = false;
        return true;
    }
    let r = shown.output.rect;
    app.ui.task_bar_shown = Some([r.min.x, r.min.y, r.max.x, r.max.y]);
    true
}
