// @ts-nocheck -- reads the CSS files from disk; the node types are not part of the app tsconfig
import { describe, expect, it } from "vitest";
// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";

const phone = readFileSync(process.cwd() + "/src/phone-layout.css", "utf8");
const dropdown = readFileSync(process.cwd() + "/src/dropdown.css", "utf8");
const info = readFileSync(process.cwd() + "/src/InfoPopover.svelte", "utf8");

describe("phone hit areas are at least 44 px", () => {
  it("row action buttons, selects and the info bubble", () => {
    expect(phone).toMatch(/li \.row-actions button \{ min-width: 44px; min-height: 44px; \}/);
    expect(phone).toMatch(/\.app-shell\.phone select \{ --dropdown-min-height: 44px; min-height: var\(--dropdown-min-height\); \}/);
    expect(dropdown).toMatch(/\[data-burrata-selects\][^{]+select[^{]*\{\s*min-height: var\(--dropdown-min-height, 34px\);/);
    // 36 px circle plus 4 px of invisible padding on each side.
    expect(info).toMatch(/width:36px; height:36px/);
    expect(info).toMatch(/summary::after \{ content:""; position:absolute; inset:-4px; \}/);
  });
});

it("keeps the List/Grid switch a plain two-button group on a phone (not a faded scroller)", () => {
  expect(phone).toMatch(/\.app-shell\.phone \.layout-toggle\.section-switcher \{[^}]*overflow: visible;[^}]*mask-image: none/);
});
