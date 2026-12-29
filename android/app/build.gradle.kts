import java.io.FileInputStream
import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// Release 签名：从 android/keystore.properties 读取（本地私有，已 gitignore）。
// 缺失时 release 仍可打包但输出 unsigned APK（脚本会提示）。
val keystorePropsFile = rootProject.file("keystore.properties")
val keystoreProps = Properties().apply {
    if (keystorePropsFile.exists()) {
        FileInputStream(keystorePropsFile).use { load(it) }
    }
}
val hasReleaseSigning = keystoreProps.getProperty("storeFile") != null &&
    rootProject.file(keystoreProps.getProperty("storeFile")).exists()

android {
    namespace = "com.taromesh.client"
    compileSdk = 35
    // 显式钉住工具链版本，避免 AGP 默认值（build-tools 34）与构建机安装的
    // 不一致；stripDebugSymbols 也依赖 NDK 的 llvm-strip。
    buildToolsVersion = "35.0.0"
    ndkVersion = "27.2.12479018"

    defaultConfig {
        applicationId = "com.taromesh.client"
        minSdk = 26
        targetSdk = 35
        versionCode = 10
        versionName = "0.1.9"

        // Rust 核心由 cargo-ndk 交叉编译；arm64 是必选真机 ABI，
        // x86_64 供模拟器调试（VpnService 在模拟器可用但网络行为与真机不同）。
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = rootProject.file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword")
                // minSdk 26 >= 24，AGP 会自动跳过 v1（JAR）签名；v2/v3 覆盖
                // Android 7+ 全部机型，无需再单独开 v1/v4。
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            // 有签名配置就出可安装的签名包；没有则退回 unsigned（脚本会告警）。
            signingConfig = if (hasReleaseSigning) signingConfigs.getByName("release") else null
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    lint {
        // release 的 lintVital 会额外下载 intellij-core（几十 MB）并可能因网络
        // 超时阻断打包；这里不让它阻塞产物，lint 在 CI/本地单独跑
        // （./gradlew lint）即可。
        checkReleaseBuilds = false
        abortOnError = false
    }

    packaging {
        jniLibs {
            // libclient.so 走 mmap 直接从 APK 加载，避免安装时再解压一份。
            useLegacyPackaging = false
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.7")
    implementation("androidx.activity:activity-compose:1.9.3")

    implementation(platform("androidx.compose:compose-bom:2024.10.01"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")

    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    // 远程桌面查看器：本地网关是 WebSocket（ws://127.0.0.1），OkHttp 足够。
    implementation("com.squareup.okhttp3:okhttp:4.12.0")

    debugImplementation("androidx.compose.ui:ui-tooling")

    testImplementation("junit:junit:4.13.2")
}
