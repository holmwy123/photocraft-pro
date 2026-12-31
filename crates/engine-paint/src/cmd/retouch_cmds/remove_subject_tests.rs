//! PhotoCraft Pro: Remove from a selection (`fromSelection`) and Edit > Remove Subject.

use super::*;

/// A 128 × 96 document: dark above y 48, light below, with a bright 24 × 24 block across the
/// boundary at 52..76 × 36..60.
fn scene() -> Session {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 128, "height": 96, "depth": 8, "mode": "rgb"})).unwrap();
    s.edit("setup", |doc, active| {
        let b = doc.bounds();
        let surf = doc.layer_mut(active.unwrap()).unwrap().surface_mut().unwrap();
        let fmt = surf.format();
        let mut data = Vec::new();
        for y in b.y0..b.y1 {
            for x in b.x0..b.x1 {
                let c = if (52..76).contains(&x) && (36..60).contains(&y) {
                    [1.0, 0.9, 0.1, 1.0]
                } else if y < 48 {
                    [0.2, 0.25, 0.3, 1.0]
                } else {
                    [0.7, 0.65, 0.6, 1.0]
                };
                data.extend(photocraft_raster::from_rgba(&fmt, c));
            }
        }
        surf.write_region(b, &data);
        Ok(())
    })
    .unwrap();
    s
}

fn red(s: &Session, x: i32, y: i32) -> f32 {
    let d = s.active().unwrap();
    let surf = d.doc.layer(d.active_layer.unwrap()).unwrap().surface().unwrap();
    photocraft_raster::to_rgba(&surf.format(), &Region::read(surf, Rect::new(x, y, x + 1, y + 1)).data)[0]
}

/// The selected block is replaced by its surroundings, the boundary behind it carried straight
/// across, and the grown rim takes the block's edge too.
#[test]
fn a_selection_is_removed_with_the_edge_behind_it() {
    let mut s = scene();
    s.execute("select.rect", json!({"x": 52, "y": 36, "width": 24, "height": 24})).unwrap();
    s.execute("paint.remove", json!({"fromSelection": true})).unwrap();
    for x in (52..76).step_by(4) {
        assert!(red(&s, x, 44) < 0.4, "above the boundary at x {x} is dark again: {}", red(&s, x, 44));
        assert!(red(&s, x, 52) > 0.5 && red(&s, x, 52) < 0.85, "below it is light again at x {x}: {}", red(&s, x, 52));
    }
    assert_eq!(s.active().unwrap().history.undo_label(), Some("Remove Tool"));
    s.execute("select.deselect", json!({})).unwrap();
    assert!(s.execute("paint.remove", json!({"fromSelection": true})).is_err(), "nothing selected: an error, not a no-op");
    assert!(s.execute("edit.removeSelectedArea", json!({})).is_err(), "the menu command needs a selection too");
}

/// Edit > Remove Selected Area is the same removal as `fromSelection`.
#[test]
fn remove_selected_area_removes_the_selection() {
    let mut s = scene();
    s.execute("select.rect", json!({"x": 52, "y": 36, "width": 24, "height": 24})).unwrap();
    s.execute("edit.removeSelectedArea", json!({})).unwrap();
    assert!(red(&s, 64, 44) < 0.4 && red(&s, 64, 52) < 0.85, "the block is gone");
}

/// Remove Subject finds the bright block and removes it in one command: no trace of its colour
/// is left.
#[test]
fn remove_subject_finds_and_removes_the_subject() {
    let mut s = scene();
    s.execute("edit.removeSubject", json!({"ai": false})).unwrap();
    let mut worst = 0.0f32;
    for y in (34..62).step_by(2) {
        for x in (50..78).step_by(2) {
            let d = s.active().unwrap();
            let surf = d.doc.layer(d.active_layer.unwrap()).unwrap().surface().unwrap();
            let px = photocraft_raster::to_rgba(&surf.format(), &Region::read(surf, Rect::new(x, y, x + 1, y + 1)).data);
            // the block's yellow: a high red and green with little blue
            worst = worst.max(px[1] - px[2]);
        }
    }
    assert!(worst < 0.3, "the subject's colour is gone ({worst:.2})");
}
