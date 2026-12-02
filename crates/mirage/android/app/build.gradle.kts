// The Rust side (libmirage.so) is built by ../build.sh into src/main/jniLibs, and wry's Kotlin
// sources (WryActivity, Rust, RustWebView...) are generated into src/main/kotlin by that build.
plugins {
    id("com.android.application")
}

android {
    namespace = "app.mirage.browser"
    compileSdk = 37

    defaultConfig {
        applicationId = "app.mirage.browser"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a") }
    }

    buildFeatures { buildConfig = true }   // wry's Logger reads BuildConfig.DEBUG

    buildTypes {
        release {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "src/main/kotlin/app/mirage/browser/proguard-wry.pro", "proguard-rules.pro")
            // Signed with the debug key so the APK installs straight away; use your own key to publish.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}

dependencies {
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.lifecycle:lifecycle-process:2.11.0")
}
