// @ts-expect-error node types are not in the frontend tsconfig; the test reads source files as text.
import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it } from "vitest";
import { handleHostBack, installBackStack, pushLayer, resetBackStackForTests } from "./lib/back-stack";

const app = readFileSync("src/App.svelte", "utf8");
const css = readFileSync("src/phone-layout.css", "utf8");
afterEach(() => resetBackStackForTests());

describe("phone Back order and tab highlight", () => {
  it("closes a panel opened over a page before stepping the page back", () => {
    Object.assign(globalThis, { window: { addEventListener() {}, removeEventListener() {} }, history: { state: null, pushState() {}, replaceState() {}, go() {}, back() {} } });
    const done: string[] = [];
    installBackStack({ canGoBack: () => true, goBack: () => done.push("page") });
    const release = pushLayer(() => { done.push("panel"); release(); });
    handleHostBack();
    expect(done).toEqual(["panel"]);
    handleHostBack();
    expect(done).toEqual(["panel", "page"]);
  });

  // Track information opened from a row menu had no layer, so Back navigated the page behind it.
  it("registers that layer for Queue and Track information outside Now Playing", () => {
    expect(app).toContain("backLayer(() => phone && !showFullNowPlaying && (showQueue || showPlayingInfo), () => openPlayerPanel(null));");
  });

  // An artist page names no tab: restoring Search's saved artist page left Library highlighted.
  it("highlights the tapped tab after restoring its saved page", () => {
    expect(app).toMatch(/await restoreRoute\(saved\.route, false\);[^\n]*\n(\s*\/\/[^\n]*\n)?\s*if \(!phoneViewTab\) lastPhoneTab = tab;/);
  });

  // History's filter bar was missing from the shared "Back and title above the filter" rule.
  it("gives History the shared two-line page header", () => {
    expect(css).toContain(".phone-playlists-header, .history-filters):has(> .mobile-list-title):has(> .mobile-list-back) { flex-wrap: wrap;");
    expect(css).toContain(".app-shell.phone .history-filters > .list-header { flex-basis: 100%; }");
  });
});
