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
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
