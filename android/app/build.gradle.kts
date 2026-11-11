import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.compose.compiler)
    alias(libs.plugins.kotlin.serialization)
}

android {
    namespace = "org.omarchy.mail"
    compileSdk = 36

    defaultConfig {
        applicationId = "org.omarchy.mail"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        // The Rust core is built for phones (arm64) and the emulator (x86_64).
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    signingConfigs {
        getByName("debug")
        // The release key and its password live outside the repository.
        val deploy = file(System.getProperty("user.home") + "/.config/omarchy-mail-deploy")
        val releaseStore = deploy.resolve("android-release.keystore")
        val secrets = Properties().apply {
            deploy.resolve("android-keystore.properties").takeIf { it.exists() }?.inputStream()?.use { load(it) }
        }
        val password = System.getenv("OMARCHY_MAIL_KEYSTORE_PASSWORD") ?: secrets.getProperty("storePassword")
        if (releaseStore.exists() && password != null) create("release") {
            storeFile = releaseStore
            storePassword = password
            keyAlias = "omarchy-mail"
            keyPassword = password
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }

    packaging { jniLibs { useLegacyPackaging = false } }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.work)
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.material3)
    implementation(libs.compose.icons)
    implementation(libs.compose.ui.tooling.preview)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.kotlinx.serialization.json)
}
