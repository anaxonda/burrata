// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let handlers: Record<string, (args?: Record<string, unknown>) => unknown> = {};
vi.mock("./lib/api", () => ({
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(args);
  },
}));
import RemoteServerSettings from "./RemoteServerSettings.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((resolve) => setTimeout(resolve, 0)); await tick(); }
function render(reload = vi.fn(), downloads = false) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(RemoteServerSettings, { target, props: { reload, downloads } });
  destroy = () => unmount(instance);
  return { target, reload };
}
async function type(target: HTMLElement, selector: string, value: string) {
  const field = target.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!;
  field.value = value;
  field.dispatchEvent(new Event("input", { bubbles: true }));
}
const button = (target: HTMLElement, label: RegExp) => [...target.querySelectorAll("button")].find((b) => label.test(b.textContent ?? ""))!;
const FP = "SHA256:" + Array(32).fill("AB").join(":");

describe("RemoteServerSettings", () => {
  it("links downloads without enabling remote mode", async () => {
    handlers = {
      remote_parse_pairing: () => ({ addresses:["https://fixture.invalid"], fingerprint:FP, code:"ABCDEFGH" }),
      remote_download: args => args?.action === "pair" ? { paired:true, enabled:false, name:"Home" }
        : args?.action === "list" ? {items:[]} : {paired:false,enabled:false},
    };
    const { target, reload } = render(vi.fn(), true);
    await settle();
    await type(target, "textarea", "fixture");
    button(target, /^Check$/).click();
    await settle();
    button(target, /^Pair$/).click();
    await settle();
    expect(calls.find(c => c.args?.action === "pair")?.args?.args).toMatchObject({fingerprint:FP,name:"Home"});
    expect(target.textContent).toContain("On Home");
    expect(target.textContent).not.toContain("Use this server");
    expect(reload).not.toHaveBeenCalled();
    const {downloadLink} = await import("./lib/download-link.svelte");
    downloadLink.set({paired:false,enabled:false});
  });

  it("pairs from the typed number alone: finds the host, pins its certificate, then pairs", async () => {
    let paired = false;
    handlers = {
      remote_status: () => (paired ? { paired: true, enabled: false, address: "https://10.0.0.2:7878", fingerprint: FP, name: "Burrata desktop abc", tier: "control" } : { paired: false, enabled: false }),
      discover_pairing_host: () => ({ addresses: ["https://10.0.0.2:7878"], fingerprint: FP }),
      remote_pair: () => { paired = true; return { paired: true, enabled: false, address: "https://10.0.0.2:7878", fingerprint: FP, name: "Burrata desktop abc", tier: "control" }; },
    };
    const { target } = render();
    await settle();
    // The paste field is on the page, not tucked away.
    expect(target.querySelector("details")).toBeNull();
    expect(target.querySelector("[data-testid=remote-paste] textarea")).toBeTruthy();
    await type(target, "[data-testid=pair-number]", "1234 5678");
    await settle();
    expect(calls.find((c) => c.command === "discover_pairing_host")!.args).toEqual({ code: "12345678" });
    expect(calls.find((c) => c.command === "remote_pair")!.args).toEqual({ addresses: ["https://10.0.0.2:7878"], code: "12345678", fingerprint: FP });
    expect(calls.some((c) => c.command === "remote_probe_fingerprint")).toBe(false);
    expect(target.textContent).toContain("Paired as Burrata desktop abc");
  });

  it("pairs a download server from the typed number through the download link, not library mode", async () => {
    handlers = {
      discover_pairing_host: () => ({ addresses: ["https://100.74.67.100:18887"], fingerprint: FP }),
      remote_download: args => args?.action === "pair" ? { paired: true, enabled: false, name: "Home" } : args?.action === "list" ? { items: [] } : { paired: false, enabled: false },
    };
    const { target } = render(vi.fn(), true);
    await settle();
    await type(target, "[data-testid=pair-number]", "1234 5678");
    await settle();
    expect(calls.some((c) => c.command === "remote_pair")).toBe(false);
    expect(calls.find((c) => c.args?.action === "pair")?.args?.args).toEqual({ addresses: ["https://100.74.67.100:18887"], code: "12345678", fingerprint: FP, name: "Home" });
    const { downloadLink } = await import("./lib/download-link.svelte");
    downloadLink.set({ paired: false, enabled: false });
  });

  it("a link pasted into the number field is a link, not eight digits to search for", async () => {
    handlers = {
      remote_status: () => ({ paired: false, enabled: false }),
      remote_parse_pairing: () => ({ addresses: ["https://100.74.67.100:18887"], code: "ABCDEFGH", fingerprint: FP }),
      remote_pair: () => ({ paired: true, enabled: false, address: "https://100.74.67.100:18887", fingerprint: FP, name: "n", tier: "control" }),
    };
    const { target } = render();
    await settle();
    await type(target, "[data-testid=pair-number]", "burrata://pair?address=https%3A%2F%2F100.74.67.100%3A18887&code=ABCDEFGH&fp=x");
    await settle();
    expect(calls.some((c) => c.command === "discover_pairing_host")).toBe(false);
    expect(calls.find((c) => c.command === "remote_pair")!.args).toEqual({ addresses: ["https://100.74.67.100:18887"], code: "ABCDEFGH", fingerprint: FP });
  });

  it("shows why a typed number found nothing and does not pair", async () => {
    handlers = {
      remote_status: () => ({ paired: false, enabled: false }),
      discover_pairing_host: () => { throw "No device on this network is showing that code."; },
    };
    const { target } = render();
    await settle();
    await type(target, "[data-testid=pair-number]", "00000000");
    await settle();
    expect(target.querySelector("[role=alert]")!.textContent).toContain("No device on this network is showing that code.");
    expect(calls.some((c) => c.command === "remote_pair")).toBe(false);
    expect(target.querySelector<HTMLInputElement>("[data-testid=pair-number]")!.value).toBe("");
  });

  it("pairs from a link that carries the fingerprint, without probing the network", async () => {
    let paired = false;
    handlers = {
      remote_status: () => (paired ? { paired: true, enabled: false, address: "https://10.0.0.2:7878", fingerprint: FP, name: "Burrata desktop abc", tier: "control" } : { paired: false, enabled: false }),
      remote_parse_pairing: () => ({ addresses: ["https://10.0.0.2:7878"], code: "ABCDEFGH", fingerprint: FP }),
      remote_pair: () => { paired = true; return { paired: true, enabled: false, address: "https://10.0.0.2:7878", fingerprint: FP, name: "Burrata desktop abc", tier: "control" }; },
    };
    const { target } = render();
    await settle();
    await type(target, "textarea", "burrata://pair?address=https%3A%2F%2F10.0.0.2%3A7878&code=ABCDEFGH&fp=x");
    await settle();
    button(target, /^Check$/).click();
    await settle();
    expect(calls.some((c) => c.command === "remote_probe_fingerprint")).toBe(false);
    expect(target.textContent).toContain("from the pairing link");
    button(target, /^Pair$/).click();
    await settle();
    expect(calls.find((c) => c.command === "remote_pair")!.args).toEqual({ addresses: ["https://10.0.0.2:7878"], code: "ABCDEFGH", fingerprint: FP });
    expect(target.textContent).toContain("https://10.0.0.2:7878");
    expect(target.textContent).toContain("Paired as Burrata desktop abc");
  });

  it("shows the presented fingerprint for a bare code plus address and pairs only after confirmation", async () => {
    handlers = {
      remote_status: () => ({ paired: false, enabled: false }),
      remote_parse_pairing: () => ({ addresses: [], code: "ABCDEFGH", fingerprint: null }),
      remote_probe_fingerprint: () => FP,
      remote_pair: () => ({ paired: true, enabled: false, address: "https://10.0.0.2:7878", fingerprint: FP, name: "n", tier: "control" }),
    };
    const { target } = render();
    await settle();
    await type(target, "textarea", "ABCD-EFGH");
    await settle();
    button(target, /^Check$/).click();
    await settle();
    expect(target.querySelector("[role=alert]")?.textContent).toContain("only a code");
    await type(target, ".remote-server-advanced input", "https://10.0.0.2:7878");
    await settle();
    button(target, /^Check$/).click();
    await settle();
    expect(target.textContent).toContain(FP);
    expect(target.textContent).toContain("burrata-daemon fingerprint");
    expect(calls.some((c) => c.command === "remote_pair")).toBe(false);
    button(target, /They match/).click();
    await settle();
    expect(calls.find((c) => c.command === "remote_pair")!.args).toEqual({ addresses: ["https://10.0.0.2:7878"], code: "ABCDEFGH", fingerprint: FP });
  });

  it("shows pairing errors and keeps the form", async () => {
    handlers = {
      remote_status: () => ({ paired: false, enabled: false }),
      remote_parse_pairing: () => ({ addresses: ["https://10.0.0.2:7878"], code: "ABCDEFGH", fingerprint: FP }),
      remote_pair: () => { throw "That code is wrong or has expired."; },
    };
    const { target } = render();
    await settle();
    await type(target, "textarea", "burrata://pair?x");
    await settle();
    button(target, /^Check$/).click();
    await settle();
    button(target, /^Pair$/).click();
    await settle();
    expect(target.querySelector("[role=alert]")?.textContent).toContain("wrong or has expired");
    expect(button(target, /^Pair$/)).toBeTruthy();
  });

  it("switches between this computer and the server and reloads, and forgets after confirmation", async () => {
    let enabled = false;
    const status = () => ({ paired: true, enabled, address: "https://10.0.0.2:7878", fingerprint: FP, name: "n", tier: "control" });
    handlers = {
      remote_status: () => status(),
      remote_set_enabled: (args) => { enabled = args?.enabled === true; return status(); },
      remote_forget: () => ({ paired: false, enabled: false }),
    };
    const { target, reload } = render();
    await settle();
    button(target, /Use this server/).click();
    await settle();
    expect(calls.find((c) => c.command === "remote_set_enabled")!.args).toEqual({ enabled: true });
    expect(reload).toHaveBeenCalledTimes(1);
    vi.stubGlobal("confirm", () => true);
    button(target, /Forget this server/).click();
    await settle();
    expect(calls.some((c) => c.command === "remote_forget")).toBe(true);
    vi.unstubAllGlobals();
  });
});
