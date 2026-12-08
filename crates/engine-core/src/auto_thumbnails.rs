//! Auto thumbnails (PhotoCraft Pro): each new Long Form video folder gets a blank thumbnail
//! document, made when PhotoCraft opens (nothing runs in the background).
//!
//! Under `<root>/<channel>/<clips folder>/`, the section folders whose names contain "Long Form"
//! hold one folder per video. Shorts don't get thumbnails, other sections (`3) Video Frames`) are
//! never looked into, and inside a section the folders whose names contain "Finished" (done
//! videos) are skipped. Only folders that appear after the first run get a thumbnail: the first
//! run notes the ones already there and makes nothing.
//!
//! A new video folder gets `<thumbnail dir>/<name>.psd` (in the video folder itself without a
//! thumbnail dir): 1920×1080 at 300 ppi with a white Background layer. What was made is recorded
//! in `<root>/.photocraft-pro-thumbnails.json`, so a file you delete or rename is not made again.
//! Nothing that already exists is overwritten.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use craft_psd::builder::{LayerSpec, PixelData, PsdBuilder};
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = ".photocraft-pro-thumbnails.json";
/// Section folders that get thumbnails (matched case-insensitively within the name).
const SECTION: &str = "long form";
/// Folders inside a section that are never set up: the finished videos.
const SKIPPED: &str = "finished";

/// Preferences › Auto Thumbnails (PhotoCraft Pro).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoThumbnails {
    pub enabled: bool,
    /// The folder holding one folder per channel.
    pub root: String,
    pub clips_folder: String,
    /// Where new thumbnails go; empty: in the video folder.
    pub thumbnail_dir: String,
    pub width: u32,
    pub height: u32,
    pub ppi: f64,
}

impl Default for AutoThumbnails {
    fn default() -> Self {
        Self {
            enabled: true,
            root: r"D:\Channels".into(),
            clips_folder: "Video Clips".into(),
            thumbnail_dir: r"D:\Project Folders\Photoshop".into(),
            width: 1920,
            height: 1080,
            ppi: 300.0,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    made: BTreeSet<String>,
}

fn is_hidden(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_none_or(|n| n.starts_with('.'))
}

fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && !is_hidden(p)).collect();
    out.sort();
    out
}

fn name_has(p: &Path, needle: &str) -> bool {
    p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(needle))
}

/// Every Long Form video folder, leaving out the Finished ones.
fn video_folders(root: &Path, clips_folder: &str) -> Vec<PathBuf> {
    subfolders(root)
        .into_iter()
        .map(|channel| channel.join(clips_folder))
        .filter(|c| c.is_dir())
        .flat_map(|c| subfolders(&c))
        .filter(|section| name_has(section, SECTION))
        .flat_map(|section| subfolders(&section))
        .filter(|video| !name_has(video, SKIPPED))
        .collect()
}

/// A blank thumbnail canvas: one white layer named Background.
fn write_thumbnail(path: &Path, p: &AutoThumbnails) -> Result<(), String> {
    let (w, h) = (p.width.clamp(1, 30_000), p.height.clamp(1, 30_000));
    let white = vec![255u8; w as usize * h as usize * 4];
    let mut b = PsdBuilder::new(w, h).resolution(p.ppi.clamp(1.0, 10_000.0));
    b.push_layer(LayerSpec::new("Background", 0, 0, w, h, PixelData::Rgba8(white.clone())));
    b.composite(PixelData::Rgba8(white));
    let bytes = b.to_bytes().map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

/// Make the thumbnails for the new Long Form video folders. Returns the files made, or an
/// error for a whole run that could not start. Does nothing when switched off or when the root
/// folder isn't there.
pub fn run(p: &AutoThumbnails) -> Result<Vec<PathBuf>, String> {
    let root = PathBuf::from(p.root.trim());
    if !p.enabled || p.root.trim().is_empty() || !root.is_dir() {
        return Ok(Vec::new());
    }
    let dir = Some(p.thumbnail_dir.trim()).filter(|d| !d.is_empty()).map(PathBuf::from);
    if let Some(dir) = &dir {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let state_path = root.join(STATE_FILE);
    let first_run = !state_path.exists();
    let mut state: State = std::fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut made = Vec::new();
    for folder in video_folders(&root, &p.clips_folder) {
        let key = folder.to_string_lossy().into_owned();
        if !state.made.insert(key) || first_run {
            continue;
        }
        let Some(name) = folder.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        let path = dir.as_deref().unwrap_or(&folder).join(format!("{name}.psd"));
        if path.exists() {
            continue;
        }
        write_thumbnail(&path, p)?;
        made.push(path);
    }
    let text = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
    std::fs::write(&state_path, text).map_err(|e| format!("{STATE_FILE}: {e}"))?;
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(root: &Path) -> AutoThumbnails {
        AutoThumbnails { root: root.to_string_lossy().into_owned(), thumbnail_dir: String::new(), width: 64, height: 36, ..Default::default() }
    }

    #[test]
    fn only_new_long_form_videos_get_a_thumbnail_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let clips = dir.path().join("brickstudios").join("Video Clips");
        let old = clips.join("1) Long Form").join("Pinball Machine 3.0");
        std::fs::create_dir_all(&old).unwrap();
        let p = prefs(dir.path());
        assert!(run(&p).unwrap().is_empty(), "the first run only notes what is there");
        let new = clips.join("1) Long Form").join("Lego Zoetrope");
        let short = clips.join("2) Shorts").join("New Short");
        let finished = clips.join("1) Long Form").join("1) Finished Long Form");
        let frames = clips.join("3) Video Frames").join("Frame");
        for d in [&new, &short, &finished, &frames] {
            std::fs::create_dir_all(d).unwrap();
        }
        let made = run(&p).unwrap();
        assert_eq!(made, [new.join("Lego Zoetrope.psd")]);
        assert!(std::fs::read(&made[0]).unwrap().starts_with(b"8BPS"), "a Photoshop document");
        std::fs::remove_file(&made[0]).unwrap();
        assert!(run(&p).unwrap().is_empty(), "a thumbnail the user deleted is not made again");
        for d in [&old, &short, &finished, &frames] {
            assert!(std::fs::read_dir(d).unwrap().next().is_none(), "{} stays empty", d.display());
        }
    }
}
