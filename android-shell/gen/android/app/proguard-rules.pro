# The Rust side (android-shell/src) loads these Kotlin objects by name and calls their static methods over
# JNI. R8 sees no caller, so without these rules the release build strips or renames the methods and every
# such call fails with "Java exception was thrown". src/lib/android-jni-keep.test.ts keeps this list honest.
-keep class org.burrata.discovery.AppRestart { public static <methods>; }
-keep class org.burrata.discovery.ProviderLogin { public static <methods>; }
-keep class org.burrata.discovery.SafLibrary { public static <methods>; }
-keep class org.burrata.discovery.StorageExport { public static <methods>; }
