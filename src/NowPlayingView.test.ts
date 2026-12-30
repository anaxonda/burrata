// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/api", async importOriginal => {
 const api = await importOriginal<typeof import("./lib/api")>();
 return {...api, call: (command: string, args?: Record<string, unknown>) =>
   command === "get_artist_ai_text" ? Promise.resolve(null) : api.call(command, args)};
});
import NowPlayingView from "./NowPlayingView.svelte";
import type { Track } from "./lib/types";
import type { ArtistProfile } from "./lib/artist-types";
let cleanup: (() => Promise<void>) | undefined;
afterEach(async () => { await cleanup?.(); document.body.innerHTML = ""; });
const track: Track = {id:"one", provider:"spotify", providerId:"one", sourceUrl:"",title:"Turtledove",artist:"Domna Samiou, Michalis Zambas",album:"The Great North Wind",favorite:false,provenance:{}};
function setup(overrides: Record<string, unknown> = {}) {
 const props = {track,title:track.title,loadArtist:vi.fn().mockResolvedValue(null),onClose:vi.fn(),onArtist:vi.fn(),onQueue:vi.fn(),onFavorite:vi.fn(),...overrides};
 const instance = mount(NowPlayingView,{target:document.body,props}); cleanup=()=>unmount(instance); return props;
}
it("keeps missing metadata usable and routes queue, favorites and Escape to the existing player",async()=>{
 const props=setup(); await tick(); await tick();
 expect(document.querySelector("h1")?.textContent).toBe("Turtledove");
 expect(document.body.textContent).toContain("No more tracks queued");
 await vi.waitFor(() => expect(document.body.textContent).toContain("Artist information is not available"));
 expect(document.querySelector(".hero-art img.generated-cover")).not.toBeNull();
 (document.querySelector(".favorite") as HTMLButtonElement).click();
 (Array.from(document.querySelectorAll("button")).find(b=>b.textContent==="Open queue")!).click();
 window.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape"}));
 expect(props.onFavorite).toHaveBeenCalledOnce(); expect(props.onQueue).toHaveBeenCalledOnce(); expect(props.onClose).toHaveBeenCalledOnce();
 expect(document.body.textContent).not.toContain("Main Artist");
});
it("replaces the borrowed chapter album with its origin", async () => {
  setup({ track: { ...track, provenance: { chapter: { parentTrackId: "youtube:set", parentTitle: track.album } } } });
  await tick();
  expect(document.querySelector(".recording .album-caption")).toBeNull();
  expect(document.querySelector(".recording .chapter-link")?.textContent).toBe("from The Great North Wind");
});
it("shows the playlist on one line under the album and opens it", async () => {
 const target = {kind:"library" as const,id:"p"}; const onOpenPlaylistOrigin=vi.fn();
 setup({playlistOrigin:{name:"Yust Go Nuts at Christmas",service:"YouTube",target},onOpenPlaylistOrigin}); await tick();
 const line=document.querySelector<HTMLButtonElement>(".recording .playlist-origin")!;
 expect(line.title).toBe("From: Yust Go Nuts at Christmas · YouTube");
 line.click(); expect(onOpenPlaylistOrigin).toHaveBeenCalledWith(target);
});
it("shows available biography and next queue occurrence without starting playback",async()=>{
 const profile={artist:{name:"Domna Samiou"},biography:"A performer and researcher.",biographySource:"MusicBrainz"} as ArtistProfile;
 const loader=vi.fn().mockResolvedValue(profile);
 setup({loadArtist:loader,nextTrack:{...track,id:"two",title:"Ederlezi"}}); await tick();await tick();
 expect(loader).toHaveBeenCalledWith(track);
 expect(document.body.textContent).toContain("A performer and researcher.");
 expect(document.querySelector(".next-track")?.textContent).toContain("Ederlezi");
});
const tinyDesk: Track = {
  ...track, id: "youtube:_l1DbqVacBc", provider: "youtube", providerId: "_l1DbqVacBc",
  title: "Will Liverman: Tiny Desk Concert", artist: "", album: null,
  provenance: { channelName: "NPR Music", remotePlaylist: true },
};

it("shows the featured Tiny Desk artist on a legacy playlist row and offers artist search", async () => {
  const props = setup({ track: tinyDesk, title: tinyDesk.title });
  await tick();
  const link = document.querySelector<HTMLButtonElement>(".recording .artist-link")!;
  expect(link.textContent).toBe("Will Liverman");
  expect(link.classList.contains("entity-link")).toBe(true);
  expect(document.querySelector(".right-cards .credit-name")?.textContent).toBe("Will Liverman");
  expect(document.body.textContent).toContain("Featured artist from the video title");
  expect(document.body.textContent).not.toContain("Artist unknown");
  link.click();
  expect(props.onArtist).toHaveBeenCalledOnce();
  expect(props.loadArtist).not.toHaveBeenCalled();
});

it("does not infer a Tiny Desk artist for a different channel even when the uploader name matches", async () => {
  setup({ track: { ...tinyDesk, provenance: { channelName: "NPR Music", uploaderChannelId: "other-channel" } } });
  await tick();
  expect(document.querySelector(".recording .artist-caption")?.textContent).toBe("Artist unknown");
});

it("prefers an explicit artist over a featured name from an official channel title", async () => {
  setup({ track: { ...tinyDesk, artist: "Verified credit", provenance: { uploaderChannelId: "UC4eYXhJI4-7wSWc8UNRwD4A" } } });
  await tick();
  expect(document.querySelector(".recording .artist-link")?.textContent).toBe("Verified credit");
  expect(document.body.textContent).not.toContain("Featured artist from the video title");
});
it("restores keyboard focus to the opener on close",async()=>{
 const opener=document.createElement("button");document.body.append(opener);opener.focus();
 setup();await tick(); expect(document.activeElement?.getAttribute("aria-label")).toBe("Expanded Now Playing");
 await cleanup?.();cleanup=undefined;expect(document.activeElement).toBe(opener);
});
it("offers set, detected, and side-by-side fullscreen art choices and falls back when detection art is missing",async()=>{
 const onArtworkModeChange=vi.fn();
 setup({detectedArtworkUrl:"https://example.test/detected.jpg",artworkMode:"both",onArtworkModeChange});await tick();
 const artworkMenu=document.querySelector<HTMLDetailsElement>('.artwork-menu')!;
 expect(artworkMenu.open).toBe(false);
 expect(document.querySelector('.artwork-choice')?.closest('header')).not.toBeNull();
 expect(document.querySelector('.hero-art')?.classList.contains('both-art')).toBe(true);
 expect(document.querySelector('.hero-art img[alt="Detected track artwork"]')?.getAttribute('src')).toBe("https://example.test/detected.jpg");
 (document.querySelector('.artwork-menu summary') as HTMLElement).click();
 expect(artworkMenu.open).toBe(true);
 const options = [...artworkMenu.querySelectorAll<HTMLButtonElement>('[aria-label="Artwork display"] button')];
 expect(options.map(option => option.textContent?.trim())).toEqual(["Set artwork", "Detected track artwork", "Side by side"]);
 options.find(option => option.textContent?.trim() === "Detected track artwork")!.click();
 expect(onArtworkModeChange).toHaveBeenCalledWith("detected");
 expect(artworkMenu.open).toBe(false);
 await cleanup?.();cleanup=undefined;document.body.innerHTML="";
 setup({artworkMode:"detected",detectedArtworkUrl:null});await tick();
 expect(document.querySelector('.hero-art img.generated-cover')).not.toBeNull();
});
it("uses the dedicated detected artwork image in detected-only mode",async()=>{
 setup({detectedArtworkUrl:"https://example.test/detected.jpg",artworkMode:"detected"});await tick();
 const frame=document.querySelector<HTMLElement>(".hero-art")!;
 const image=frame.querySelector<HTMLImageElement>(".detected-artwork")!;
 expect(image.alt).toBe("Detected track artwork");
 expect(image.src).toBe("https://example.test/detected.jpg");
 expect(image.getAttribute("style")).toBeNull();
 expect(frame.classList.contains("both-art")).toBe(false);
 expect(document.querySelector(".detected-ambient")?.getAttribute("src")).toBe(image.getAttribute("src"));
});

it("uses the same source for cover art and background through image fallbacks",async()=>{
 const original="https://example.test/display-cover.jpg";
 const fallback="https://example.test/fallback-cover.jpg";
 setup({artworkUrl:original,track:{...track,artworkUrl:fallback}});await tick();
 const cover=()=>document.querySelector<HTMLImageElement>(".hero-art img:not(.artwork-ambient)")!;
 const ambient=()=>document.querySelector(".artwork-stage .artwork-ambient");
 expect(ambient()?.getAttribute("src")).toBe(original);
 cover().dispatchEvent(new Event("error"));await tick();
 expect(cover().getAttribute("src")).toBe(fallback);
 expect(ambient()?.getAttribute("src")).toBe(fallback);
 cover().dispatchEvent(new Event("error"));await tick();
 // With every source failed the generated cover stands in (and feeds the ambient backdrop).
 expect(document.querySelector(".hero-art img.generated-cover")).not.toBeNull();
 expect(ambient()?.getAttribute("src")).toBe(document.querySelector<HTMLImageElement>(".hero-art img.generated-cover")!.getAttribute("src"));
});
it("fits the entire fullscreen foreground and uses a separate ambient image", async () => {
  const artworkUrl = "https://example.test/wide-cover.jpg";
  setup({ artworkUrl, showFullArtwork: true });
  await tick();
  const foreground = document.querySelector(".hero-art img.contain-image");
  const ambient = document.querySelector(".hero-art img.artwork-ambient");
  expect(foreground?.getAttribute("src")).toBe(artworkUrl);
  expect(ambient?.getAttribute("src")).toBe(artworkUrl);
  expect(ambient?.classList.contains("contain-image")).toBe(false);
});

it("exposes the true fullscreen toggle in expanded Now Playing", async () => {
  const onToggleImmersive = vi.fn();
  setup({ immersive: true, onToggleImmersive });
  await tick();
  const button = document.querySelector<HTMLButtonElement>('button[aria-label="Exit true fullscreen"]')!;
  expect(button.getAttribute("aria-pressed")).toBe("true");
  button.click();
  expect(onToggleImmersive).toHaveBeenCalledOnce();
});

it("forwards lyrics seeking and the player bottom inset",async()=>{
 const onSeek=vi.fn();
 const loadLyrics=vi.fn().mockResolvedValue({status:"synced",provider:"lrclib",lines:[{id:"line-1",timeSeconds:12,text:"A timed lyric"}]});
 setup({onSeek,bottom:123,loadLyrics});await tick();
 expect(document.querySelector<HTMLElement>('.now-playing-view')?.style.bottom).toBe("123px");
 (document.querySelector('.lyrics-open') as HTMLButtonElement).click();
 await vi.waitFor(()=>expect(document.querySelector('.lyrics-seek-line')).not.toBeNull());
 (document.querySelector('.lyrics-seek-line') as HTMLButtonElement).click();
 expect(onSeek).toHaveBeenCalledWith(12);
 (document.querySelector('[aria-label="Maximize lyrics"]') as HTMLButtonElement).click();await tick();
 expect(document.querySelector<HTMLElement>('[aria-label="Fullscreen lyrics"]')?.style.bottom).toBe("123px");
});

it("puts only artwork on the opening stage and keeps the recording details beneath it",async()=>{
 setup({bottom:88});await tick();
 const panel=document.querySelector<HTMLElement>(".now-playing-view")!;
 expect(panel.style.bottom).toBe("88px");
 expect(panel.style.getPropertyValue("--player-inset")).toBe("88px");
 expect(panel.scrollTop).toBe(0);
 const stage=panel.firstElementChild!;
 expect(stage.classList.contains("artwork-stage")).toBe(true);
 expect(stage.querySelector(".hero-art")).not.toBeNull();
 expect(stage.querySelector("header, h1, .cards, button")).toBeNull();
 const details=stage.nextElementSibling!;
 expect(details.querySelector("header")).toBeNull();
 expect(details.querySelector(".recording h1")?.textContent).toBe(track.title);
 expect(details.querySelector(".favorite")).not.toBeNull();
 expect(details.querySelector(".cards .artist-card")).not.toBeNull();
 expect(details.querySelector(".cards .right-cards")).not.toBeNull();
});

it("dismisses the artwork menu before Escape exits Now Playing",async()=>{
 const props=setup({detectedArtworkUrl:"https://example.test/detected.jpg",onArtworkModeChange:vi.fn()});await tick();
 const menu=document.querySelector<HTMLDetailsElement>('.artwork-menu')!;
 const trigger=menu.querySelector('summary')!;
 trigger.click();
 trigger.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));
 expect(menu.open).toBe(false);
 expect(props.onClose).not.toHaveBeenCalled();
 expect(document.activeElement).toBe(trigger);
 trigger.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));
 expect(props.onClose).toHaveBeenCalledOnce();
});

it("shows the selected music video runtime", async () => {
  setup({ musicVideoVersion: "music video version · 4:34" });
  await tick();
  expect(document.body.textContent).toContain("music video version · 4:34");
});

it("routes horizontal artwork swipes and dismisses on a downward swipe", async () => {
  const artworkGestures = { onSwipeLeft: vi.fn(), onSwipeRight: vi.fn(), onSwipeDown: vi.fn() };
  setup({ artworkGestures });
  await tick();
  const stage = document.querySelector(".artwork-stage")!;
  const swipe = (x: number, y: number) => {
    for (const type of ["pointerdown", "pointermove", "pointerup"]) {
      const start = type === "pointerdown";
      stage.dispatchEvent(Object.assign(new MouseEvent(type, { clientX: start ? 0 : x, clientY: start ? 0 : y }),
        { pointerId: 1, pointerType: "touch" }));
    }
  };
  swipe(-90, 3); swipe(90, 0); swipe(1, 100); swipe(1, -100); swipe(0, 20);
  for (const handler of Object.values(artworkGestures)) expect(handler).toHaveBeenCalledOnce();
});

it("a finger tap on the artwork calls onArtworkTap; a mouse click only where clicks tap too", async () => {
  const onArtworkTap = vi.fn();
  setup({ onArtworkTap }); await tick();
  const stage = document.querySelector<HTMLElement>(".artwork-stage")!;
  const press = (pointerType: string) => { stage.dispatchEvent(Object.assign(new MouseEvent("pointerdown", { bubbles: true }), { pointerType })); stage.click(); };
  press("mouse");
  expect(onArtworkTap).not.toHaveBeenCalled();
  press("touch");
  expect(onArtworkTap).toHaveBeenCalledTimes(1);
  await cleanup?.(); document.body.innerHTML = "";
  setup({ onArtworkTap, artworkClickTaps: true }); await tick();
  document.querySelector<HTMLElement>(".artwork-stage")!.click();
  expect(onArtworkTap).toHaveBeenCalledTimes(2);
});
it("drops the album line when it only repeats the artist (internet radio station as artist and album)", async () => {
  setup({ track: { ...track, artist: "Radio Paradise", album: "Radio Paradise", title: "Radio Paradise · Mellow Mix" }, title: "Radio Paradise · Mellow Mix" }); await tick();
  expect(document.querySelector(".album-link, .album-caption")).toBeNull();
  expect(document.querySelectorAll(".artist-link").length).toBe(1);
});
it("keeps a real album line", async () => {
  setup(); await tick();
  expect(document.querySelector(".album-caption, .album-link")?.textContent).toBe("The Great North Wind");
});
it("draws the no-artwork cover without text (title and artist are shown beside it)", async () => {
  setup(); await tick();
  const src = decodeURIComponent((document.querySelector(".hero-art img.generated-cover") as HTMLImageElement).src);
  expect(src).not.toContain("<text");
});

it("casts the record's shadow from a still layer beside the turning disc", async () => {
  setup({ artworkStyle: "record" }); await tick();
  const shadow = document.querySelector(".record-shadow")!;
  expect(shadow.parentElement).toBe(document.querySelector(".hero-art.record")!.parentElement);
});

it("holds the ambient drift while paused", async () => {
  setup({ ambientBackground: true, playing: false }); await tick();
  expect(document.querySelector(".np-backdrop")?.classList.contains("drift-paused")).toBe(true);
  await cleanup?.(); document.body.innerHTML = "";
  setup({ ambientBackground: true, playing: true }); await tick();
  expect(document.querySelector(".np-backdrop")?.classList.contains("drift-paused")).toBe(false);
});

it("double tap on the artwork uses the player's handlers, shows the skip, and holds back the single tap only while on", async () => {
  const { artworkGesturePrefs } = await import("./lib/artwork-gesture-prefs.svelte");
  const artworkTransport = { togglePlay: vi.fn(), previous: vi.fn(), next: vi.fn(), seek: vi.fn(), position: () => 50, duration: () => 200, canSeek: () => true, identity: () => "e1" };
  const onArtworkTap = vi.fn();
  setup({ artworkTransport, onArtworkTap }); await tick();
  const stage = document.querySelector<HTMLElement>(".artwork-stage")!;
  stage.getBoundingClientRect = () => ({ left: 0, width: 300 }) as DOMRect;
  const tap = (x: number) => {
    for (const type of ["pointerdown", "pointerup"]) stage.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, clientX: x, clientY: 9 }), { pointerId: 1, pointerType: "touch" }));
    stage.click();
  };
  tap(280); tap(280); await tick();
  expect(artworkTransport.seek).toHaveBeenCalledWith(60);
  expect(document.querySelector(".skip-hint.right")?.textContent).toBe("+10 s");
  expect(onArtworkTap).not.toHaveBeenCalled();
  artworkGesturePrefs.set({ doubleTap: false }); await tick();
  tap(150);
  expect(onArtworkTap).toHaveBeenCalledOnce();
  expect(stage.classList.contains("double-tap")).toBe(false);
  artworkGesturePrefs.set({ doubleTap: true });
});
it("passes the translation setting on to its lyrics card, and offers none without it",async()=>{
 for(const openTranslationSettings of [vi.fn(),undefined]){
  setup({openTranslationSettings,loadLyrics:vi.fn().mockResolvedValue({status:"unsynced",provider:"lrclib",sourceHash:"h",lines:[{id:"a",timeSeconds:null,text:"Una línea"}]})});
  for(let i=0;i<8;i++){await Promise.resolve();await tick();}
  document.querySelector<HTMLButtonElement>(".lyrics-card .lyrics-open")?.click();
  for(let i=0;i<8;i++){await Promise.resolve();await tick();}
  document.querySelector<HTMLButtonElement>('.lyrics-card [aria-label="Show translation"]')!.click();
  await tick();
  const notice=document.querySelector(".lyrics-card .translation-notice")!;
  const link=[...notice.querySelectorAll("button")].find(button=>button.textContent==="Open settings");
  expect(Boolean(link)).toBe(Boolean(openTranslationSettings));
  link?.click();
  if(openTranslationSettings) expect(openTranslationSettings).toHaveBeenCalledOnce();
  await cleanup?.(); cleanup=undefined; document.body.innerHTML="";
 }
});
it("draws both artworks as two covers, not as one record",async()=>{
 setup({artworkStyle:"record",recordLabel:"cover",detectedArtworkUrl:"https://example.test/detected.jpg",artworkMode:"both"});await tick();
 const art=document.querySelector(".hero-art")!;
 expect(art.classList.contains("both-art")).toBe(true);
 expect(art.classList.contains("record")).toBe(false);
 expect(document.querySelector(".record-sheen, .record-shadow")).toBeNull();
});
it("has no artist card for a video whose artist is only its uploader", async () => {
  const video: Track = { ...track, id: "youtube:abcdefghijk", provider: "youtube", providerId: "abcdefghijk", title: "Winter Song", artist: "uploader1969", provenance: { artistSource: "uploader", channelName: "uploader1969" } };
  const props = setup({ track: video, title: video.title }); await tick(); await tick();
  expect(document.body.textContent).not.toContain("About the artist");
  expect(props.loadArtist).not.toHaveBeenCalled();
});
