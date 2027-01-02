// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
const { callMock } = vi.hoisted(() => ({ callMock: vi.fn().mockResolvedValue(undefined) }));
vi.mock("./lib/api", () => ({ call: callMock, desktop: () => true }));
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtistInformation from "./ArtistInformation.svelte";
// @ts-expect-error Exercise parent prop updates with Svelte's reactive proxy.
import { proxy } from "../node_modules/svelte/src/internal/client/proxy.js";

it("retries song context for the same station and artist and ignores an outdated answer", async () => {
  const target = document.createElement("div"); document.body.append(target);
  let finishFirst!: (value: unknown) => void;
  const loadArtist = vi.fn().mockImplementationOnce(() => new Promise(resolve => {finishFirst=resolve;}))
    .mockResolvedValueOnce({artist:{name:"Beck"},biography:"Current song artist biography.",links:[]});
  const props = proxy({track:{id:"radio:mellow",artist:"Beck",title:"Earlier song",isrc:null},loadArtist,onArtist:()=>{}});
  const instance = mount(ArtistInformation,{target,props});
  try {
    await tick();
    props.track={...props.track,title:"Morning"};
    await tick(); await tick();
    expect(loadArtist).toHaveBeenCalledTimes(2);
    expect(target.textContent).toContain("Current song artist biography.");
    finishFirst({artist:{name:"Other Beck"},biography:"Outdated biography.",links:[]});
    await tick(); await tick();
    expect(target.textContent).not.toContain("Outdated biography.");
    expect(target.textContent).toContain("Current song artist biography.");
  } finally { await unmount(instance); target.remove(); }
});

it("attributes a Wikipedia biography and opens its article and license", async () => {
  const target = document.createElement("div"); document.body.append(target);
  const url = "https://en.wikipedia.org/wiki/Example_artist";
  const profile = { artist: {name:"Example"}, biography:"An artist.", biographySource:"Wikipedia", links:[{provider:"wikipedia",label:"Wikipedia biography",url}] };
  const instance = mount(ArtistInformation, {target, props:{track:{id:"1",artist:"Example"},loadArtist:async()=>profile,onArtist:()=>{}}});
  await tick(); await tick();
  const buttons = [...target.querySelectorAll("button")];
  buttons.find(button => button.textContent?.includes("Wikipedia"))!.click();
  buttons.find(button => button.textContent?.includes("CC BY-SA"))!.click();
  expect(callMock).toHaveBeenCalledWith("open_external_url", {url});
  expect(callMock).toHaveBeenCalledWith("open_external_url", {url:"https://creativecommons.org/licenses/by-sa/4.0/"});
  await unmount(instance); target.remove();
});

it("renders Discogs biography links safely and preserves paragraph breaks", async () => {
  const target = document.createElement("div"); document.body.append(target);
  const profile = { artist: {name:"Marty Robbins"}, biography:"First\r\n\r\n[url=https://en.wikipedia.org/wiki/Little_Jimmy_Dickens]Jimmy Dickens[/url] [a2118004] <script>bad</script>", biographySource:"Discogs", links:[] };
  const instance = mount(ArtistInformation, {target, props:{track:{id:"2",artist:"Marty Robbins"},loadArtist:async()=>profile,onArtist:()=>{}}});
  await tick(); await tick();
  const paragraph = target.querySelector("p")!;
  expect(paragraph.textContent).toContain("First\n\nJimmy Dickens Artist on Discogs <script>bad</script>");
  expect(paragraph.querySelector("script")).toBeNull();
  [...paragraph.querySelectorAll("button")].find(button => button.textContent === "Jimmy Dickens")!.click();
  expect(callMock).toHaveBeenCalledWith("open_external_url", {url:"https://en.wikipedia.org/wiki/Little_Jimmy_Dickens"});
  await unmount(instance); target.remove();
});

it("asks for an AI text only when the sources know nothing, and labels it", async () => {
  const note = {text:"A singer from Lyon.",model:"test/info"};
  callMock.mockReset();
  callMock.mockImplementation(async (command: string) => command === "get_artist_ai_text" ? note : undefined);
  const settle = async () => { for (let i = 0; i < 8; i++) await tick(); };
  const show = async (loadArtist: () => Promise<unknown>, track: Record<string, unknown> = {}) => {
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(ArtistInformation, {target, props:{track:{id:"radio:1",artist:"Annelise",title:"Paper Lantern",album:null,...track},loadArtist,onArtist:()=>{}}});
    await settle();
    const text = target.textContent!;
    await unmount(instance); target.remove();
    return text;
  };
  const asked = () => callMock.mock.calls.filter(([command]) => command === "get_artist_ai_text");
  const written = await show(async () => null);
  expect(written).toContain("A singer from Lyon.");
  expect(written).toContain("Written by AI, may contain mistakes · test/info");
  expect(asked()).toEqual([["get_artist_ai_text", {track:{title:"Paper Lantern",artist:"Annelise",album:null,releaseDate:null,genre:null,label:null}}]]);
  callMock.mockRejectedValueOnce(new Error("[credit] private provider text"));
  const refused = await show(async () => null);
  expect(refused).toContain("Your AI key is out of credit or has reached its limit.");
  expect(refused).not.toContain("private provider text");
  // A biography, a busy source or a missing title: no request.
  expect(await show(async () => ({artist:{name:"Annelise"},biography:"Real.",links:[]}))).not.toContain("Written by AI");
  await show(async () => { throw new Error("busy"); });
  await show(async () => null, {title:""});
  expect(asked()).toHaveLength(2);
  // The AI does not know the artist either.
  note.text = null as never;
  expect(await show(async () => null, {id:"radio:2"})).toContain("Artist information is not available for this recording.");
});

it("offers the switch where nothing is known, and asks once it is on", async () => {
  let on = false;
  callMock.mockReset();
  callMock.mockImplementation(async (command: string) => command === "get_artist_ai_text" && on ? {text:"A singer from Lyon.",model:"test/info"} : {text:null,model:null});
  const target = document.createElement("div"); document.body.append(target);
  const onAiTextSetting = vi.fn();
  const settle = async () => { for (let i = 0; i < 8; i++) await tick(); };
  const props = proxy({track:{id:"radio:5",artist:"Annelise",title:"Paper Lantern",album:null},loadArtist:async()=>null,onArtist:()=>{},onAiTextSetting});
  const instance = mount(ArtistInformation, {target, props});
  await settle();
  target.querySelector<HTMLButtonElement>('[data-testid="artist-ai-setting"]')!.click();
  expect(onAiTextSetting).toHaveBeenCalledOnce();
  on = true; props.onAiTextSetting = undefined; await settle();
  expect(target.textContent).toContain("A singer from Lyon.");
  expect(target.querySelector('[data-testid="artist-ai-setting"]')).toBeNull();
  await unmount(instance); target.remove();
});

it("links artists in the AI text through the lookup by name, and shows older texts without names", async () => {
  callMock.mockReset();
  callMock.mockImplementation(async (command: string) => command === "get_artist_ai_text" ? {text:"She sang in Harbour Nine.",names:["Harbour Nine"],model:"test/info"} : undefined);
  const target = document.createElement("div"); document.body.append(target);
  const onArtistName = vi.fn();
  const props = {track:{id:"radio:9",artist:"Annelise",title:"Paper Lantern",album:null},loadArtist:async()=>null,onArtist:()=>{},onArtistName};
  const instance = mount(ArtistInformation, {target, props});
  for (let i = 0; i < 8; i++) await tick();
  const link = [...target.querySelectorAll<HTMLButtonElement>("button.biography-link")].find(button => button.textContent === "Harbour Nine")!;
  link.click();
  expect(onArtistName).toHaveBeenCalledWith("Harbour Nine");
  // Nothing was looked up before the click.
  expect(callMock.mock.calls.map(([command]) => command)).toEqual(["get_artist_ai_text"]);
  await unmount(instance); target.remove();
});

const advance = async (ms: number) => { await vi.advanceTimersByTimeAsync(ms); for (let i = 0; i < 8; i++) await tick(); };
const busyTrack = { id: "radio:busy", artist: "Example Duo", title: "Example Song", album: null };

it("retries a busy catalog by itself and shows the text once it answers", async () => {
  vi.useFakeTimers();
  callMock.mockReset();
  const target = document.createElement("div"); document.body.append(target);
  const loadArtist = vi.fn().mockRejectedValueOnce(new Error("busy"))
    .mockResolvedValue({ artist: { name: "Example Duo" }, biography: "Found later.", links: [] });
  const instance = mount(ArtistInformation, { target, props: { track: busyTrack, loadArtist, onArtist: () => {} } });
  await advance(0);
  expect(target.textContent).toContain("Trying again…");
  await advance(3_000);
  expect(target.textContent).toContain("Found later.");
  expect(callMock.mock.calls.filter(([command]) => command === "get_artist_ai_text")).toEqual([]);
  await unmount(instance); target.remove(); vi.useRealTimers();
});

it("stops after a few retries, then asks for an AI text only when that is on", async () => {
  vi.useFakeTimers();
  for (const on of [false, true]) {
    callMock.mockReset();
    callMock.mockImplementation(async (command: string) => command === "get_artist_ai_text"
      ? { text: on ? "Written for you." : null, model: "test/info" } : undefined);
    const target = document.createElement("div"); document.body.append(target);
    const loadArtist = vi.fn().mockRejectedValue(new Error("busy"));
    const instance = mount(ArtistInformation, { target, props: { track: busyTrack, loadArtist, onArtist: () => {}, onAiTextSetting: on ? undefined : () => {} } });
    const asked = () => callMock.mock.calls.filter(([command]) => command === "get_artist_ai_text").length;
    for (const wait of [0, 3_000, 10_000]) { await advance(wait); expect(asked()).toBe(0); }
    await advance(30_000);
    await advance(120_000);
    expect(loadArtist).toHaveBeenCalledTimes(4);
    expect(asked()).toBe(1);
    expect(target.textContent).toContain(on ? "Written for you." : "Try again later.");
    expect(Boolean(target.querySelector('[data-testid="artist-ai-setting"]'))).toBe(!on);
    await unmount(instance); target.remove();
  }
  vi.useRealTimers();
});
