// @ts-expect-error Node types are not part of the app config.
import { readdirSync, readFileSync } from "node:fs";
import { expect, it } from "vitest";
import baseline from "./ui-symbols.baseline.json";

// A symbol the bundled font lacks makes the first layout search every fallback font on the system (hundreds of ms on
// Linux), and looks different on each one. Draw it with MenuIcon instead. Names and titles from the library stay text.
const inFont = (code: number) => code < 0x300 || (code >= 0x2000 && code <= 0x206f) || (code >= 0x20a0 && code <= 0x20c0)
  || (code >= 0x2100 && code <= 0x2122) || (code >= 0x2190 && code <= 0x2199) || (code >= 0x2212 && code <= 0x2215);
const NOTATION = "♭♯♮"; // Musical keys are written with these.

function symbols(source: string): string[] {
  const code = source.replace(/\/\*[\s\S]*?\*\/|<!--[\s\S]*?-->/g, "").replace(/(^|[\s;{}(),])\/\/[^\n]*/gm, "$1")
    .replace(/\\u\{?([0-9a-fA-F]{4,5})\}?|&#x([0-9a-fA-F]+);/g, (_, a, b) => String.fromCodePoint(parseInt(a ?? b, 16)));
  return [...code].filter(ch => !inFont(ch.codePointAt(0)!) && /[\p{S}\u2026-\u2bff\u3030\uff0b]/u.test(ch)
    && !/[\p{L}\p{M}\uFE00-\uFE0F]/u.test(ch) && !NOTATION.includes(ch));
}

function files(dir: URL, prefix = ""): string[] {
  return (readdirSync(dir, { withFileTypes: true }) as { name: string; isDirectory(): boolean }[]).flatMap(entry =>
    entry.isDirectory() ? files(new URL(`${entry.name}/`, dir), `${prefix}${entry.name}/`)
      : /\.(svelte|ts|css)$/.test(entry.name) && !/\.test\.|fixture/.test(entry.name) ? [prefix + entry.name] : []);
}

it("draws no new text symbol that the bundled font lacks", () => {
  const root = new URL("./", import.meta.url);
  const found: Record<string, string> = {};
  for (const file of files(root)) {
    const marks = [...new Set(symbols(readFileSync(new URL(file, root), "utf8")))].sort().join("");
    if (marks) found[file] = marks;
  }
  const added = Object.entries(found).flatMap(([file, marks]) =>
    [...marks].filter(mark => !(baseline as Record<string, string>)[file]?.includes(mark)).map(mark => `${file}: ${mark}`));
  expect(added).toEqual([]);
  // The list only shrinks: drop what is gone.
  expect(found).toEqual(baseline);
});
