buildscript {
    repositories {
        google()
        mavenCentral()
    }
    dependencies {
        classpath("com.android.tools.build:gradle:9.3.1")
        classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.2.10")
    }
}

allprojects {
    repositories {
        google()
        mavenCentral()
    }
}

tasks.register("clean").configure {
    delete("build")
}


// Keep Gradle output inside the shared cargo target folder (disk budget; one place to clean).
subprojects {
    layout.buildDirectory.set(
        rootProject.projectDir.resolve("../../../src-tauri/target/android-gradle/${project.name}")
    )
}
