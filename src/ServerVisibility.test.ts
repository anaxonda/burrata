// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: Array<[string, unknown]> = [];
let visibility: Record<string, unknown>;
let requireAcknowledgement = false;
vi.mock("./lib/api", () => ({
  call: async (tool: string, args?: unknown) => {
    calls.push([tool, args]);
    if (tool === "get_server_visibility") return visibility;
    if (tool === "set_server_visibility") {
      const change = args as { acknowledged?: boolean; tailscale?: boolean; localNetwork?: boolean; guestHttp?: boolean };
      if (requireAcknowledgement && !change.acknowledged) throw new Error("acknowledged=true is required");
      const saved = visibility.visibleOn as { tailscale: boolean; localNetwork: boolean };
      const guest = visibility.guestHttp as { enabled: boolean; port: number };
      return {
        ...visibility,
        restarting: true,
        guestHttp: { ...guest, enabled: change.guestHttp ?? guest.enabled },
        visibleOn: {
          tailscale: change.tailscale ?? saved.tailscale,
          localNetwork: change.localNetwork ?? saved.localNetwork,
        },
      };
    }
    throw new Error(`unexpected ${tool}`);
  },
}));
import ServerVisibility from "./ServerVisibility.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { vi.useRealTimers(); destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; requireAcknowledgement = false; });
async function settle() { for (let i = 0; i < 6; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
async function render(editable = true) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(ServerVisibility, { target, props: { name: "junco", editable } });
  destroy = () => unmount(instance);
  await settle();
  return target;
}
const base = () => ({
  visibleOn: { tailscale: true, localNetwork: false },
  guestHttp: { enabled: false, port: 8788 },
  available: { tailscale: "100.74.67.100", localNetwork: "192.168.20.225" },
  running: { localNetwork: false, tailscale: true, guestHttp: null },
  canRestart: true,
});

describe("Visible on", () => {
  it("explains why the host disabled LAN access before the user can enable it", async () => {
    const localNetworkHint = "Hyper-V switch unavailable. Use physical Wi-Fi.";
    visibility = { ...base(), available: { tailscale: null, localNetwork: null }, localNetworkHint };
    const target = await render();
    expect(target.querySelector(".server-visibility")?.textContent).toContain(localNetworkHint);
  });

  it("asks before turning the local network on, then saves and says the server restarts", async () => {
    visibility = base();
    const target = await render();
    expect(target.textContent).toContain("junco");
    const boxes = target.querySelectorAll<HTMLInputElement>("input[type=checkbox]");
    expect(boxes[0].checked).toBe(true);
    expect(boxes[1].checked).toBe(false);
    boxes[1].checked = true;
    boxes[1].dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(calls.some(([tool]) => tool === "set_server_visibility")).toBe(false);
    expect(boxes[1].checked).toBe(false);
    expect(target.textContent).toContain("Everyone on this local network");
    expect(target.textContent).toContain("sign-in page for junco");
    expect(target.textContent).toContain("may restart");
    [...target.querySelectorAll("button")].find((button) => button.textContent === "Cancel")!.click();
    await settle();
    expect(boxes[1].checked).toBe(false);
    expect(target.querySelector('[role="alertdialog"]')).toBeNull();
    boxes[1].click();
    await settle();
    [...target.querySelectorAll("button")].find((b) => b.textContent === "Turn on")!.click();
    await settle();
    expect(calls.find(([tool]) => tool === "set_server_visibility")?.[1]).toEqual({ localNetwork: true, acknowledged: true });
    expect(target.textContent).toContain("restarting");
    expect(boxes[1].checked).toBe(true);
  });

  it("confirms the ordinary LAN guest opt-in without enabling owner LAN access", async () => {
    const current = base();
    visibility = { ...current, guestHttp: { ...current.guestHttp, enabled: true, allowOrdinaryGuests: false } };
    const target = await render();
    const toggle = [...target.querySelectorAll("label")].find(label => label.textContent?.includes("Allow ordinary guests"))!.querySelector("input")!;
    expect(toggle.checked).toBe(false);
    toggle.click();
    await settle();
    const confirm = target.querySelector('[role="alertdialog"]')!;
    expect(confirm.textContent).toContain("Guest traffic is unencrypted");
    expect(calls.some(([tool]) => tool === "set_server_visibility")).toBe(false);
    [...confirm.querySelectorAll("button")].find(button => button.textContent === "Turn on")!.click();
    await settle();
    expect(calls.find(([tool]) => tool === "set_server_visibility")?.[1]).toEqual({
      guestHttp: true, ordinaryLanGuests: true, acknowledged: true,
    });
  });

  it("enables LAN Party from folded Advanced on a Tailscale-only owner", async () => {
    visibility = base();
    const target = await render();
    const advanced = target.querySelector<HTMLDetailsElement>("[data-testid=share-advanced]")!;
    expect(advanced.open).toBe(false);
    advanced.querySelector("summary")!.click();
    const party = advanced.querySelector<HTMLInputElement>('[aria-label="LAN Party guest page"]')!;
    expect(party.disabled).toBe(false);
    party.click();
    await settle();

    expect(calls.find(([tool]) => tool === "set_server_visibility")?.[1]).toEqual({ guestHttp: true });
    expect(target.querySelector<HTMLInputElement>('[aria-label="Local network"]')!.checked).toBe(false);
    expect(advanced.textContent).toContain("waiting for listener");
  });

  it("keeps the LAN Party listener enabled when owner LAN HTTPS turns off", async () => {
    visibility = {
      ...base(),
      visibleOn: { tailscale: true, localNetwork: true },
      guestHttp: { enabled: true, port: 8788 },
      running: { tailscale: true, localNetwork: true, guestHttp: "192.168.20.225:8788" },
    };
    const target = await render();
    target.querySelector<HTMLInputElement>('[aria-label="Local network"]')!.click();
    await settle();

    expect(calls.find(([tool]) => tool === "set_server_visibility")?.[1]).toEqual({ localNetwork: false });
    expect(target.querySelector<HTMLInputElement>('[aria-label="LAN Party guest page"]')!.checked).toBe(true);
    expect(target.querySelector('[data-testid=guest-address]')?.textContent).toContain("Listening");
  });

  it("keeps network state readable on a session without management access", async () => {
    visibility = base();
    const target = await render(false);
    expect(target.textContent).toContain("management access");
    expect(target.querySelectorAll("input:disabled")).toHaveLength(3);
    expect(target.querySelector<HTMLInputElement>("input")!.checked).toBe(true);
  });

  it.each([true, false])("checks actual LAN readiness after restart (ready=%s) and stops polling", async (ready) => {
    visibility = base();
    const target = await render();
    const lan = target.querySelector<HTMLInputElement>('[aria-label="Local network"]')!;
    lan.click();
    await settle();
    vi.useFakeTimers();
    target.querySelector<HTMLButtonElement>('[role="alertdialog"] .primary')!.click();
    await vi.advanceTimersByTimeAsync(2600);
    expect(lan.disabled).toBe(true);
    expect(lan.parentElement?.textContent).toContain("Off");
    visibility = { ...base(), visibleOn: { tailscale: true, localNetwork: true }, running: { ...base().running, localNetwork: ready } };
    await vi.advanceTimersByTimeAsync(30000);
    expect(lan.disabled).toBe(false);
    expect(target.textContent).toContain(ready ? "Server reconnected" : "could not be confirmed");
    expect(lan.parentElement?.textContent).toContain(ready ? "On" : "Off");
    const count = calls.length;
    await vi.advanceTimersByTimeAsync(60000);
    expect(calls).toHaveLength(count);
  });

  it("keeps a server-requested acknowledgement open until the owner confirms", async () => {
    visibility = { ...base(), visibleOn: { tailscale: false, localNetwork: false } };
    requireAcknowledgement = true;
    const target = await render();
    const tailnet = target.querySelector<HTMLInputElement>("input[type=checkbox]")!;
    tailnet.click();
    await settle();
    expect(tailnet.checked).toBe(false);
    expect(target.querySelector('[role="alertdialog"]')).not.toBeNull();
    target.querySelector<HTMLButtonElement>('[role="alertdialog"] .primary')!.click();
    await settle();
    expect(calls.filter(([tool]) => tool === "set_server_visibility").map(([, args]) => args)).toEqual([
      { tailscale: true },
      { tailscale: true, acknowledged: true },
    ]);
    expect(tailnet.checked).toBe(true);
  });
});
