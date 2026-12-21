// @ts-expect-error node types are not in the frontend tsconfig; the test reads source files as text.
import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Regression: the release build's R8 pass removed the methods Rust calls by name, so Folders, music-folder
// import, download export and provider sign-in failed on the phone with a Java exception.
describe("Android JNI keep rules", () => {
  const sources = "android-shell/src";
  const rust = readdirSync(sources).map((file: string) => readFileSync(`${sources}/${file}`, "utf8")).join("\n");
  const rules = readFileSync("android-shell/gen/android/app/proguard-rules.pro", "utf8");
  // find_class takes the slash form, loadClass the dotted one.
  const classes = [...new Set(rust.match(/org[./]burrata[./]discovery[./][A-Z]\w+/g)?.map((name: string) => name.replaceAll("/", ".")))];

  it("keeps the static methods of every Kotlin class Rust calls by name", () => {
    expect(classes.length).toBeGreaterThan(0);
    for (const name of classes) expect(rules).toContain(`-keep class ${name} { public static <methods>; }`);
  });
});
