// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";

const css = (name: string) => readFileSync(new URL(`./${name}`, import.meta.url), "utf8");
const styleCss = css("style.css"), phoneCss = css("phone-layout.css"), desktopCss = css("desktop-layout.css");

/** Buttons keep one shape at every width: the phone layout may change size and hit area, never the radius. */
const markup = `
  <button class="plain">A</button>
  <button class="primary">B</button>
  <button class="secondary">C</button>
  <div class="section-switcher"><button class="chip">Tab</button></div>
  <button class="phone-recent-chip">Recent</button>
  <button class="phone-see-all">All</button>
  <form class="search-form"><button class="icon-submit">Go</button></form>
  <div class="phone-list-tools"><button class="icon">i</button></div>
`;
function radii(phone: boolean): string[] {
  document.head.innerHTML = `<style>${styleCss}\n${desktopCss}\n${phoneCss}</style>`;
  document.body.innerHTML = `<div class="app-shell${phone ? " phone" : ""}"><div class="search-content library-browser">${markup}</div></div>`;
  return [...document.querySelectorAll("button")].map((button) => getComputedStyle(button).borderRadius);
}

describe("button shape", () => {
  it("is the same on a 412 px phone and a 1280 px desktop layout", () => {
    expect(radii(true)).toEqual(radii(false));
  });
  it("uses the shared radius token in the phone layout", () => {
    const literal = [...phoneCss.matchAll(/([^{}]*\b(?:button|summary|chip|see-all)\b[^{}]*)\{([^}]*)\}/g)]
      .filter(([, , body]) => /border-radius:\s*(?!var\(--button-radius\)|0\b|inherit)[^;]*(?:999|50%|\d{2,}px)/.test(body))
      .map(([, selector]) => selector.trim().split("\n").pop());
    expect(literal).toEqual([]);
  });
});

/** Token values read from the shared CSS (dark theme in `.app-shell`, light overrides in `.app-shell.light`). */
function tokens(light: boolean): Record<string, string> {
  const block = (selector: string) => [...styleCss.matchAll(new RegExp(`\\n${selector.replace(/\./g, "\\.")} \\{([^}]*)\\}`, "g"))].map((m) => m[1]).join("\n");
  const read = (body: string) => Object.fromEntries([...body.matchAll(/--([\w-]+):\s*([^;]+);/g)].map(([, name, value]) => [name, value.trim()]));
  const dark = read(block(".app-shell"));
  return light ? { ...dark, ...read(block(".app-shell.light")) } : dark;
}
const rgb = (hex: string): number[] => {
  const h = hex.replace("#", "");
  const full = h.length === 3 ? [...h].map((c) => c + c).join("") : h;
  return [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16));
};
const mix = (a: number[], b: number[], weightA: number) => a.map((v, i) => v * weightA + b[i]! * (1 - weightA));
const luminance = (c: number[]) => {
  const [r, g, b] = c.map((v) => { const s = v / 255; return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; });
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
};
const contrast = (a: number[], b: number[]) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
};

describe("button variants", () => {
  it("has the same radius token and only a taller phone height", () => {
    const dark = tokens(false);
    expect(dark["button-radius"]).toBe("8px");
    expect(dark["btn-height"]).toBe("32px");
    expect(phoneCss).toMatch(/\.app-shell\.phone \{ --btn-height: 40px; \}/);
  });

  for (const light of [false, true]) {
    it(`keeps text readable (4.5:1) on every variant in the ${light ? "light" : "dark"} theme`, () => {
      const t = tokens(light);
      const c = (name: string) => rgb(t[name]!);
      const secondaryFill = light ? mix(c("surface"), c("raised"), 0.65) : mix(c("raised"), c("text"), 0.88);
      const pairs: [string, number[], number[]][] = [
        ["primary", c("accent-ink"), c("accent")],
        ["secondary", c("text"), secondaryFill],
        ["secondary hover", c("text"), mix(c("raised"), c("accent"), 0.82)],
        ["ghost", c("text"), c("base")],
        ["ghost hover", c("text"), c("raised")],
        ["icon", c("text"), c("raised")],
        ["chip off", c("text"), c("base")],
        ["chip on", c("accent-ink"), c("accent")],
      ];
      for (const [name, text, background] of pairs) expect(contrast(text, background), name).toBeGreaterThanOrEqual(4.5);
    });
  }
});
