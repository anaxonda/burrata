// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PairedDevices from "./PairedDevices.svelte";

const clients = [
  { id: "a1", name: "Laptop", tier: "manage", guest: false, lastUsedAt: null, connected: false },
  { id: "b2", name: "Phone", tier: "control", guest: false, lastUsedAt: Math.floor(Date.now() / 1000) - 7200, connected: false },
];

describe("PairedDevices", () => {
  it("lists name, tier and last seen, and revokes only after confirmation", async () => {
    const onRevoke = vi.fn();
    const target = document.createElement("div");
    document.body.append(target);
    const component = mount(PairedDevices, { target, props: { clients, onRevoke } });
    await tick();
    expect(target.textContent).toContain("Laptop");
    expect(target.textContent).toContain("manage · Never used");
    expect(target.textContent).toContain("control · Last seen 2 h ago");

    (target.querySelector('button[aria-label="Revoke Phone"]') as HTMLButtonElement).click();
    await tick();
    expect(onRevoke).not.toHaveBeenCalled();
    expect(target.textContent).toContain("Revoke Phone?");
    const buttons = [...target.querySelectorAll(".paired-device-confirm button")] as HTMLButtonElement[];
    buttons.find(b => b.textContent === "Cancel")!.click();
    await tick();
    expect(target.querySelector(".paired-device-confirm")).toBeNull();

    (target.querySelector('button[aria-label="Revoke Phone"]') as HTMLButtonElement).click();
    await tick();
    ([...target.querySelectorAll(".paired-device-confirm button")] as HTMLButtonElement[]).find(b => b.textContent === "Revoke")!.click();
    await tick();
    expect(onRevoke).toHaveBeenCalledExactlyOnceWith("b2");
    unmount(component);
  });
});
