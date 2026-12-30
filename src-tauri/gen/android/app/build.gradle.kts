import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
    id("com.google.gms.google-services")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Release signing: environment first, else the git-ignored ../keystore.properties.
// Without WAFT_KEYSTORE_PATH the release APK is left unsigned.
val keystoreProperties = Properties().apply {
    val propFile = rootProject.file("keystore.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Empty counts as unset: CI passes a missing secret as an empty variable.
fun signingValue(name: String): String? =
    providers.environmentVariable(name).orNull?.ifEmpty { null } ?: keystoreProperties.getProperty(name)

// Waft Dev (docs/android.md): WAFT_DEV=1 makes the debug build a second app, app.usewaft.android.dev,
// that installs beside Waft with its own data, no push and no App Links. Never a release build.
val waftDev = !providers.environmentVariable("WAFT_DEV").orNull.isNullOrEmpty()
if (waftDev && gradle.startParameter.taskNames.any { it.contains("release", ignoreCase = true) }) {
    throw GradleException("WAFT_DEV=1 builds Waft Dev, which is debug only: unset it for a release build.")
}

android {
    compileSdk = 37
    // Strips the native libraries and collects their symbols; keep it equal to the NDK in
    // .github/workflows. Without this exact version installed, Gradle skips both.
    ndkVersion = "28.2.13676358"
    namespace = "app.usewaft.android"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        // Tauri removes applicationIdSuffix during Android builds.
        applicationId = if (waftDev) "app.usewaft.android.dev" else "app.usewaft.android"
        minSdk = 24
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
        buildConfigField("boolean", "WAFT_DEV", "false")
    }
    signingConfigs {
        // Android updates an app only from an APK with the same key, and each CI runner makes its own
        // debug key. So Waft Dev has one in the repo; it is public and signs nothing else.
        if (waftDev) {
            getByName("debug") {
                storeFile = file("waft-dev.p12")
                storePassword = "android"
                keyAlias = "waft-dev"
                keyPassword = "android"
            }
        }
        signingValue("WAFT_KEYSTORE_PATH")?.let { path ->
            create("release") {
                storeFile = rootProject.file(path)
                storePassword = signingValue("WAFT_KEYSTORE_PASSWORD")
                keyAlias = signingValue("WAFT_KEY_ALIAS")
                keyPassword = signingValue("WAFT_KEY_PASSWORD")
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            if (waftDev) {
                buildConfigField("boolean", "WAFT_DEV", "true")
            }
        }
        getByName("release") {
            signingConfig = signingConfigs.findByName("release")
            // The AAB carries function names for Play's crash reports. Cargo must leave them in:
            // release.yml builds with CARGO_PROFILE_RELEASE_STRIP=false.
            ndk { debugSymbolLevel = "SYMBOL_TABLE" }
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

// The APK updates itself in place, so it may install packages (#518). Play forbids an
// app updating itself and restricts this permission, so a bundle (`bundle*`, the
// AAB for Play) never asks for it; release.yml fails if one does.
val playBundle = gradle.startParameter.taskNames.any { it.substringAfterLast(':').startsWith("bundle") }
androidComponents {
    // Here, not in buildTypes: `packaging` there applies to every build type, and a library that keeps
    // its symbols is neither stripped nor given a symbol file.
    onVariants(selector().withBuildType("debug")) { variant ->
        variant.packaging.jniLibs.keepDebugSymbols.add("**/*.so")
        if (waftDev) variant.sources.manifests.addStaticManifestFile("src/dev/AndroidManifest.xml")
    }
    onVariants { variant ->
        if (!playBundle) variant.sources.manifests.addStaticManifestFile("src/selfUpdate/AndroidManifest.xml")
    }
}

// google-services.json registers only app.usewaft.android, so Waft Dev builds without Firebase (no push).
if (waftDev) tasks.matching { it.name.startsWith("process") && it.name.endsWith("DebugGoogleServices") }.configureEach { enabled = false }

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    // Tauri ships it at runtime; WaftPlugin.run hands it back to Tauri.
    compileOnly("com.fasterxml.jackson.core:jackson-databind:2.15.3")
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    // Push wake-up (ADR 0016): Messaging only, no Analytics or other Firebase SDKs.
    implementation(platform("com.google.firebase:firebase-bom:35.2.0"))
    implementation("com.google.firebase:firebase-messaging")
    // GoogleApiAvailability: whether Play Services can deliver a wake.
    implementation("com.google.android.gms:play-services-base:18.11.1")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
