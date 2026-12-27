//! The entry point Android calls, the services the editor gets here, and the window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use photocraft_doc::Document;
use photocraft_engine::Session;
use photocraft_ui_egui::theme::AppTheme;
use photocraft_ui_egui::{PhotocraftApp, Services};
use winit::platform::android::activity::AndroidApp;

use crate::files::AndroidFiles;

/// Called by Android's NativeActivity (through android-activity) on its own thread once the
/// library is loaded.
// SAFETY: `android_main` is the symbol android-activity's NativeActivity glue looks up and calls
// exactly once, with this signature; no other symbol in the program has this name.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("PhotoCraft"));
    std::panic::set_hook(Box::new(|info| log::error!("PhotoCraft stopped: {info}")));

    // The app's private folders: preferences, caches and temporary files. Crates that look up the
    // user's folders through the environment find them here rather than nowhere.
    let data = app.internal_data_path().unwrap_or_else(|| PathBuf::from("/data/local/tmp/photocraft"));
    let config = data.join("config");
    let cache = data.join("cache");
    let tmp = data.join("tmp");
    for dir in [&config, &cache, &tmp] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            log::warn!("{}: {e}", dir.display());
        }
    }
    set_env(&data, &config, &cache, &tmp);

    let options = eframe::NativeOptions { android_app: Some(app), renderer: eframe::Renderer::Wgpu, ..Default::default() };
    let result = eframe::run_native(
        "PhotoCraft",
        options,
        Box::new(move |cc| {
            PhotocraftApp::setup_context(&cc.egui_ctx, AppTheme::pro());
            let files = Arc::new(AndroidFiles::new(cc.egui_ctx.clone()));
            crate::files::install_browser(&cc.egui_ctx, files.clone());
            let mut app = PhotocraftApp::with_context(cc.egui_ctx.clone(), Session::new(), services(files, &config));
            app.set_theme(&cc.egui_ctx, AppTheme::pro());
            if let Some(rs) = cc.wgpu_render_state.clone() {
                log::info!("PhotoCraft: wgpu backend {:?}", rs.adapter.get_info().backend);
                app.set_wgpu(rs);
            }
            app.background_jobs = true;
            Ok(app)
        }),
    );
    if let Err(e) = result {
        log::error!("PhotoCraft could not start: {e}");
    }
}

/// Points HOME, TMPDIR and the XDG folders at the app's private storage. Android gives a native
/// app none of them, and the default temporary folder (/data/local/tmp) is not writable by apps.
fn set_env(data: &Path, config: &Path, cache: &Path, tmp: &Path) {
    for (key, value) in [("HOME", data), ("TMPDIR", tmp), ("XDG_CONFIG_HOME", config), ("XDG_DATA_HOME", data), ("XDG_CACHE_HOME", cache)] {
        // SAFETY: called on the app's thread before eframe starts and before this library spawns
        // any thread, so nothing in the process reads the environment concurrently (Android's
        // Java threads do not read the native environment).
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var(key, value);
        }
    }
}

/// The editor's services on Android: PhotoCraft's own readers and writers, plain file writes, the
/// in-app file browser and preferences in the app's private folder.
fn services(files: Arc<AndroidFiles>, config: &Path) -> Services {
    Services {
        import: Some(Box::new(|name: &str, bytes: &[u8], opts: &photocraft_io::ImportOptions| {
            photocraft_io::import_with_options(name, bytes, opts).map(|r| (r.document, r.warnings)).map_err(|e| e.to_string())
        })),
        export: Some(Box::new(|doc: &Document, path: &str, settings: &photocraft_ui_egui::ExportSettings| {
            photocraft_io::export(doc, path, &settings.io_options()).map(|r| (r.bytes, r.warnings)).map_err(|e| e.to_string())
        })),
        files: Some(files),
        settings: Some(craft::settings::SettingsStore::open_with(photocraft_engine::prefs::store_options(Some(config)))),
        write: Some(Box::new(|path: &str, bytes: &[u8]| write_atomic(Path::new(path), bytes))),
        write_new: Some(Box::new(|path, bytes| photocraft_format::write_export_noreplace(Path::new(path), bytes).map_err(|e| format!("{path}: {e}")))),
        file_stamp: Some(Box::new(|path: &str| {
            let meta = std::fs::metadata(path).ok()?;
            Some(photocraft_ui_egui::FileStamp { len: meta.len(), modified: meta.modified().ok() })
        })),
        ..Default::default()
    }
}

/// Writes beside the file and renames over it, so a failed write leaves the old file whole.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.photocraft-tmp"));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}
