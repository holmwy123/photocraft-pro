// PhotoCraft for Android. There is no Java or Kotlin of our own: the activity is AndroidX's
// GameActivity (a library) and the app is the Rust library
// apps/photocraft-android, which `cargoBuild` compiles with cargo-ndk into src/main/jniLibs before
// every build. Requirements: README.md beside this project.

plugins {
    id("com.android.application")
}

android {
    namespace = "ai.storyteller.photocraft"
    compileSdk = 36
    ndkVersion = providers.gradleProperty("photocraft.ndkVersion").getOrElse("28.2.13676358")

    defaultConfig {
        applicationId = "ai.storyteller.photocraft.pro"
        minSdk = 29
        targetSdk = 36
        versionCode = 1
        versionName = "0.24.3"
        ndk { abiFilters += listOf("arm64-v8a") }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the debug key so a release build installs too; use your own key to publish.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    sourceSets["main"].jniLibs.srcDir(layout.buildDirectory.dir("rustJniLibs"))
}

// The repository root: the Cargo workspace.
val workspace: File = rootDir.parentFile
val jniOut = layout.buildDirectory.dir("rustJniLibs")

// Builds the Rust library for 64-bit ARM phones. Always optimised: a debug Rust build of an image
// editor is too slow to use.
val cargoBuild by tasks.registering(Exec::class) {
    group = "build"
    description = "Builds libphotocraft_android.so with cargo-ndk"
    workingDir = workspace
    val ndkDir = android.ndkDirectory
    environment("ANDROID_NDK_HOME", ndkDir.absolutePath)
    commandLine(
        "cargo", "ndk",
        "--target", "arm64-v8a",
        "--platform", "29",
        "--output-dir", jniOut.get().asFile.absolutePath,
        "build", "--release", "--package", "photocraft-android",
    )
}

tasks.named("preBuild") { dependsOn(cargoBuild) }

dependencies {
    // The activity that loads the library: the version android-activity 0.6 is written for
    // (its README). Apache-2.0. Do not enable its prefab C++ glue; android-activity has its own.
    implementation("androidx.games:games-activity:4.4.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    // games-activity brings Kotlin's old jdk7/jdk8 stdlib parts beside the newer stdlib that already
    // holds them; one version for all of them avoids duplicate classes.
    implementation(platform("org.jetbrains.kotlin:kotlin-bom:1.8.22"))
}
