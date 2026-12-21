import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// The version comes from the Rust workspace (Cargo.toml), like the desktop builds.
val versao: String = Regex("""^version\s*=\s*"([^"]+)"""", RegexOption.MULTILINE)
    .find(rootProject.file("../Cargo.toml").readText())!!.groupValues[1]
val partes = versao.split(".").map { it.toInt() }

// Release signing: a keystore that only the owner has (never in the repo).
// Local builds read android/keystore.properties; the release workflow passes the same values as environment variables.
val chave = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}
fun valor(nome: String): String? = System.getenv("TELEDISK_" + nome.uppercase()) ?: chave.getProperty(nome)

// The window is the desktop app's own UI (../app/ui) plus the phone parts in src/main/web
// (its api.js replaces the desktop one). Copied into the APK's assets at build time.
val paginaUi = layout.buildDirectory.dir("generated/teledisk-ui")
val copiarUi by tasks.registering(Sync::class) {
    from(rootProject.file("../app/ui")) {
        exclude("api.js")
        into("ui")
    }
    from(file("src/main/web")) { into("ui") }
    into(paginaUi)
}
tasks.named("preBuild") { dependsOn(copiarUi) }

android {
    namespace = "app.teledisk.android"
    compileSdk = 35

    defaultConfig {
        applicationId = "app.teledisk.android"
        minSdk = 26
        targetSdk = 35
        versionName = versao
        versionCode = partes[0] * 1_000_000 + partes[1] * 1_000 + partes[2]
    }

    signingConfigs {
        create("release") {
            val arquivo = valor("storeFile")
            if (arquivo != null) {
                storeFile = file(arquivo)
                storePassword = valor("storePassword")
                keyAlias = valor("keyAlias")
                keyPassword = valor("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = if (valor("storeFile") != null) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures {
        buildConfig = true
    }
    sourceSets["main"].assets.srcDir(paginaUi)
    // the Rust library is built by cargo-ndk into src/main/jniLibs (see android/build-native.sh)
    packaging {
        jniLibs.useLegacyPackaging = false
    }
}

dependencies {
    implementation("com.squareup.okhttp3:okhttp:4.12.1")
    implementation("androidx.webkit:webkit:1.12.1")
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}
