// @ts-nocheck -- reads the CSS files from disk; the node types are not part of the app tsconfig
// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";

const css = (name: string) => readFileSync(`${process.cwd()}/src/${name}`, "utf8");
const styleCss = css("style.css"), phoneCss = css("phone-layout.css"), desktopCss = css("desktop-layout.css");

/** Buttons keep one shape at every width: the phone layout may change size and hit area, never the radius. */
const markup = `
  <button class="plain">A</button>
  <button class="primary">B</button>
  <button class="secondary">C</button>
  <button class="icon-button party-button">Party</button>
  <div class="section-switcher"><button class="chip">Tab</button></div>
  <button class="phone-recent-chip">Recent</button>
  <button class="phone-see-all">All</button>
  <form class="search-form"><button class="icon-submit">Go</button></form>
  <div class="phone-list-tools"><button class="icon">i</button></div>
`;
function radii(phone: boolean, buttons = markup): string[] {
  document.head.innerHTML = `<style>${styleCss}\n${desktopCss}\n${phoneCss}</style>`;
  document.body.innerHTML = `<div class="app-shell${phone ? " phone" : ""}"><div class="search-content library-browser">${buttons}</div></div>`;
  return [...document.querySelectorAll("button")].map((button) => getComputedStyle(button).borderRadius.replace(/, 8px\)/, ")"));
}

describe("button shape", () => {
  it("is the same on a 412 px phone and a 1280 px desktop layout", () => {
    expect(radii(true)).toEqual(radii(false));
  });
  it("keeps Party and Back round over phone hero artwork", () => {
    expect(radii(true, `<div class="hero-back">
      <button class="icon-button mobile-list-navigation mobile-list-back">Back</button>
      <button class="icon-button party-button">Party</button>
    </div>`)).toEqual(["50%", "50%"]);
  });
  it("uses the shared radius token in the phone layout", () => {
    const literal = [...phoneCss.matchAll(/([^{}]*\b(?:button|summary|chip|see-all)\b[^{}]*)\{([^}]*)\}/g)]
      .filter(([, , body]) => /border-radius:\s*(?!var\(--button-radius\)|0\b|inherit)[^;]*(?:999|50%|\d{2,}px)/.test(body))
      .map(([, selector]) => selector.trim().split("\n").pop() ?? "")
      .filter((selector) => selector !== ".app-shell.phone .hero-back > :is(.mobile-list-navigation, .party-button)")
      // Round on purpose, like the hero's Play / Shuffle / ⋯ circles beside them (CollectionActions.svelte).
      .filter((selector) => !/play-button|card-art|linked-provider-icons|artist-provider-menu/.test(selector));
    expect(literal).toEqual([]);
  });
});

