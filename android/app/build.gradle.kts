plugins {
    id("com.android.application")
}

// Release signing comes from ~/.gradle/gradle.properties (or -P on the command line),
// never from the repo. Debug builds and unit tests do not need any of it.
val releaseSigningProps = listOf(
    "phonecamReleaseStoreFile",
    "phonecamReleaseStorePassword",
    "phonecamReleaseKeyAlias",
    "phonecamReleaseKeyPassword",
)
val missingReleaseSigningProps = releaseSigningProps.filter { !project.hasProperty(it) }

android {
    namespace = "io.github.chaingenhash.phonecam"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.github.chaingenhash.phonecam"
        minSdk = 33
        targetSdk = 35
        versionCode = 2
        versionName = "1.0.0"
    }

    buildFeatures {
        buildConfig = true
    }

    signingConfigs {
        if (missingReleaseSigningProps.isEmpty()) {
            create("release") {
                storeFile = file(project.property("phonecamReleaseStoreFile") as String)
                storePassword = project.property("phonecamReleaseStorePassword") as String
                keyAlias = project.property("phonecamReleaseKeyAlias") as String
                keyPassword = project.property("phonecamReleaseKeyPassword") as String
            }
        }
    }

    buildTypes {
        debug {
            // Lets a debug build sit next to the release build on the same phone; its own
            // control port (advertised over mDNS) so both can run at once.
            applicationIdSuffix = ".debug"
            buildConfigField("int", "CONTROL_PORT", "5006")
        }
        release {
            isMinifyEnabled = false
            buildConfigField("int", "CONTROL_PORT", "5005")
            signingConfig = signingConfigs.findByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // Shared cross-language vectors (docs/test-vectors) on the unit-test classpath:
    // one source of truth with the Rust receiver, no copy.
    sourceSets["test"].resources.srcDir("../../docs/test-vectors")
}

androidComponents {
    onVariants(selector().withBuildType("release")) { variant ->
        variant.outputs.forEach { output ->
            if (output is com.android.build.api.variant.impl.VariantOutputImpl) {
                output.outputFileName.set("phonecam-${output.versionName.get()}.apk")
            }
        }
    }
}

// Fail loudly instead of producing an unsigned APK that nobody can install.
tasks.configureEach {
    val releaseTask = name.contains("Release") && (name.startsWith("assemble") || name.startsWith("package"))
    if (releaseTask && missingReleaseSigningProps.isNotEmpty()) {
        doFirst {
            throw GradleException(
                "Release signing not configured: set " + releaseSigningProps.joinToString(", ") +
                    " in ~/.gradle/gradle.properties (see README, \"Release build\"). Missing: " +
                    missingReleaseSigningProps.joinToString(", "),
            )
        }
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
    // android.jar only stubs org.json on the JVM.
    testImplementation("org.json:json:20240303")
}
