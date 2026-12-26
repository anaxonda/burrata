// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const phone = read("./phone-layout.css"), lyrics = read("./LyricsPanel.svelte");

it("keeps the translation column headings opaque above the scrolling lines", () => {
  expect(lyrics).toMatch(/\.lyrics-column-headings\{[^}]*background:var\(--surface[^}]*border-bottom:/);
});

it("puts the phone loading ring outside the pause bars", () => {
  expect(phone).toContain(".app-shell.phone footer.player .play-button-loading-ring { width: 36px; height: 36px; margin: -18px 0 0 -18px; }");
});

it("pads a phone Undo message above its text and below its buttons", () => {
  expect(phone).toContain(".app-shell.phone .notification-stack .banner:not(.player-error):has(> button:not(.notification-close)) { padding-block: 6px; }");
});

it("keeps the record's reflection and shadow on the record where the stage puts it, also on the left", () => {
  const source: string = readFileSync("src/NowPlayingView.svelte", "utf8");
  for (const name of ["record-shadow", "record-sheen"]) {
    const rule = source.match(new RegExp(`^  \\.${name} \\{([^\\n]*)`, "m"))?.[1] ?? "";
    expect(rule).toContain("align-self: center");
    expect(rule).not.toMatch(/place-self|justify-self/);
  }
});
