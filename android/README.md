# PhotoCraft for Android

A native Android build of PhotoCraft Pro: the same editor as the desktop app, compiled from Rust
into `libphotocraft_android.so` (the crate `apps/photocraft-android`) and started by AndroidX's
`GameActivity` (a library). There is no Java or Kotlin code of our own; this Gradle project only
packs the library into an APK.

Status: an early build. It runs the full desktop interface, which suits a phone in landscape, a
tablet, or a phone plugged into a monitor in desktop mode (Samsung DeX or Android's desktop
windowing) with a mouse and keyboard. Touch acts as a mouse.

## Build in Android Studio

One-time setup on your computer:

1. Install [Rust](https://rustup.rs), then add the Android target and cargo-ndk:

   ```
   rustup target add aarch64-linux-android
   cargo install cargo-ndk
   ```

2. In Android Studio: **Tools › SDK Manager › SDK Tools**, tick **NDK (Side by side)** and
   install version **28.2.13676358** (or set another installed version as
   `photocraft.ndkVersion=<version>` in `android/gradle.properties`).

Then:

3. **File › Open** this `android` folder (not the repository root) and let Gradle sync.
4. **Build › Build App Bundle(s) / APK(s) › Build APK(s)**, or press Run with your phone
   connected (USB debugging on).

Each build first runs `cargo ndk … build --release -p photocraft-android` from the repository root
(the `cargoBuild` task), so the first build takes a while; later ones only rebuild what changed.
The APK lands in `android/app/build/outputs/apk/`.

From a terminal instead: `cd android && gradle assembleDebug` (with Gradle 8.14 on your PATH, or
let Android Studio generate the Gradle wrapper once).

## On the phone

- **Files.** Open and Save use an in-app browser of the phone's storage (Pictures, Camera,
  Downloads, Documents). Allow it once: **Settings › Apps › PhotoCraft Pro › Permissions › Files
  › Allow management of all files**. Without it, folders read as empty and the browser says so.
- **Orientation.** The app starts in landscape; in desktop mode it opens in a resizable window.
- **Logs.** Android Studio's **Logcat**, filtered by the tag `PhotoCraft`.

## Not yet on Android

Android's own document picker and share sheet, the automation server, the updater and crash
reports, pen pressure, and layouts made for touch. Only 64-bit ARM phones (`arm64-v8a`) are built.
