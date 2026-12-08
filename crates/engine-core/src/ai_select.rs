//! AI selection: Select Subject and Object Selection backed by SAM 2.1 (`photocraft-segment`).
//!
//! The classical Select Subject (`photocraft_algo::segment::subject`) finds where the subject
//! probably is; SAM 2.1 then cuts it out cleanly. The heuristic's result seeds the prompts (an
//! interior point or three for the subject, a few points just outside it for what is not), and the
//! model's mask is sharpened against the picture's own edges. If the model does not agree with the
//! heuristic at all, the heuristic's result is kept, so a selection is never worse than before.
//!
//! The model loads on first use, sits in memory (video memory on a GPU) for
//! [`IDLE_SECONDS`], and is freed after that, so it holds nothing while you edit. Builds without
//! the `ai-select` feature keep the commands and say the feature is not in the build; so does a
//! machine that has not downloaded a checkpoint yet.

use std::path::PathBuf;

use photocraft_algo::selection::Region;
use photocraft_geom::Rect;
use serde_json::{Value, json};

use crate::commands::CommandSpec;
use crate::{EngineError, Result, Session};

/// The model is freed after this long without use.
pub const IDLE_SECONDS: u64 = 120;

/// Where the checkpoints live: `Models` beside the settings folder's `Profiles`.
pub fn models_dir() -> Option<PathBuf> {
    crate::installed_profiles::user_dir().and_then(|p| p.parent().map(|d| d.join("Models")))
}

/// What a selection is prompted with, in document pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prompt {
    /// Points on what is to be selected.
    pub inside: Vec<(f32, f32)>,
    /// Points on what is not.
    pub outside: Vec<(f32, f32)>,
}

/// Interior and exterior prompt points for the subject a classical pass found: the deepest
/// interior cells of the region (up to three, well apart), and the cells farthest from it (up to
/// three) plus any frame corner it does not cover. `None` for an empty region.
pub fn prompt_from_region(region: &Region, canvas: Rect) -> Option<Prompt> {
    const G: usize = 48;
    let (cw, ch) = (canvas.width().max(1) as f32, canvas.height().max(1) as f32);
    let cell = |gx: usize, gy: usize| -> (i32, i32) {
        (canvas.x0 + ((gx as f32 + 0.5) / G as f32 * cw) as i32, canvas.y0 + ((gy as f32 + 0.5) / G as f32 * ch) as i32)
    };
    let inside: Vec<bool> = (0..G * G).map(|i| region.at(cell(i % G, i / G).0, cell(i % G, i / G).1) >= 0.5).collect();
    if !inside.iter().any(|v| *v) {
        return None;
    }
    // Chamfer distance to the other side of the boundary, for both sides.
    let depth = |want: bool| -> Vec<f32> {
        let far = (G * 2) as f32;
        let mut d: Vec<f32> = inside.iter().map(|v| if *v == want { far } else { 0.0 }).collect();
        for y in 0..G {
            for x in 0..G {
                let i = y * G + x;
                if d[i] == 0.0 {
                    continue;
                }
                let mut best = d[i];
                if x > 0 {
                    best = best.min(d[i - 1] + 1.0);
                }
                if y > 0 {
                    best = best.min(d[i - G] + 1.0);
                    if x > 0 {
                        best = best.min(d[i - G - 1] + 1.4);
                    }
                    if x + 1 < G {
                        best = best.min(d[i - G + 1] + 1.4);
                    }
                }
                d[i] = best;
            }
        }
        for y in (0..G).rev() {
            for x in (0..G).rev() {
                let i = y * G + x;
                if d[i] == 0.0 {
                    continue;
                }
                let mut best = d[i];
                if x + 1 < G {
                    best = best.min(d[i + 1] + 1.0);
                }
                if y + 1 < G {
                    best = best.min(d[i + G] + 1.0);
                    if x + 1 < G {
                        best = best.min(d[i + G + 1] + 1.4);
                    }
                    if x > 0 {
                        best = best.min(d[i + G - 1] + 1.4);
                    }
                }
                d[i] = best;
            }
        }
        d
    };
    let pick = |d: &[f32], count: usize, apart: f32, min_depth: f32| -> Vec<(f32, f32)> {
        let mut order: Vec<usize> = (0..G * G).filter(|i| d[*i] >= min_depth && d[*i] < (G * 2) as f32).collect();
        order.sort_by(|a, b| d[*b].partial_cmp(&d[*a]).unwrap_or(std::cmp::Ordering::Equal));
        let mut out: Vec<(usize, usize)> = Vec::new();
        for i in order {
            let (x, y) = (i % G, i / G);
            if out.iter().all(|(ox, oy)| (((x as f32 - *ox as f32).powi(2) + (y as f32 - *oy as f32).powi(2)).sqrt()) >= apart) {
                out.push((x, y));
                if out.len() == count {
                    break;
                }
            }
        }
        out.into_iter()
            .map(|(x, y)| {
                let (px, py) = cell(x, y);
                (px as f32, py as f32)
            })
            .collect()
    };
    let into = depth(true);
    let from = depth(false);
    let mut p = Prompt { inside: pick(&into, 3, 10.0, 2.0), outside: pick(&from, 3, 8.0, 2.0) };
    if p.inside.is_empty() {
        p.inside = pick(&into, 1, 1.0, 1.0);
    }
    for (gx, gy) in [(0, 0), (G - 1, 0), (0, G - 1), (G - 1, G - 1)] {
        if !inside[gy * G + gx] {
            let (px, py) = cell(gx, gy);
            p.outside.push((px as f32, py as f32));
        }
    }
    (!p.inside.is_empty()).then_some(p)
}

/// Prompts for a rectangle the user dragged around an object: points inside it, and points just
/// outside its corners.
pub fn prompt_from_rect(rect: Rect, canvas: Rect) -> Prompt {
    let (w, h) = (rect.width() as f32, rect.height() as f32);
    let (cx, cy) = (rect.x0 as f32 + w / 2.0, rect.y0 as f32 + h / 2.0);
    let inside = vec![(cx, cy), (cx - w / 4.0, cy), (cx + w / 4.0, cy), (cx, cy - h / 4.0), (cx, cy + h / 4.0)];
    let (mx, my) = ((w * 0.08).max(2.0), (h * 0.08).max(2.0));
    let outside = [
        (rect.x0 as f32 - mx, rect.y0 as f32 - my),
        (rect.x1 as f32 + mx, rect.y0 as f32 - my),
        (rect.x0 as f32 - mx, rect.y1 as f32 + my),
        (rect.x1 as f32 + mx, rect.y1 as f32 + my),
    ]
    .into_iter()
    .filter(|(x, y)| *x >= canvas.x0 as f32 && *y >= canvas.y0 as f32 && *x < canvas.x1 as f32 && *y < canvas.y1 as f32)
    .collect();
    Prompt { inside, outside }
}

/// How much of `a` and `b` (both coverage) overlap: intersection over union at ½ coverage, on
/// a coarse grid over `canvas`.
pub fn agreement(a: &Region, b: &Region, canvas: Rect) -> f32 {
    const G: usize = 64;
    let (cw, ch) = (canvas.width().max(1) as f32, canvas.height().max(1) as f32);
    let (mut both, mut either) = (0u32, 0u32);
    for gy in 0..G {
        for gx in 0..G {
            let x = canvas.x0 + ((gx as f32 + 0.5) / G as f32 * cw) as i32;
            let y = canvas.y0 + ((gy as f32 + 0.5) / G as f32 * ch) as i32;
            let (ia, ib) = (a.at(x, y) >= 0.5, b.at(x, y) >= 0.5);
            both += u32::from(ia && ib);
            either += u32::from(ia || ib);
        }
    }
    if either == 0 { 0.0 } else { both as f32 / either as f32 }
}

/// Settings and state for the commands: which model, whether a checkpoint is on disk.
pub fn model_id() -> &'static str {
    #[cfg(feature = "ai-select")]
    {
        photocraft_segment::models::DEFAULT_MODEL
    }
    #[cfg(not(feature = "ai-select"))]
    {
        "sam2.1-large"
    }
}

/// Whether AI selection can run now: this build has it and the checkpoint is downloaded.
pub fn ready() -> bool {
    imp::ready()
}

/// Cut `prompt`'s object out of `sampler`'s picture. `Ok(None)`: the model found nothing there.
pub fn segment(sampler: &dyn photocraft_algo::segment::Sampler, canvas: Rect, prompt: &Prompt) -> Result<Option<Region>> {
    imp::segment(sampler, canvas, prompt)
}

/// Whether a model is in memory (for status displays).
pub fn loaded() -> Option<String> {
    imp::loaded()
}

/// Free the model now.
pub fn unload() {
    imp::unload();
}

pub fn specs() -> Vec<CommandSpec> {
    macro_rules! spec {
        ($id:literal, $label:literal, $menu:expr, $params:literal, $run:expr) => {
            CommandSpec { id: $id, label: $label, menu: $menu, shortcut: None, params: $params, enabled: |_| Ok(()), run: $run, journal: false }
        };
    }
    vec![
        spec!(
            "ai.models",
            "AI Selection Models",
            &[],
            "{} (the AI selection model: whether this build has it, whether it is downloaded, what is in memory)",
            models
        ),
        spec!(
            "ai.downloadModel",
            "Download AI Selection Model…",
            &["Select"],
            "{} (downloads Meta's SAM 2.1 checkpoint, about 900 MB, once; Select Subject and Object Selection then use it; a background job)",
            download
        ),
        spec!("ai.unload", "Unload AI Selection Model", &[], "{} (frees the model from memory now; it also frees itself when unused)", |_, _| {
            unload();
            Ok(json!({"loaded": null}))
        }),
    ]
}

fn models(_: &mut Session, _: &Value) -> Result<Value> {
    Ok(json!({
        "available": imp::AVAILABLE,
        "model": model_id(),
        "downloaded": ready(),
        "loaded": loaded(),
        "folder": models_dir().map(|p| p.display().to_string()),
        "approxMegabytes": imp::APPROX_MB,
        "reason": if imp::AVAILABLE { Value::Null } else { json!("AI selection is not in this build (built without the `ai-select` feature)") },
    }))
}

fn download(s: &mut Session, _: &Value) -> Result<Value> {
    if !imp::AVAILABLE {
        return Err(EngineError::Other("AI selection is not in this build (built without the `ai-select` feature)".into()));
    }
    let dir = models_dir().ok_or_else(|| EngineError::Other("there is no settings folder to keep the model in".into()))?;
    if ready() {
        return Ok(json!({"downloaded": true, "already": true}));
    }
    crate::jobs::run(
        s,
        "Downloading the AI selection model",
        false,
        move |ctx| {
            imp::download(&dir, &|done, total| {
                ctx.progress(if total == 0 { 0.0 } else { done as f32 / total as f32 }, "Downloading");
                !ctx.cancelled()
            })
        },
        |_, ()| Ok(json!({"downloaded": true})),
    )
}

#[cfg(not(feature = "ai-select"))]
mod imp {
    use super::{EngineError, Prompt, Rect, Region, Result};

    pub const AVAILABLE: bool = false;
    pub const APPROX_MB: u32 = 0;

    pub fn ready() -> bool {
        false
    }
    pub fn segment(_: &dyn photocraft_algo::segment::Sampler, _: Rect, _: &Prompt) -> Result<Option<Region>> {
        Err(EngineError::Other("AI selection is not in this build".into()))
    }
    pub fn download(_: &std::path::Path, _: &dyn Fn(u64, u64) -> bool) -> Result<()> {
        Err(EngineError::Other("AI selection is not in this build".into()))
    }
    pub fn loaded() -> Option<String> {
        None
    }
    pub fn unload() {}
}

#[cfg(feature = "ai-select")]
mod imp {
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use photocraft_segment::models::{self, ModelInfo};
    use photocraft_segment::{Embedding, Point, Sam2, Weights};

    use super::{EngineError, IDLE_SECONDS, Prompt, Rect, Region, Result, models_dir};

    pub const AVAILABLE: bool = true;
    pub const APPROX_MB: u32 = 898;

    /// The longest side of the picture the model looks at (it resizes to its own input anyway).
    const WORK_SIDE: usize = 1536;

    struct Encoded {
        key: u64,
        emb: Embedding,
        rgb: Vec<u8>,
        w: usize,
        h: usize,
    }

    struct Host {
        sam: Arc<Sam2>,
        model: &'static ModelInfo,
        device: &'static str,
        last_used: Instant,
        encoded: Option<Arc<Encoded>>,
    }

    static HOST: Mutex<Option<Host>> = Mutex::new(None);

    fn host() -> MutexGuard<'static, Option<Host>> {
        HOST.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn info() -> &'static ModelInfo {
        models::find(models::DEFAULT_MODEL).unwrap_or(&models::MODELS[3])
    }

    pub fn ready() -> bool {
        models_dir().is_some_and(|d| models::installed(&d, info()))
    }

    pub fn loaded() -> Option<String> {
        host().as_ref().map(|h| format!("{} on the {}", h.model.name, h.device))
    }

    pub fn unload() {
        *host() = None;
    }

    pub fn download(dir: &std::path::Path, progress: &dyn Fn(u64, u64) -> bool) -> Result<()> {
        models::download(dir, info(), &mut |done, total| progress(done, total)).map(|_| ()).map_err(|e| EngineError::Other(e.to_string()))
    }

    /// Frees the model once it has sat unused for [`IDLE_SECONDS`]; ends with it.
    fn watch_idle() {
        let _ = std::thread::Builder::new().name("photocraft-ai-idle".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let mut g = host();
                match g.as_ref() {
                    None => return,
                    Some(h) if h.last_used.elapsed() >= Duration::from_secs(IDLE_SECONDS) => {
                        *g = None;
                        return;
                    }
                    Some(_) => {}
                }
            }
        });
    }

    /// The model, loaded if it is not yet.
    fn model() -> Result<Arc<Sam2>> {
        if let Some(h) = host().as_mut() {
            h.last_used = Instant::now();
            return Ok(h.sam.clone());
        }
        let dir = models_dir().ok_or_else(|| EngineError::Other("there is no settings folder to keep the model in".into()))?;
        let m = info();
        if !models::installed(&dir, m) {
            return Err(EngineError::Other(format!("{} isn't downloaded yet (about {} MB): run ai.downloadModel first", m.name, m.approx_mb)));
        }
        let ws = Weights::from_pytorch_file(&models::path(&dir, m)).map_err(|e| EngineError::Other(e.to_string()))?;
        let (device, label) = photocraft_segment::pick_device(true).ok_or_else(|| EngineError::Other("no device to run AI selection on".into()))?;
        let sam = Arc::new(Sam2::load(&ws, (m.config)(), &device).map_err(|e| EngineError::Other(e.to_string()))?);
        *host() = Some(Host { sam: sam.clone(), model: m, device: label, last_used: Instant::now(), encoded: None });
        watch_idle();
        Ok(sam)
    }

    /// FNV-1a over the picture, to tell whether the encoded one is still the one asked about.
    fn hash(rgb: &[u8], w: usize, h: usize) -> u64 {
        let mut x = 0xcbf2_9ce4_8422_2325u64 ^ ((w as u64) << 32 | h as u64);
        for b in rgb {
            x = (x ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
        x
    }

    pub fn segment(sampler: &dyn photocraft_algo::segment::Sampler, canvas: Rect, prompt: &Prompt) -> Result<Option<Region>> {
        if prompt.inside.is_empty() {
            return Ok(None);
        }
        let sam = model()?;
        let (cw, ch) = (canvas.width().max(1) as usize, canvas.height().max(1) as usize);
        let step = cw.max(ch).div_ceil(WORK_SIDE).max(1);
        let img = sampler.rgb_scaled(canvas, step);
        let (w, h) = (img.w, img.h);
        let rgb: Vec<u8> = img.px.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)).collect();
        let key = hash(&rgb, w, h);
        let cached = host().as_ref().and_then(|h| h.encoded.clone()).filter(|e| e.key == key);
        let enc = match cached {
            Some(e) => e,
            None => {
                let x = sam.preprocess(&rgb, w, h).map_err(|e| EngineError::Other(e.to_string()))?;
                let e = Arc::new(Encoded { key, emb: sam.encode_tensor(x), rgb, w, h });
                if let Some(host) = host().as_mut() {
                    host.encoded = Some(e.clone());
                }
                e
            }
        };
        let side = sam.config.image_size as f32;
        let to_model = |(x, y): (f32, f32)| -> (f32, f32) {
            let (px, py) = ((x - canvas.x0 as f32) / step as f32, (y - canvas.y0 as f32) / step as f32);
            ((px / enc.w as f32 * side).clamp(0.0, side - 1.0), (py / enc.h as f32 * side).clamp(0.0, side - 1.0))
        };
        let mut points: Vec<Point> = prompt.inside.iter().map(|p| to_model(*p)).map(|(x, y)| Point { x, y, add: true }).collect();
        points.extend(prompt.outside.iter().map(|p| to_model(*p)).map(|(x, y)| Point { x, y, add: false }));
        // One click is ambiguous (a shirt, a person, the crowd): take the alternative the model
        // rates best. Several points say what is meant.
        let pred = sam.predict(&enc.emb, &points, None, points.len() == 1);
        if pred.score() <= 0.0 {
            return Ok(None);
        }
        // Twice the mask's own resolution, then sharpened against the picture's edges.
        let (logits, g) = photocraft_segment::logit_field(pred.best_mask(), 2);
        let guide = photocraft_segment::refine::luma_grid(&enc.rgb, enc.w, enc.h, g);
        let (_, prob) = photocraft_segment::refine::refine(&logits, &guide, g, None);
        Ok(region_from(&prob, g, canvas))
    }

    /// The probability grid (`g × g`, stretched over the canvas) as a region at document pixels.
    fn region_from(prob: &[f32], g: usize, canvas: Rect) -> Option<Region> {
        use rayon::prelude::*;
        let (cw, ch) = (canvas.width() as usize, canvas.height() as usize);
        let sample = |x: usize, y: usize| -> f32 {
            let fx = ((x as f32 + 0.5) / cw as f32 * g as f32 - 0.5).clamp(0.0, (g - 1) as f32);
            let fy = ((y as f32 + 0.5) / ch as f32 * g as f32 - 0.5).clamp(0.0, (g - 1) as f32);
            let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
            let (x1, y1) = ((x0 + 1).min(g - 1), (y0 + 1).min(g - 1));
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let top = prob[y0 * g + x0] * (1.0 - tx) + prob[y0 * g + x1] * tx;
            let bottom = prob[y1 * g + x0] * (1.0 - tx) + prob[y1 * g + x1] * tx;
            top * (1.0 - ty) + bottom * ty
        };
        // A little contrast, so the soft ramp across an edge is about a pixel wide, not a blur.
        let shape = |p: f32| ((p - 0.5) * 3.0 + 0.5).clamp(0.0, 1.0);
        let rows: Vec<Vec<u8>> = (0..ch).into_par_iter().map(|y| (0..cw).map(|x| (shape(sample(x, y)) * 255.0 + 0.5) as u8).collect()).collect();
        let (mut x0, mut y0, mut x1, mut y1) = (cw, ch, 0usize, 0usize);
        for (y, row) in rows.iter().enumerate() {
            if let (Some(a), Some(b)) = (row.iter().position(|v| *v > 0), row.iter().rposition(|v| *v > 0)) {
                x0 = x0.min(a);
                x1 = x1.max(b + 1);
                y0 = y0.min(y);
                y1 = y1.max(y + 1);
            }
        }
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let mut mask = Vec::with_capacity((x1 - x0) * (y1 - y0));
        for row in &rows[y0..y1] {
            mask.extend_from_slice(&row[x0..x1]);
        }
        let bbox = Rect::new(canvas.x0 + x0 as i32, canvas.y0 + y0 as i32, canvas.x0 + x1 as i32, canvas.y0 + y1 as i32);
        Some(Region { bbox, mask })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc(canvas: Rect, cx: f32, cy: f32, r: f32) -> Region {
        let (w, h) = (canvas.width() as usize, canvas.height() as usize);
        let mut mask = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                if ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt() <= r {
                    mask[y * w + x] = 255;
                }
            }
        }
        Region { bbox: canvas, mask }
    }

    #[test]
    fn prompts_sit_inside_and_outside_the_subject() {
        let canvas = Rect::new(0, 0, 400, 300);
        let region = disc(canvas, 200.0, 150.0, 90.0);
        let p = prompt_from_region(&region, canvas).unwrap();
        assert!(!p.inside.is_empty() && !p.outside.is_empty());
        assert!(p.inside.iter().all(|(x, y)| region.at(*x as i32, *y as i32) >= 0.5), "{p:?}");
        assert!(p.outside.iter().all(|(x, y)| region.at(*x as i32, *y as i32) < 0.5), "{p:?}");
    }

    #[test]
    fn an_empty_region_has_no_prompts() {
        let canvas = Rect::new(0, 0, 100, 100);
        let empty = Region { bbox: canvas, mask: vec![0; 100 * 100] };
        assert!(prompt_from_region(&empty, canvas).is_none());
    }

    #[test]
    fn a_dragged_rectangle_prompts_inside_and_just_outside() {
        let canvas = Rect::new(0, 0, 400, 300);
        let rect = Rect::new(100, 80, 260, 200);
        let p = prompt_from_rect(rect, canvas);
        assert!(p.inside.iter().all(|(x, y)| rect.contains(*x as i32, *y as i32)));
        assert!(!p.outside.is_empty() && p.outside.iter().all(|(x, y)| !rect.contains(*x as i32, *y as i32)));
    }

    #[test]
    fn agreement_is_high_for_the_same_shape_and_low_for_apart_ones() {
        let canvas = Rect::new(0, 0, 400, 300);
        let a = disc(canvas, 120.0, 150.0, 60.0);
        let near = disc(canvas, 125.0, 150.0, 60.0);
        let apart = disc(canvas, 300.0, 150.0, 60.0);
        assert!(agreement(&a, &near, canvas) > agreement(&a, &apart, canvas) + 0.5);
    }
}
