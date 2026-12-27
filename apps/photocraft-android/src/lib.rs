//! PhotoCraft for Android.
//!
//! The same editor as the desktop app, started from Android's GameActivity (the AndroidX games library): Android loads this
//! library (`libphotocraft_android.so`) and calls [`android::android_main`]. The Gradle project in
//! `android/` builds it with cargo-ndk and packs it into an APK; see `android/README.md`.
//!
//! What differs from the desktop: file pickers are an in-app browser of the phone's storage
//! (`files.rs`; Android's own picker needs Java code, which this app has none of), preferences
//! live in the app's private folder, and there is no automation server, updater or crash
//! reporter. On anything but Android this library is empty.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod files;
