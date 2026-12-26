// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const css = readFileSync(new URL("./phone-layout.css", import.meta.url), "utf8");

it("centres the phone mini player's cover and gives its button a 40px target", () => {
  expect(css).toContain(".app-shell.phone:not(.phone-np) > footer.player > .now-playing { display: flex; align-items: center; }");
  expect(css).toMatch(/footer\.player \.now-playing-open \.np-info-open \{[^}]*min-width: 40px; min-height: 40px;/);
});
