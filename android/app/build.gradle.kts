plugins {
    id("com.android.application")
}

android {
    namespace = "io.github.chaingenhash.phonecam"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.github.chaingenhash.phonecam"
        minSdk = 33
        targetSdk = 35
        versionCode = 1
        versionName = "0.1"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // Shared cross-language vectors (docs/test-vectors) on the unit-test classpath:
    // one source of truth with the Rust receiver, no copy.
    sourceSets["test"].resources.srcDir("../../docs/test-vectors")
}

dependencies {
    testImplementation("junit:junit:4.13.2")
    // android.jar only stubs org.json on the JVM.
    testImplementation("org.json:json:20240303")
}
