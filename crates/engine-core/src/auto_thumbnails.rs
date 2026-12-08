//! Auto thumbnails (PhotoCraft Pro): each new video folder gets a blank thumbnail document, made
//! when PhotoCraft opens (nothing runs in the background). Off until a channel folder is set.
//!
//! Under `<channel folder>/<channel>/<clips folder>/` (the clips folder level is left out when
//! its name is empty), the section folders whose names contain the *section filter* hold one
//! folder per video (an empty filter takes every section). Inside a section, folders whose names
//! contain the *skip filter* are left alone (an empty filter skips none). Only folders that
//! appear after the first run get a thumbnail: the first run notes the ones already there.
//!
//! A new video folder gets `<thumbnail dir>/<name>.psd` (in the video folder itself without a
//! thumbnail dir): a white Background layer at the chosen size. What was made is recorded in
//! `<channel folder>/.photocraft-pro-thumbnails.json`, so a file you delete or rename is not made
//! again. Nothing that already exists is overwritten.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use craft_psd::builder::{LayerSpec, PixelData, PsdBuilder};
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = ".photocraft-pro-thumbnails.json";

/// Preferences › File Handling › Auto thumbnails (PhotoCraft Pro).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoThumbnails {
    pub enabled: bool,
    /// The folders that each hold one folder per channel.
    pub roots: Vec<String>,
    /// The folder inside a channel that holds the sections; empty: the channel itself.
    pub clips_folder: String,
    /// Only sections whose name contains this are used (any case); empty: all sections.
    pub section: String,
    /// Video folders whose name contains this are skipped (any case); empty: none.
    pub skip: String,
    /// Where new thumbnails go; empty: in the video folder.
    pub thumbnail_dir: String,
    pub width: u32,
    pub height: u32,
    pub ppi: f64,
}

impl Default for AutoThumbnails {
    fn default() -> Self {
        Self {
            enabled: false,
            roots: Vec::new(),
            clips_folder: String::new(),
            section: String::new(),
            skip: String::new(),
            thumbnail_dir: String::new(),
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

/// Every video folder under `root` that passes the filters.
fn video_folders(root: &Path, p: &AutoThumbnails) -> Vec<PathBuf> {
    let (section, skip) = (p.section.trim().to_lowercase(), p.skip.trim().to_lowercase());
    let clips = p.clips_folder.trim();
    subfolders(root)
        .into_iter()
        .map(|channel| if clips.is_empty() { channel } else { channel.join(clips) })
        .filter(|c| c.is_dir())
        .flat_map(|c| subfolders(&c))
        .filter(|s| section.is_empty() || name_has(s, &section))
        .flat_map(|s| subfolders(&s))
        .filter(|v| skip.is_empty() || !name_has(v, &skip))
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

/// Make the thumbnails for the new video folders. Returns the files made, or an error for a
/// whole run that could not start. Does nothing when switched off; a channel folder that isn't
/// there is passed over.
pub fn run(p: &AutoThumbnails) -> Result<Vec<PathBuf>, String> {
    if !p.enabled {
        return Ok(Vec::new());
    }
    let dir = Some(p.thumbnail_dir.trim()).filter(|d| !d.is_empty()).map(PathBuf::from);
    let mut made = Vec::new();
    for root in p.roots.iter().map(|r| r.trim()).filter(|r| !r.is_empty()).map(PathBuf::from).filter(|r| r.is_dir()) {
        if let Some(dir) = &dir {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let state_path = root.join(STATE_FILE);
        let first_run = !state_path.exists();
        let mut state: State = std::fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        for folder in video_folders(&root, p) {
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
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(root: &Path) -> AutoThumbnails {
        AutoThumbnails {
            enabled: true,
            roots: vec![root.to_string_lossy().into_owned()],
            clips_folder: "Video Clips".into(),
            section: "long form".into(),
            skip: "finished".into(),
            width: 64,
            height: 36,
            ..Default::default()
        }
    }

    #[test]
    fn only_new_videos_in_matching_sections_get_a_thumbnail_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let clips = dir.path().join("channel-a").join("Video Clips");
        let old = clips.join("1) Long Form").join("Old Video");
        std::fs::create_dir_all(&old).unwrap();
        let p = prefs(dir.path());
        assert!(run(&p).unwrap().is_empty(), "the first run only notes what is there");
        let new = clips.join("1) Long Form").join("New Video");
        let short = clips.join("2) Shorts").join("New Short");
        let finished = clips.join("1) Long Form").join("1) Finished Long Form");
        let frames = clips.join("3) Video Frames").join("Frame");
        for d in [&new, &short, &finished, &frames] {
            std::fs::create_dir_all(d).unwrap();
        }
        let made = run(&p).unwrap();
        assert_eq!(made, [new.join("New Video.psd")]);
        assert!(std::fs::read(&made[0]).unwrap().starts_with(b"8BPS"), "a Photoshop document");
        std::fs::remove_file(&made[0]).unwrap();
        assert!(run(&p).unwrap().is_empty(), "a thumbnail the user deleted is not made again");
        assert!(run(&AutoThumbnails::default()).unwrap().is_empty(), "off by default");
        for d in [&old, &short, &finished, &frames] {
            assert!(std::fs::read_dir(d).unwrap().next().is_none(), "{} stays empty", d.display());
        }
    }
}
