import { expect, it } from "vitest";
import { pageCapabilities } from "./lib/page-capabilities";
import { allowsSetting, browserSettings, findSettings } from "./lib/settings-search";

it("allows only visible browser settings as deep links, including before permissions load", () => {
  const rows = browserSettings(pageCapabilities(true, null), true, false, false);
  expect(allowsSetting(rows, "general", "appearance-theme")).toBe(true);
  expect(allowsSetting(rows, "general", "guest-device-name")).toBe(true);
  expect(allowsSetting(rows, "general", "web-fullscreen")).toBe(false);
  expect(allowsSetting(rows, "playback")).toBe(false);
  expect(allowsSetting(rows, "connections")).toBe(false);
  expect(allowsSetting(rows, "general", "devices-sharing-title")).toBe(false);
  expect(findSettings("swipe", false, true, false, false, false, rows)[0]?.target).toBe("row-gestures-title");
});
