// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount, createRawSnippet } from "../node_modules/svelte/src/index-client.js";
import { openAlbumMenu, menuButton } from "./album-menu-test-helper";
// @ts-expect-error Use the browser store runtime with the Svelte test mount.
import { fromStore, writable } from "../node_modules/svelte/src/store/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ArtistProfile, ArtistRef, ArtistReleasePage, ArtistReleaseRef, ArtistSearchResult } from "./lib/artist-types";
import type { Track } from "./lib/types";

vi.mock("svelte", async () => {
  // @ts-expect-error Match the browser runtime used by the direct import above.
  return await import("../node_modules/svelte/src/index-client.js");
});
import * as phoneLayout from "./lib/phone.svelte";
import ArtistPage from "./ArtistPage.svelte";
import { chooseSort, durationInput, setDirection, sortRow } from "./test-list-controls";
import { providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";
import { call } from "./lib/api";
vi.mock("./lib/api", async (original) => ({ ...(await original<typeof import("./lib/api")>()), call: vi.fn(async () => undefined) }));

const artist = (id: string, name = id): ArtistSearchResult => ({
  artist: { provider: "musicbrainz", id }, name, sourceUrl: `https://musicbrainz.org/artist/${id}`,
});
const release = (id: string, title: string, sourceUrl: string, primaryType: string): ArtistReleaseRef => ({
  release: { provider: "musicbrainz", id }, title, sourceUrl, primaryType, tracks: [],
  credits: [{ name: "Big Thief", role: "artist", sourceUrl }],
});
const emptyReleasePage = (artistId: string, items: ArtistReleaseRef[] = [], nextCursor: string | null = null): ArtistReleasePage => ({
  artist: { provider: "musicbrainz", id: artistId }, items, nextCursor, sourceCoverage: [], warnings: [],
});
function profile(result: ArtistSearchResult, page = emptyReleasePage(result.artist.id)): ArtistProfile {
  return {
    artist: result, aliases: [], biography: null, biographySource: null, imageUrl: null,
    genres: [], tags: [], sourceTags: [], links: [], topTracks: [], releases: page,
    discogsAvailable: false, lastfmAvailable: false, sourceCoverage: [], warnings: [],
  };
}

let destroy: (() => void) | undefined;
let snapshotInstance: {captureNavigationSnapshot:(key:string)=>string;restoreNavigationSnapshot:(key:string)=>Promise<void>};
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); vi.useRealTimers(); });
const topProviderOf = (t: ParentNode) => t.querySelector('[aria-label="Artist top tracks"]')?.getAttribute("data-provider");
const dataSourceSelect = (t: ParentNode) => t.querySelector<HTMLSelectElement>('select[aria-label="Top tracks source"]');
const pressedChip = (t: ParentNode, group: string) => t.querySelector(`[aria-label="${group}"] .fp-chip[aria-pressed="true"]`)?.textContent;
const pickChip = (t: ParentNode, group: string, label: string) => [...t.querySelectorAll<HTMLButtonElement>(`[aria-label="${group}"] .fp-chip`)].find(b => b.textContent === label)!.click();
async function settle() { for (let i = 0; i < 20; i++) await Promise.resolve(); await tick(); }
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(ArtistPage, { target, props: Object.defineProperties({
    activeTrack: null, localTracks: [], searchArtists: vi.fn(async () => ({ query: "", page: 1, pageSize: 25, hasMore: false, results: [], warnings: [] })),
    getArtistProfile: vi.fn(async (ref: { id: string }) => profile(artist(ref.id))),
    getArtistReleases: vi.fn(async (ref: { id: string }) => emptyReleasePage(ref.id)),
    getArtistTracks: vi.fn(async (ref: { id: string }) => ({ artist: ref, items: [], source: "MusicBrainz", warnings: [] })),
    getArtistCollaborations: vi.fn(async (ref: { id: string }) => ({ artist: ref, items: [], sourceCoverage: [], warnings: [] })),
    resolveRecordingMetadata: vi.fn(), onApplyMetadata: vi.fn(),
  }, Object.getOwnPropertyDescriptors(props)) as never });
  snapshotInstance=instance;
  destroy = () => unmount(instance);
  return target;
}

function stubStorage(){const stored=new Map<string,string>();vi.stubGlobal("localStorage",{getItem:(k:string)=>stored.get(k)??null,setItem:(k:string,v:string)=>stored.set(k,v),removeItem:(k:string)=>stored.delete(k),clear:()=>stored.clear()});}

describe("ArtistPage", () => {
  it("links loaded artist places with distinct origin and association labels", async () => {
    const ref = { ...artist("location-artist", "Fixture Artist"), artistType: "Group", country: "CA" };
    const beginArea = { mbid: "00000000-0000-4000-8000-000000000001", name: "Montréal", type: "City" };
    const associatedArea = { mbid: "00000000-0000-4000-8000-000000000002", name: "Canada", type: "Country", countryCode: "CA" };
    const getArtistProfile = vi.fn(async () => ({ ...profile(ref), beginArea, associatedArea }));
    const onExploreArtistPlace = vi.fn();
    const target = render({ initialArtistRef: ref.artist, getArtistProfile, onExploreArtistPlace });
    await settle();
    expect(onExploreArtistPlace).not.toHaveBeenCalled();
    const line = target.querySelector(".artist-summary")!;
    expect(line.textContent).toContain("Canada · formed in Montréal");
    expect(line.textContent).not.toMatch(/Main association|Explore artists/);
    target.querySelector<HTMLButtonElement>('[aria-label="Explore artists in Canada"]')!.click();
    target.querySelector<HTMLButtonElement>('[aria-label="Explore artists in Montréal"]')!.click();
    expect(onExploreArtistPlace.mock.calls).toEqual([[{ area: associatedArea }], [{ area: beginArea }]]);
    expect(getArtistProfile).toHaveBeenCalledTimes(1);
  });

  const storefront = { provider: "bandcamp", id: "https://fixture.bandcamp.com" } as const;
  function labelRelease(id: string, title: string, credit: string): ArtistReleaseRef {
    const sourceUrl = `${storefront.id}/album/${id}`;
    return {
      ...release(id, title, sourceUrl, "Album"), release: { provider: "bandcamp", id: `album:${id}` },
      label: "Fixture label", credits: [{ name: credit, role: "artist credit", sourceUrl }],
    };
  }

  const marker = (id: string) => createRawSnippet(() => ({ render: () => `<div class="mobile-list-prelude" data-testid="${id}"><button class="mobile-list-back">←</button></div>` }));

  it("phone: Back sits inside the hero (no bar above it), and the filter row holds its pinned copy", async () => {
    const ref = artist("hero-artist", "Hero Artist");
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getArtistProfile: async () => profile(ref), mobilePrelude: marker("full"), mobileBack: marker("back-only") });
    await settle();
    expect(target.querySelector('[data-testid="full"]')).toBeNull();
    expect(target.querySelector('.artist-heading > .hero-back [data-testid="back-only"]')).not.toBeNull();
    expect(target.querySelectorAll(".mobile-list-back").length).toBe(2);
    const row = target.querySelector(".artist-list-controls")!;
    expect(row.querySelector(".mobile-list-back")).not.toBeNull();
    expect(row.hasAttribute("data-hero-row")).toBe(true);
    expect(row.hasAttribute("data-pinned")).toBe(false);
    expect(target.querySelectorAll(".artist-provider-menu").length).toBe(1);
    expect(target.querySelector(".artist-actions .artist-provider-menu")).not.toBeNull();
    expect(target.querySelector('[data-testid="artist-page-options"]')?.textContent).toBe("Page options…");
  });

  it("shows a Concerts tab only for an artist Relisten lists by MusicBrainz id, asked once", async () => {
    const listed = "5441c29d-3602-4898-b1a1-b77fa23b8e50";
    const ref = artist(listed, "Listed Artist"), other = artist("83d91898-7763-47d7-b03b-b92132375c47", "Listed Artist Jr");
    const read = vi.mocked(call);
    const original = read.getMockImplementation()!;
    const asked: unknown[] = [];
    read.mockImplementation((async (command: string, args?: { query: string }) => {
      if (command !== "search_live_artists") return original(command as never, args as never);
      asked.push(args!.query);
      return { artists: [{ id: "a", name: "Listed Artist", slug: "a", musicbrainzId: listed, url: "" }] };
    }) as never);
    const onOpenConcerts = vi.fn();
    try {
      for (const [subject, tabs] of [[ref, ["Overview", "Discography", "Tracks", "Concerts"]], [ref, ["Overview", "Discography", "Tracks", "Concerts"]], [other, ["Overview", "Discography", "Tracks"]]] as const) {
        const target = render({ initialArtistRef: subject.artist, onOpenConcerts, getArtistProfile: async () => profile(subject) });
        await settle();
        expect([...target.querySelectorAll('[aria-label="Artist sections"] button')].map(button => button.textContent)).toEqual(tabs);
        const tab = target.querySelector<HTMLButtonElement>('[data-testid="artist-tab-concerts"]');
        tab?.click();
        // The list is the Concerts page's own, shown here.
        if (tab) await vi.waitFor(() => expect(target.querySelector(".concert-view.embedded")).not.toBeNull(), { timeout: 10_000 });
      }
      expect(onOpenConcerts).not.toHaveBeenCalled();
      expect(asked).toEqual([listed, other.artist.id]);
    } finally { read.mockImplementation(original); }
  });

  it.each([
    ["Person", null, ""], ["Group", null, ""], ["Orchestra", null, "Orchestra"], ["Person", "CL", "Person · Chile"],
  ])("shows no facts line for a bare %s with country %s", async (artistType, country, line) => {
    const ref = { ...artist(`facts-${artistType}-${country}`, "Fixture Artist"), artistType, country };
    const target = render({ initialArtistRef: ref.artist, getArtistProfile: async () => profile(ref) });
    await settle();
    expect(target.querySelector(".artist-summary")?.textContent ?? "").toBe(line);
  });

  it("starts a phone’s facts line with the country, without the type or birthplace", async () => {
    vi.spyOn(await import("./lib/phone.svelte"), "isPhone").mockReturnValue(true);
    const ref = { ...artist("facts-phone", "Fixture Artist"), artistType: "Person", country: "CL", beginDate: "1903-02-06", endDate: "1991-06-09", disambiguation: "pianist" };
    const beginArea = { mbid: "00000000-0000-4000-8000-000000000001", name: "Chillán", type: "City" };
    const target = render({ initialArtistRef: ref.artist, getArtistProfile: async () => ({ ...profile(ref), beginArea }), onExploreArtistPlace: vi.fn() });
    await settle();
    expect(target.querySelector(".artist-summary")?.textContent).toBe("Chile · 1903–1991 · pianist");
    expect(target.querySelector('.artist-summary [aria-label="Explore artists in Chile"]')).not.toBeNull();
    vi.restoreAllMocks();
  });

  // Each of these devices is handed no Concerts action by the app, or is refused by its server.
  it.each([
    ["is given no Concerts action", false, null],
    ["is a guest without online search", true, "This guest cannot search online."],
    ["is a paired device whose server refuses", true, "This device is not allowed to change that on the server."],
  ])("shows no Concerts tab where the device %s", async (_why, action, refusal) => {
    const mbid = action ? (refusal!.includes("guest") ? "0b7c9a52-1111-4aaa-8aaa-000000000001" : "0b7c9a52-1111-4aaa-8aaa-000000000002") : "0b7c9a52-1111-4aaa-8aaa-000000000003";
    const ref = artist(mbid, "Listed Artist");
    const read = vi.mocked(call);
    const original = read.getMockImplementation()!;
    let asked = 0;
    read.mockImplementation((async (command: string, args?: never) => {
      if (command !== "search_live_artists") return original(command as never, args);
      asked++;
      throw new Error(refusal ?? "unexpected");
    }) as never);
    try {
      const target = render({ initialArtistRef: ref.artist, getArtistProfile: async () => profile(ref), ...(action ? { onOpenConcerts: vi.fn() } : {}) });
      await settle();
      expect(target.querySelector('[data-testid="artist-tab-concerts"]')).toBeNull();
      expect(asked).toBe(action ? 1 : 0);
    } finally { read.mockImplementation(original); }
  });

  it.each([false, true])("keeps the Save toggle in More on a small phone (saved %s)", async saved => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    vi.spyOn(phoneLayout, "isSmallPhone").mockReturnValue(true);
    const ref = artist("small-concert-artist", "Small Concert Artist");
    const savedId = `artist:ref:musicbrainz:${ref.artist.id}`;
    const read = vi.mocked(call);
    const original = read.getMockImplementation()!;
    read.mockImplementation((async (command: string) =>
      command === "get_library_entity" ? { explicitlySaved: saved } : undefined) as never);
    const onOpenArtistProvider = vi.fn();
    try {
      const target = render({ initialArtistRef: ref.artist, onPlayTrack: vi.fn(), mobileBack: marker("back-only"),
        onOpenArtistProvider, getArtistProfile: async () => profile(ref) });
      await settle();
      const actions = target.querySelector(".artist-actions")!;
      expect(actions.querySelector(".collection-play")).not.toBeNull();
      expect(actions.querySelector(".collection-shuffle")).toBeNull();
      expect(actions.querySelector(":scope > .save-artist")).toBeNull();
      const menu = actions.querySelector<HTMLDetailsElement>(".artist-provider-menu")!;
      menu.open = true;
      const provider = menu.querySelector<HTMLButtonElement>('[aria-label="Open MusicBrainz"]')!;
      provider.click();
      expect(onOpenArtistProvider).toHaveBeenCalledWith(ref.artist, ref.name);
      expect(menu.open).toBe(false);

      menu.open = true;
      const save = menu.querySelector<HTMLButtonElement>(".save-artist")!;
      expect(save.textContent?.trim()).toBe(saved ? "Remove from Library" : "Save to Library");
      save.click();
      await settle();
      expect(menu.open).toBe(false);
      if (saved) expect(read).toHaveBeenCalledWith("remove_library_entity_save", { id: savedId });
      else expect(read).toHaveBeenCalledWith("save_library_artist", { entry: expect.objectContaining({ id: savedId }) });
      expect(save.textContent?.trim()).toBe(saved ? "Save to Library" : "Remove from Library");
    } finally {
      read.mockImplementation(original);
    }
  });

  it("name-only page: an unresolved artist shows a quiet Find this artist action", async () => {
    vi.useFakeTimers();
    const findNameOnlyArtist = vi.fn(async () => ({ status: "none" as const }));
    const ref = artist("thin-artist", "Ruby Waters");
    const target = render({ initialArtistRef: null, artistName: "Ruby Waters", activeTrack: { title: "6 Feet Under" }, findNameOnlyArtist,
      searchArtists: async () => ({ query: "", page: 1, pageSize: 25, hasMore: false, results: [ref], warnings: [] }),
      getArtistProfile: async () => profile(ref), onUpgradeArtist: vi.fn() });
    await settle(); await vi.advanceTimersByTimeAsync(2000); await settle();
    expect(findNameOnlyArtist).toHaveBeenCalledWith("Ruby Waters", "6 Feet Under", expect.anything());
    expect(target.querySelector(".find-artist-action")?.textContent).toBe("Find this artist");
  });

  it("name-only page: one verified candidate upgrades the page in place", async () => {
    vi.useFakeTimers();
    const resolved = { status: "resolved" as const, artist: { provider: "youtube-music" as const, id: "UCx" }, linked: [], name: "Ruby Waters" };
    const onUpgradeArtist = vi.fn();
    const ref = artist("thin-artist", "Ruby Waters");
    render({ initialArtistRef: null, artistName: "Ruby Waters", activeTrack: { title: "6 Feet Under" }, findNameOnlyArtist: async () => resolved, onUpgradeArtist,
      searchArtists: async () => ({ query: "", page: 1, pageSize: 25, hasMore: false, results: [ref], warnings: [] }), getArtistProfile: async () => profile(ref) });
    await settle(); await vi.advanceTimersByTimeAsync(2000); await settle();
    expect(onUpgradeArtist).toHaveBeenCalledWith(resolved);
  });

  it("offers the artist note in the ⋯ menu and shows no separate Add button", async () => {
    const ref = artist("note-artist", "Note Artist");
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getArtistProfile: async () => profile(ref) });
    await settle();
    const action = target.querySelector<HTMLButtonElement>('[data-testid="artist-note-action"]');
    expect(action?.textContent).toBe("Add artist note");
    expect(target.querySelector(".artist-provider-menu")?.contains(action!)).toBe(true);
    expect(target.querySelector(".note-add")).toBeNull();
  });

  it("renders linked editions as one row with a Latin alias and stored edition labels and independent album actions", async () => {
    const ref = { ...artist("trifonov", "Даниил Трифонов"),
      nameAliases: [{ name: "Daniil Trifonov", locale: "en", primary: true }] };
    const youtube = { provider: "youtube-music", id: "UCaaaaaaaaaaaaaaaaaaaaaa" } as const;
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const primary = { ...release("sur", "Mi Historia Americana: Sur", "https://musicbrainz.org/release-group/sur", "Album"),
      year: 2026, trackCount: 39 };
    const remote = (source: ArtistRef, id: string, title: string, trackCount: number, year = 2026) => ({
      ...primary, release: { provider: source.provider, id }, sourceUrl: `https://source.test/${id}`, title, trackCount, year,
    });
    const spotifyEdition = remote(spotify, "sur-spotify", "Mi historia americana Sur", 39);
    const deluxe = remote(youtube, "sur-yt", "Mi Historia Americana: Sur (Deluxe)", 42);
    const getReleaseTracks = vi.fn(async (_release: ArtistReleaseRef, _artist: ArtistRef, _signal: AbortSignal) => []);
    const target = render({
      initialArtistRef: ref.artist, linkedArtistRefs: [youtube, spotify], initialSection: "releases",
      getReleaseTracks, onPlayTrack: vi.fn(),
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [primary])),
      getArtistReleases: async (source: ArtistRef) => ({ ...emptyReleasePage(source.id,
        source.provider === "spotify" ? [spotifyEdition, remote(spotify, "sur-old", primary.title, 39, 2021)]
          : source.provider === "youtube-music" ? [deluxe, remote(youtube, "sur-live", `${primary.title} (Live)`, 39)]
            : [primary]), artist: source }),
    });
    await settle();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Daniil Trifonov");
    expect(target.querySelector(".artist-heading")?.textContent).toContain("Даниил Трифонов");
    const cards = [...target.querySelectorAll(".release-card")];
    expect(cards).toHaveLength(3);
    const shared = cards.find(card => card.querySelector('[aria-label="Album sources"]'))!;
    expect(shared.querySelectorAll('[aria-label="Album sources"] [role="img"]')).toHaveLength(3);
    expect(shared.querySelector('[data-release-editions]')?.getAttribute("data-release-editions")).toContain(deluxe.sourceUrl);
    await openAlbumMenu(shared);
    expect(shared.querySelector("select")?.textContent).toContain("Deluxe");
    expect(target.textContent).not.toContain("0 of 39 owned");
    expect(getReleaseTracks).not.toHaveBeenCalled();
    shared.querySelector<HTMLButtonElement>('button[aria-label^="Play album"]')!.click();
    await settle();
    expect(getReleaseTracks).toHaveBeenCalledWith(spotifyEdition, spotify, expect.any(AbortSignal));
    shared.querySelector<HTMLButtonElement>('button[aria-expanded]')!.click();
    await settle();
    expect(getReleaseTracks).toHaveBeenCalledWith(primary, ref.artist, expect.any(AbortSignal));
  });

  it("uses the complete Spotify Ruibal edition for album actions and playback from displayed tracks", async () => {
    const ref = artist("ruibal", "Javier Ruibal");
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const mb = { ...release("ruibal-mb", "Ruibal", "https://musicbrainz.org/release-group/ruibal", "Album"), year: 2020 };
    const remote = { ...mb, release: { provider: "spotify" as const, id: "ruibal-sp" }, sourceUrl: "https://open.spotify.com/album/ruibal" };
    const mbTracks: Track[] = ["Amor en la red", "Física cuántica", "Astronomía"].map((title, index) => ({
      id: `mb-${index}`, provider: "musicbrainz", providerId: `mb-${index}`, title, artist: ref.name,
      sourceUrl: "", discNumber: 1, trackNumber: index + 1, durationSeconds: null, favorite: false, provenance: {},
    }));
    const spotifyTracks = mbTracks.map((track, index) => ({
      ...track, provider: "spotify", id: `spotify-${index}`, providerId: `spotify-${index}`, durationSeconds: 230 + index,
      discNumber: null, trackNumber: null, provenance: { position: index + 1, positionScope: "album" },
    }));
    const getReleaseTracks = vi.fn(async (edition: ArtistReleaseRef) => edition.release.provider === "spotify" ? spotifyTracks : mbTracks);
    const onPlayTrack = vi.fn(), onQueueTracks = vi.fn(), onDownloadAlbum = vi.fn();
    const target = render({
      initialArtistRef: ref.artist, linkedArtistRefs: [spotify], initialSection: "releases",
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [mb])),
      getArtistReleases: async (source: ArtistRef) => ({ ...emptyReleasePage(source.id, [remote]), artist: source }),
      getReleaseTracks, onPlayTrack, onQueueTracks, onDownloadAlbum, playingTrack: spotifyTracks[1],
    });
    await settle();
    const card = target.querySelector(".release-card")!;
    expect(target.querySelectorAll(".release-card")).toHaveLength(1);
    expect(card.querySelector("[data-release-editions]")?.textContent).toContain("MusicBrainz");
    card.querySelector<HTMLButtonElement>('button[aria-label="Play album Ruibal"]')!.click();
    await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(spotifyTracks[0], spotifyTracks, 0);
    expect(getReleaseTracks.mock.calls.map(([edition]) => edition.release.provider)).toEqual(["spotify"]);
    for (const [label, mode] of [["Play album Ruibal next", "next"], ["Queue album Ruibal", "append"]]) {
      await openAlbumMenu(card);
      card.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!.click();
      await settle();
      expect(onQueueTracks).toHaveBeenLastCalledWith(spotifyTracks, mode);
    }
    await openAlbumMenu(card);
    card.querySelector<HTMLButtonElement>('button[aria-label="Download album Ruibal"]')!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledWith(spotifyTracks, remote);
    card.querySelector<HTMLButtonElement>("button[aria-expanded]")!.click();
    await settle();
    card.querySelector<HTMLButtonElement>('.expanded-tracks button[aria-label="Play Física cuántica"]')!.click();
    await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(spotifyTracks[1], spotifyTracks, 1);
    const filter = card.querySelector<HTMLInputElement>('[aria-label="Filter loaded release tracks"]')!;
    filter.value = "Física";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(card.querySelectorAll("li.current")).toHaveLength(1);
    expect(card.querySelector("li.current")?.textContent).toContain("Física cuántica");
  });

  it("honors a Bandcamp preference ahead of an equally complete Spotify album", async () => {
    const ref = artist("ruibal-preferences", "Javier Ruibal");
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const bandcamp = { provider: "bandcamp", id: "https://fixture.bandcamp.com" } as const;
    const mb = { ...release("pref-mb", "Ruibal", "https://musicbrainz.org/release-group/prefs", "Album"), year: 2020,
      credits: [{ name: ref.name, role: "artist", sourceUrl: ref.sourceUrl }] };
    const remote = (source: ArtistRef, sourceUrl: string) => ({
      ...mb, release: { provider: source.provider, id: `${source.provider}-album` }, sourceUrl,
    });
    const onPlayTrack = vi.fn();
    const getReleaseTracks = vi.fn(async (edition: ArtistReleaseRef): Promise<Track[]> => [{
      id: edition.release.id, providerId: edition.release.id, provider: edition.release.provider,
      title: "Amor en la red", artist: ref.name, sourceUrl: edition.sourceUrl,
      durationSeconds: 230, favorite: false, provenance: {},
    }]);
    const target = render({
      initialArtistRef: ref.artist, linkedArtistRefs: [spotify, bandcamp], initialSection: "releases",
      albumPlaybackSourceOrder: ["bandcamp"], onPlayTrack, getReleaseTracks,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [mb])),
      getArtistReleases: async (source: ArtistRef) => ({ ...emptyReleasePage(source.id, [remote(source, source.provider === "spotify"
        ? "https://open.spotify.com/album/prefs" : "https://fixture.bandcamp.com/album/prefs")]), artist: source }),
    });
    await settle();
    expect(target.querySelectorAll('[aria-label="Album sources"] [role="img"]')).toHaveLength(3);
    target.querySelector<HTMLButtonElement>('button[aria-label="Play album Ruibal"]')!.click();
    await settle();
    const song = expect.objectContaining({ provider: "bandcamp" });
    expect(onPlayTrack).toHaveBeenCalledWith(song, [song], 0);
    expect(getReleaseTracks.mock.calls.map(([edition]) => edition.release.provider)).toEqual(["bandcamp"]);
  });

  it("still plays the only MusicBrainz edition when it lacks duration metadata", async () => {
    const ref = artist("only-mb", "Only MusicBrainz");
    const album = release("only", "Only album", "https://musicbrainz.org/release-group/only", "Album");
    const track: Track = { id: "only-track", provider: "musicbrainz", providerId: "only-track",
      title: "Only track", artist: ref.name, sourceUrl: "", durationSeconds: null, favorite: false, provenance: {} };
    const onPlayTrack = vi.fn();
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases", onPlayTrack,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => [track],
    });
    await settle();
    target.querySelector<HTMLButtonElement>('button[aria-label="Play album Only album"]')!.click();
    await settle();
    expect(onPlayTrack).toHaveBeenCalledWith(track, [track], 0);
  });

  it("merges the composer-first Tchaikovsky edition across three providers", async () => {
    const ref = artist("trifonov-classical", "Daniil Trifonov");
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const youtube = { provider: "youtube-music", id: "UCaaaaaaaaaaaaaaaaaaaaaa" } as const;
    const monochrome = { provider: "monochrome", id: "12345" } as const;
    const composer = { name: "Pyotr Ilyich Tchaikovsky", artist: { provider: "musicbrainz" as const, id: "tchaikovsky" },
      role: "composer", sourceUrl: ref.sourceUrl };
    const performer = { name: ref.name, artist: ref.artist, role: "performer", sourceUrl: ref.sourceUrl };
    const title = "Tchaikovsky: The Sleeping Beauty; Children's Album; Piano Sonata, Op. 80; Theme and Variations, Op. 19/6";
    const edition = (source: ArtistRef, id: string, credits: ArtistReleaseRef["credits"]) => ({
      ...release(id, title, `https://fixture.test/${id}`, "Album"), release: { provider: source.provider, id },
      year: 2025, trackCount: 53, credits,
    });
    const unrelated = edition(monochrome, "other-performer", [composer]);
    const items = {
      spotify: [edition(spotify, "spotify-classical", [performer, composer])],
      "youtube-music": [edition(youtube, "youtube-classical", [performer])],
      monochrome: [edition(monochrome, "monochrome-classical", [composer, performer]), unrelated],
    };
    const target = render({
      initialArtistRef: ref.artist, linkedArtistRefs: [spotify, youtube, monochrome], initialSection: "releases",
      getArtistProfile: async () => profile(ref),
      getArtistReleases: async (source: ArtistRef) => ({
        ...emptyReleasePage(source.id, items[source.provider as keyof typeof items] ?? []), artist: source,
      }),
    });
    await settle();
    const rows = [...target.querySelectorAll(".release-card")];
    // The unrelated edition credits another artist, so it moves to "Appears on".
    expect(rows).toHaveLength(1);
    const joined = rows.find(row => row.querySelector('[aria-label="Album sources"]'))!;
    expect(joined.querySelectorAll('[aria-label="Album sources"] [role="img"]')).toHaveLength(3);
    const urls = JSON.parse(joined.querySelector("[data-release-editions]")!.getAttribute("data-release-editions")!);
    expect(urls).toContain(items.monochrome[0].sourceUrl);
    expect(urls).not.toContain(unrelated.sourceUrl);
  });

  it.each([
    ["Destination Rachmaninov", "The Piano Concertos, Paganini Rhapsody, Transcriptions", undefined, undefined, 1],
    ["Greatest Hits", "Vol. 2", 20, 20, 2],
    ["Greatest Hits", "The Collection", undefined, undefined, 2],
    ["Destination Rachmaninov", "The Piano Concertos", 20, 21, 2],
    ["Destination Rachmaninov", "The Piano Concertos", 20, 20, 1],
  ] as const)("groups MusicBrainz subtitle variants only with compatible evidence (%s: %s)", async (base, subtitle, a, b, count) => {
    const ref = { ...artist("00000000-0000-4000-8000-000000000001", "Даниил Трифонов"),
      nameAliases: [{ name: "Daniil Trifonov", locale: "en", primary: true }] };
    const performer = { name: ref.name, artist: ref.artist, role: "performer", sourceUrl: ref.sourceUrl };
    const unrelated = { name: "Рахманинов", artist: { provider: "musicbrainz" as const, id: "rachmaninov" },
      role: "composer", sourceUrl: ref.sourceUrl };
    const first = { ...release("base", base, "https://musicbrainz.org/release-group/base", "Album"),
      releaseGroupId: "base", credits: [performer, unrelated], year: 2023, trackCount: a };
    const second = { ...release("subtitle", `${base}: ${subtitle}`, "https://musicbrainz.org/release-group/subtitle", "Album"),
      releaseGroupId: "subtitle", credits: [performer], year: 2023, trackCount: b };
    const page = emptyReleasePage(ref.artist.id, [first, second]);
    const track: Track = { id: "classical-track", provider: "musicbrainz", providerId: "classical-track",
      sourceUrl: "", artist: ref.name, title: "Piano Concerto", favorite: false, provenance: {
        classicalWork: { classical: true },
        recordingRelations: [{ type: "performer", artist: { id: ref.artist.id, name: ref.name } }],
      } };
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases",
      getArtistProfile: async () => profile(ref, page), getArtistReleases: async () => page,
      getReleaseTracks: async () => [track],
    });
    await settle();
    const rows = [...target.querySelectorAll(".release-card")];
    expect(rows).toHaveLength(count);
    expect(rows[0].textContent).toContain("Daniil Trifonov");
    expect(rows[0].textContent).not.toContain("Даниил Трифонов");
    if (count === 1) {
      rows[0].querySelector<HTMLButtonElement>("button[aria-expanded]")!.click();
      await settle();
      expect(rows[0].querySelector('.track-subtitle [title="Performer"]')?.textContent).toBe("Daniil Trifonov");
    }
  });

  it("folds case, diacritics and dashes and uses matching credit IDs before their spelling", async () => {
    const ref = artist("case-artist", "Yo-Yo Ma");
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const pairs = [
      ["En vivo en el Gran Rex 2006", "En Vivo en el Gran Rex 2006", 2024, "Yo-Yo Ma", "Yo–Yo Ma"],
      ["Préludes / Piano Sonata no. 2", "Preludes : Piano Sonata No. 2", 2002, "Frédéric Chopin", "Fryderyk Chopin"],
      ["New Impossibilities ‐ Live", "New Impossibilities — Live", 2007, "Yo-Yo Ma", "Yo‑Yo Ma"],
    ] as const;
    const page = (source: ArtistRef) => ({
      ...emptyReleasePage(source.id, pairs.map(([mb, sp, year, leftName, rightName], index) => {
        const mbRow = source.provider === "musicbrainz";
        const id = `${source.provider}-${index}`;
        const credits: ArtistReleaseRef["credits"] = [{ name: mbRow ? leftName : rightName, role: "artist",
          sourceUrl: ref.sourceUrl, artist: index === 1 ? ref.artist : undefined }];
        if (index === 2) credits.unshift({ name: "Guest performer", artist: { provider: "musicbrainz", id: "guest" },
          role: "performer", sourceUrl: ref.sourceUrl });
        return { ...release(id, mbRow ? mb : sp, `https://fixture.test/${id}`, "Album"),
          release: { provider: source.provider, id }, credits, year };
      })), artist: source,
    });
    const target = render({
      initialArtistRef: ref.artist, linkedArtistRefs: [spotify], initialSection: "releases",
      getArtistProfile: async () => profile(ref, page(ref.artist)), getArtistReleases: async (source: ArtistRef) => page(source),
    });
    await settle();
    expect(target.querySelectorAll(".release-card")).toHaveLength(3);
    expect(target.querySelectorAll('[aria-label="Album sources"]')).toHaveLength(3);
  });

  it("excludes Discogs appearances, unofficial and producer-only credits from Ruibal discography", async () => {
    const ref = { ...artist("ruibal", "Javier Ruibal"), artist: { provider: "discogs", id: "643508" } as const };
    const rows = [
      ["Zenetlanos", "Zenet", "Appearance"], ["El Siglo Del Loro", "Pala", "TrackAppearance"],
      ["La Paloma De Picasso", "Luis Pastor", "Producer"], ["La Sonrisa De Krahe", "Various", "Main"],
      ["Unofficial record", "Javier Ruibal", "UnofficialRelease"], ["Ruibal album", "Javier Ruibal", "Main"],
    ].map(([title, name, role], index) => ({
      ...release(String(index), title, `https://www.discogs.com/release/${index}`, "Album"),
      release: { provider: "discogs" as const, id: String(index) }, credits: [{ name, role, sourceUrl: ref.sourceUrl }],
    }));
    const page = { ...emptyReleasePage(ref.artist.id, rows), artist: ref.artist };
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases", getArtistProfile: async () => profile(ref, page),
    });
    await settle();
    const cards = [...target.querySelectorAll(".release-card")];
    expect(cards).toHaveLength(1);
    expect(cards[0].textContent).toContain("Ruibal album");
  });

  it.each(["en-US", "C", "en_US"])("renders the captured Trifonov profile with locale %s", async locale => {
    vi.spyOn(navigator, "language", "get").mockReturnValue(locale);
    const { default: fixture } = await import("./test-fixtures/trifonov-profile-live.json");
    const captured = fixture.result as unknown as ArtistProfile;
    const target = render({
      initialArtistRef: captured.artist.artist, initialSection: "releases",
      getArtistProfile: async () => captured,
      getArtistReleases: async () => ({ ...captured.releases, nextCursor: null }),
    });
    await settle();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Daniil Trifonov");
    expect(target.querySelectorAll(".release-card").length).toBeGreaterThan(0);
  });

  it("renders a large canonical classical catalog after a MusicBrainz route redirect", async () => {
    const requested = artist("d41468ad-65f9-4b68-9b2b-f5fdcac88c45");
    const canonical = { ...artist("00000000-0000-4000-8000-000000000007", "Даниил Трифонов"),
      nameAliases: [{ name: "Daniil Trifonov", locale: "en", primary: true }] };
    const composer = { name: "Pyotr Ilyich Tchaikovsky", artist: { provider: "musicbrainz" as const, id: "composer" },
      role: "composer", sourceUrl: requested.sourceUrl };
    const performer = { name: canonical.name, artist: canonical.artist, role: "performer", sourceUrl: canonical.sourceUrl };
    const entries = Array.from({ length: 180 }, (_, index) =>
      ({ ...release(`classical-${index}`, `Classical album ${index}`, `https://musicbrainz.org/release-group/classical-${index}`, "Album"),
        credits: [composer, performer], year: 2025 }));
    const page = emptyReleasePage(canonical.artist.id, entries);
    const read = vi.fn<() => Promise<ArtistProfile>>()
      .mockResolvedValueOnce(profile(canonical, page))
      .mockImplementation(() => new Promise<ArtistProfile>(() => {}));
    const target = render({ initialArtistRef: requested.artist, initialSection: "releases", getArtistProfile: read });
    await settle();
    expect(read).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledWith(requested.artist);
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Daniil Trifonov");
    expect(target.querySelectorAll(".release-card")).toHaveLength(180);
    expect(target.textContent).not.toContain("Loading artist…");
    const snapshot = snapshotInstance.captureNavigationSnapshot("canonical-artist");
    await snapshotInstance.restoreNavigationSnapshot(snapshot);
    await settle();
    expect(read).toHaveBeenCalledTimes(1);
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Daniil Trifonov");
  });

  it("keeps discography rows and artwork nodes when playback props change", async () => {
    const ref = artist("stable-art", "Stable Artist");
    const items = ["one", "two"].map(id => ({
      ...release(id, `Album ${id}`, `https://musicbrainz.org/release-group/${id}`, "Album"),
      artworkUrls: [`https://art.test/${id}.jpg`],
    }));
    const track = (id: string): Track => ({ id, provider: "spotify", providerId: id, sourceUrl: "", artist: ref.name, title: id, favorite: false, provenance: {} });
    const playing = writable<Track | null>(null);
    const buffering = writable<Track | null>(null);
    const paused = writable(false);
    const playingNow = fromStore(playing), bufferingNow = fromStore(buffering), pausedNow = fromStore(paused);
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases",
      get playingTrack() { return playingNow.current; },
      get bufferingTrack() { return bufferingNow.current; },
      get paused() { return pausedNow.current; },
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, items)),
    });
    await settle();
    const rows = [...target.querySelectorAll(".release-card")];
    const images = [...target.querySelectorAll(".release-card img")];
    expect(rows).toHaveLength(2);
    expect(images).toHaveLength(2);
    const sources = images.map(image => image.getAttribute("src"));
    for (const change of [() => playing.set(track("a")), () => buffering.set(track("b")), () => paused.set(true), () => playing.set(track("c"))]) {
      change();
      await settle();
      expect([...target.querySelectorAll(".release-card")].every((row, index) => row === rows[index])).toBe(true);
      expect(target.querySelectorAll(".release-card")).toHaveLength(2);
      const after = [...target.querySelectorAll(".release-card img")];
      expect(after.every((image, index) => image === images[index])).toBe(true);
      expect(after.map(image => image.getAttribute("src"))).toEqual(sources);
    }
  });

  it("clears Trifonov's header and rows as soon as the route moves to Ruibal", async () => {
    const previous = artist("trifonov-route", "Daniil Trifonov");
    const next = artist("ruibal-route", "Javier Ruibal");
    const route = writable(previous.artist);
    const current = fromStore(route);
    let finish!: (profile: ArtistProfile) => void;
    const pending = new Promise<ArtistProfile>(resolve => { finish = resolve; });
    const previousPage = emptyReleasePage(previous.artist.id, [release("old-album", "Trifonov album", "https://fixture.test/old", "Album")]);
    const target = render({
      get initialArtistRef() { return current.current; },
      artistName: previous.name, initialSection: "releases",
      getArtistProfile: async (source: ArtistRef) => source.id === previous.artist.id ? profile(previous, previousPage) : pending,
    });
    await settle();
    expect(target.querySelector(".artist-heading")?.textContent).toContain(previous.name);
    route.set(next.artist);
    await settle();
    expect(target.textContent).not.toContain(previous.name);
    expect(target.textContent).not.toContain("Trifonov album");
    finish(profile(next));
    await settle();
    expect(target.querySelector(".artist-heading")?.textContent).toContain(next.name);
  });

  it("retries MusicBrainz once while keeping linked Spotify albums visible", async () => {
    vi.useFakeTimers();
    const ref = artist("mb-temporary-failure", "Fixture artist");
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const remote = { ...release("remote-album", "Spotify album", "https://fixture.test/spotify", "Album"),
      release: { provider: spotify.provider, id: "remote-album" } };
    const getArtistReleases = vi.fn(async (source: ArtistRef) => {
      if (source.provider === "musicbrainz") throw new Error("private MusicBrainz HTTP 503 body");
      return { ...emptyReleasePage(source.id, [remote]), artist: source };
    });
    const target = render({
      initialArtistRef: ref.artist, linkedArtistRefs: [spotify], initialSection: "releases",
      getArtistProfile: async () => { throw new Error("MusicBrainz temporarily unavailable"); },
      getArtistReleases,
    });
    await settle();
    expect(target.querySelector(".release-card")?.textContent).toContain("Spotify album");
    const mbReads = () => getArtistReleases.mock.calls.filter(([source]) => source.provider === "musicbrainz");
    expect(mbReads()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1999);
    expect(mbReads()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    await settle();
    expect(mbReads()).toHaveLength(2);
    expect(target.querySelector(".catalog-provider-details")?.textContent).toContain("Retry");
    expect(target.textContent).not.toContain("HTTP 503");
    expect(target.querySelector(".release-card")?.textContent).toContain("Spotify album");
  });

  it("merges slow providers independently, retries one outage and keeps the current control focused", async () => {
    vi.useFakeTimers();
    const ref = artist("javier-ruibal", "Javier Ruibal");
    const discogs: ArtistRef = { provider: "discogs", id: "643508" };
    const youtube: ArtistRef = { provider: "youtube-music", id: "UCaaaaaaaaaaaaaaaaaaaaaa" };
    const sueno = {
      ...release("sueno", "Sueño", "https://musicbrainz.org/release-group/sueno", "Album"), year: 2012,
    };
    const editions: Record<string, ArtistReleaseRef> = {
      discogs: { ...sueno, release: { provider: "discogs", id: "1" }, sourceUrl: "https://www.discogs.com/master/1" },
      "youtube-music": { ...sueno, title: "Ruibal", release: { provider: "youtube-music", id: "MPREb123" }, sourceUrl: "https://music.youtube.com/browse/MPREb123" },
    };
    let youtubeAttempts = 0;
    const corroborateArtist = vi.fn(async (_seed: unknown, provider: string) => {
      if (provider === "discogs") {
        await new Promise(resolve => setTimeout(resolve, 8000));
        return { status: "linked", artist: discogs, evidence: { rule: "X" } };
      }
      if (++youtubeAttempts === 1) {
        await new Promise(resolve => setTimeout(resolve, 10000));
        throw new Error("Provider returned HTTP 403");
      }
      return { status: "linked", artist: youtube, evidence: { rule: "R1" } };
    });
    const primary = emptyReleasePage(ref.artist.id, [sueno]);
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases",
      artistSearchProviders: [{ id: discogs.provider, name: "Discogs" }, { id: youtube.provider, name: "YouTube Music" }],
      getArtistProfile: async () => ({ ...profile(ref, primary), warnings: ["Provider returned HTTP 403"] }),
      getArtistReleases: async (source: ArtistRef) => source.provider === "musicbrainz" ? primary : {
        ...emptyReleasePage(source.id, [editions[source.provider]]), artist: source,
      },
      loadArtistOverrides: async () => ({ links: [], unlinks: [] }),
      corroborateArtist,
    });
    await settle();
    const control = target.querySelector<HTMLInputElement>('[aria-label="Search discography"]')!;
    expect(control.closest(".artist-list-controls.sticky-toolbar")?.parentElement).toBe(target.querySelector(".artist-page"));
    const scroller = target.querySelector<HTMLElement>(".artist-page")!;
    const rect = (top: number, bottom: number) => ({ x: 0, y: top, left: 0, right: 100, top, bottom, width: 100, height: bottom - top, toJSON: () => ({}) });
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this === scroller) return rect(0, 300);
      if (this.classList.contains("release-card")) {
        const index = [...target.querySelectorAll(".release-card")].indexOf(this);
        const top = 35 + index * 50 - scroller.scrollTop;
        return rect(top, top + 50);
      }
      return originalRect.call(this);
    });
    control.focus();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe(ref.name);
    expect(target.querySelectorAll(".release-card")).toHaveLength(1);
    const rowsBefore = target.querySelectorAll(".linked-provider-icons > *").length;

    await vi.advanceTimersByTimeAsync(8100);
    await settle();
    expect(target.querySelectorAll(".linked-provider-icons > *").length).toBeGreaterThan(rowsBefore);
    expect(target.querySelectorAll(".release-card")).toHaveLength(1);
    expect(target.querySelector(".release-card")?.textContent).toContain("2 versions");
    expect(document.activeElement).toBe(control);

    await vi.advanceTimersByTimeAsync(61_000);
    await settle();
    expect(youtubeAttempts).toBe(1);
    await vi.advanceTimersByTimeAsync(2000);
    await settle();
    expect(youtubeAttempts).toBe(2);
    expect(target.querySelectorAll(".linked-provider-icons > *").length).toBeGreaterThan(rowsBefore);
    expect(target.querySelectorAll(".release-card")).toHaveLength(2);
    expect(scroller.scrollTop).toBe(50);
    expect(target.textContent).not.toContain("HTTP 403");
    expect(document.activeElement).toBe(control);
  });

  it("merges a guest's verified Discogs artist, then drops it when access changes", async () => {
    const ref = artist("guest-linked", "Guest Linked");
    const discogs = { provider: "discogs", id: "1234567" } as const;
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const artistAccess = writable(["musicbrainz", "discogs"]);
    const grants = fromStore(artistAccess);
    const corroborateArtist = vi.fn(), loadArtistOverrides = vi.fn();
    const linkedRelease = { ...release("release-d", "Verified Discogs release", "https://www.discogs.com/release/3592", "Album"),
      release: { provider: "discogs" as const, id: "3592" } };
    let finish!: (page: ArtistReleasePage) => void;
    const pending = new Promise<ArtistReleasePage>(resolve => { finish = resolve; });
    const getArtistReleases = vi.fn(async (artistRef: ArtistSearchResult["artist"]) =>
      artistRef.provider === "discogs" ? pending : emptyReleasePage(ref.artist.id));
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases", hostFeatures: false, guestDiscogsInApp: true,
      get guestCatalogProviders() { return grants.current; },
      linkedArtistRefs: [discogs, spotify], onOpenArtistProvider: vi.fn(),
      getArtistProfile: async () => ({ ...profile(ref), links: [{ label: "Discogs", url: "https://www.discogs.com/artist/9999999" }] }),
      getArtistReleases, corroborateArtist, loadArtistOverrides,
    });
    await settle();
    expect(target.querySelector('[aria-label="Open Discogs"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Open Spotify"]')).toBeNull();
    expect(getArtistReleases).toHaveBeenCalledWith(discogs, null);
    expect(getArtistReleases.mock.calls.every(([ref]) => ref.id !== "9999999")).toBe(true);
    artistAccess.set(["musicbrainz"]);
    await settle();
    finish({ ...emptyReleasePage(discogs.id, [linkedRelease]), artist: discogs });
    await settle();
    expect(target.querySelector('[aria-label="Open Discogs"]')).toBeNull();
    expect(target.textContent).not.toContain("Verified Discogs release");
    expect(corroborateArtist).not.toHaveBeenCalled();
    expect(loadArtistOverrides).not.toHaveBeenCalled();
  });

  it("lists linked providers as one-line rows with in-app open, external arrow and a manage row", async () => {
    const ref = artist("menu-rows", "Menu Rows");
    ref.sourceUrl = "https://musicbrainz.org/artist/menu-rows";
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const bandcamp = { provider: "bandcamp", id: "https://fixture.bandcamp.com" } as const;
    const onOpenArtistProvider = vi.fn();
    const target = render({ initialArtistRef: ref.artist, linkedArtistRefs: [bandcamp, spotify], onOpenArtistProvider,
      getArtistProfile: async () => profile(ref) });
    await settle();
    const menu = target.querySelector<HTMLDetailsElement>(".artist-provider-menu")!;
    const icons = target.querySelector<HTMLElement>(".linked-provider-icons")!;
    // The header row sits under the name/meta line, not in the ⋯ menu; no duplicate "Open in…" list.
    expect(menu.querySelector(".provider-menu-heading")).toBeNull();
    expect(menu.querySelector(".provider-menu-row")).toBeNull();
    expect(menu.querySelector('select[aria-label="Data source"]')).toBeNull();
    // (a) icons carry provider names; in-app providers first, external-only (Bandcamp) last
    expect([...icons.children].map(node => node.getAttribute("title"))).toEqual(["MusicBrainz", "Spotify", "Bandcamp"]);
    // (b) click opens in app
    (icons.children[1] as HTMLButtonElement).click();
    expect(onOpenArtistProvider).toHaveBeenCalledWith(spotify, "Menu Rows");
    // (c) external-only provider is a link to the website; in-app ones are buttons
    const bandcampLink = icons.children[2] as HTMLAnchorElement;
    expect(bandcampLink.getAttribute("href")).toBe("https://fixture.bandcamp.com");
    expect(bandcampLink.target).toBe("_blank");
    expect(icons.children[0]!.tagName).toBe("BUTTON");
    // (d) Manage linked sources… toggles the old Sources section
    const manage = menu.querySelector<HTMLElement>(".artist-source-options > summary")!;
    expect(manage.textContent).toBe("Manage linked sources…");
    expect(menu.querySelectorAll(".provider-menu-divider")).toHaveLength(1);
    manage.click();
    expect(menu.querySelector<HTMLDetailsElement>(".artist-source-options")!.open).toBe(true);
  });

  it("keeps a confirmed Bandcamp label outside the shared artist discography", async () => {
    const ref = artist("fixture", "Hermanos Gutiérrez");
    const related = labelRelease("1", "Credited release", "Hermanos Gutierrez");
    const other = labelRelease("2", "Another artist’s release", "Someone Else");
    const getArtistReleases = vi.fn(async () => ({
      ...emptyReleasePage(storefront.id, [related, other]), artist: storefront,
    }));
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases", getArtistReleases,
      getArtistProfile: async () => ({ ...profile(ref), links: [{ label: "Bandcamp", url: `${storefront.id}/music` }] }),
      onOpenArtistProvider: vi.fn(),
    });
    await settle();
    expect(getArtistReleases).toHaveBeenCalledWith(storefront, null);
    expect(target.querySelectorAll(".release-card .album-title")).toHaveLength(0);
    expect(target.querySelector('.linked-provider-icons a[href="https://fixture.bandcamp.com"]')).not.toBeNull();
    expect([...target.querySelectorAll(".artist-provider-menu button")].some(button => button.textContent === "Open in Bandcamp")).toBe(false);

  });

  it("shows Bandcamp collaboration credits and hints at singles hidden by the Albums filter", async () => {
    const ref = artist("fixture", "Ry Cooder");
    const item = (id: string, kind: "album" | "track", title: string, credit: string): ArtistReleaseRef => {
      const sourceUrl = `${storefront.id}/${kind}/${id}`;
      return { ...release(id, title, sourceUrl, kind === "track" ? "Single" : ""), primaryType: kind === "track" ? "Single" : null,
        format: kind === "track" ? "Single" : "Album", release: { provider: "bandcamp", id: `${kind}:${id}` },
        label: null, credits: [{ name: credit, role: "artist credit", sourceUrl }] };
    };
    const items = [item("1", "album", "GET ON BOARD", "Taj Mahal & Ry Cooder"), item("2", "track", "Under My Thumb", "Ry Cooder"),
      item("3", "track", "Ten Commandments of Vietnam", "Ry Cooder"), item("4", "album", "Other Artist Album", "Someone Else")];
    const getArtistReleases = vi.fn(async (source: ArtistRef) => source.provider === "bandcamp"
      ? { ...emptyReleasePage(storefront.id, items), artist: storefront } : emptyReleasePage(source.id));
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases", getArtistReleases,
      getArtistProfile: async () => ({ ...profile(ref), links: [{ label: "Bandcamp", url: `${storefront.id}/music` }] }),
      onOpenArtistProvider: vi.fn(),
    });
    await settle();
    const list = target.querySelector(".release-list")?.textContent ?? "";
    expect(list).toContain("GET ON BOARD");
    expect(list).not.toContain("Other Artist Album");
    expect(list).not.toContain("Under My Thumb");
    expect(target.querySelector(".singles-hint")?.textContent).toContain("2 singles not shown");
    target.querySelector<HTMLButtonElement>(".singles-hint button")!.click();
    await settle();
    expect(target.querySelector(".release-list")?.textContent).toContain("Under My Thumb");
  });

  it("applies automation Discography filters through the page's own controls and rejects unavailable ones", async () => {
    const ref = artist("fixture", "Fixture Artist");
    const items = [release("a1", "Alpha Album", "https://musicbrainz.org/release/a1", "Album"),
      release("s1", "Beta Single", "https://musicbrainz.org/release/s1", "Single")];
    const target = render({
      initialArtistRef: ref.artist, initialSection: "releases",
      getArtistReleases: vi.fn(async (source: ArtistRef) => emptyReleasePage(source.id, items)),
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, items)),
    });
    await settle();
    const instance = snapshotInstance as unknown as { applyDiscographyOptions: (options: Record<string, unknown>) => Promise<Record<string, unknown>> };
    expect(target.querySelector(".release-list")?.textContent).toContain("Alpha Album");
    const applied = await instance.applyDiscographyOptions({ type: "singles", sort: "title", shared: false });
    await settle();
    expect(applied).toMatchObject({ type: "Singles & EPs", sort: "title", shared: false, source: "musicbrainz" });
    expect(pressedChip(target, "Release type")).toBe("Singles & EPs");
    expect(target.querySelector('[aria-label="Discography filters"] [data-sort][aria-checked="true"]')?.getAttribute("data-sort")).toBe("title");
    expect(target.querySelector(".release-list")?.getAttribute("data-shared")).toBe("false");
    expect(target.querySelector(".release-list")?.getAttribute("data-release-provider")).toBe("musicbrainz");
    expect(target.querySelector(".release-list")?.textContent).toContain("Beta Single");
    expect(target.querySelector(".release-list")?.textContent).not.toContain("Alpha Album");
    await expect(instance.applyDiscographyOptions({ source: "nonexistent-provider" })).rejects.toThrow("Unknown discography source");
    await expect(instance.applyDiscographyOptions({ type: "lps" })).rejects.toThrow("Unknown release type");
    await instance.applyDiscographyOptions({ type: "all", source: "all" });
    await settle();
    expect(target.querySelector(".release-list")?.getAttribute("data-shared")).toBe("true");
    expect(target.querySelector(".release-list")?.textContent).toContain("Alpha Album");
  });

  it("moves generic Bandcamp track provenance into the artist actions menu", async () => {
    const ref = artist("pisko", "Pisko");
    const sourceUrl = "https://nyegenyegetapes.bandcamp.com";
    const target = render({
      initialArtistRef: ref.artist,
      bandcampTrackOrigin: { trackId: "track-1", name: "Nyege Nyege Tapes", url: sourceUrl, label: false },
    });
    await settle();
    expect(target.textContent).not.toContain("From Nyege Nyege Tapes on Bandcamp");
    const menu = target.querySelector<HTMLDetailsElement>(".artist-provider-menu")!;
    menu.open = true;
    await settle();
    expect(menu.textContent).toContain("Track source");
    expect(menu.querySelector<HTMLAnchorElement>(`a[href="${sourceUrl}"]`)?.textContent).toContain("Bandcamp · Nyege Nyege Tapes");
  });

  it("opens a Bandcamp label directly without exposing artist actions", async () => {
    const label = { artist: storefront, name: "Fixture label", artistType: "Label", sourceUrl: storefront.id };
    const items = [labelRelease("1", "One release", "First Artist"), labelRelease("2", "Two releases", "Second Artist")];
    const onOpenArtistProvider = vi.fn();
    const onBrowseArtistProvider = vi.fn();
    const target = render({
      initialArtistRef: storefront, getArtistProfile: async () => profile(label, { ...emptyReleasePage(storefront.id, items), artist: storefront }),
      onOpenArtistProvider, onBrowseArtistProvider, onOpenConcerts: vi.fn(), onPlayTrack: vi.fn(),
    });
    await settle();
    expect(target.querySelector(".artist-heading")?.textContent).toContain("Bandcamp label");
    expect(target.querySelector(".artist-actions")?.textContent).not.toContain("Concerts");
    expect(target.querySelector(".artist-actions .collection-play")).toBeNull();
    expect([...target.querySelectorAll('[aria-label="Artist sections"] button')].map(button => button.textContent)).toEqual(["Discography"]);
    expect(target.querySelector(".artist-actions")?.textContent).not.toContain("Save to Library");
    expect(target.querySelector(".artist-provider-menu button")).toBeNull();
    expect(target.querySelector(".release-list")?.textContent).toContain("First Artist");
    expect(target.querySelector(".release-list")?.textContent).toContain("Second Artist");
  });

  it("keeps Bandcamp tracklists lazy and browseable when playback is disabled", async () => {
    const band = { artist: storefront, name: "Fixture Band", sourceUrl: storefront.id };
    const album = { ...labelRelease("1", "Browseable album", band.name), label: null };
    const track: Track = {
      id: "bandcamp:123", provider: "bandcamp", providerId: "123", sourceUrl: `${storefront.id}/track/song`,
      title: "Album song", artist: band.name, releaseDate: "2024-06-03", favorite: false, provenance: {},
    };
    const getReleaseTracks = vi.fn(async () => [track]);
    const target = render({
      initialArtistRef: storefront, bandcampPlaybackEnabled: false, getReleaseTracks,
      getArtistProfile: async () => profile(band, { ...emptyReleasePage(storefront.id, [album]), artist: storefront }),
      onPlayTrack: vi.fn(), onQueueTracks: vi.fn(), onDownloadAlbum: vi.fn(),
    });
    await settle();
    expect(getReleaseTracks).not.toHaveBeenCalled();
    expect(target.querySelector(".album-card-meta")?.textContent).not.toContain("2024-06-03");
    for (const action of ["Play album", "Queue album", "Download album"]) {
      await openAlbumMenu(target);
      expect(target.querySelector<HTMLButtonElement>(`[aria-label="${action} Browseable album"]`)?.disabled).toBe(true);
    }
    expect(target.querySelector(".release-card")?.textContent).toContain("Bandcamp playback is disabled.");
    [...target.querySelectorAll<HTMLButtonElement>(".release-card button")].find(button => button.textContent === "Preview tracks")!.click();
    await settle();
    expect(getReleaseTracks).toHaveBeenCalledWith(album, storefront, expect.any(AbortSignal));
    expect(target.querySelector('[aria-label="Browseable album tracks"]')?.textContent).toContain("Album song");
    expect(target.querySelector(".album-card-meta")?.textContent).toContain("2024-06-03");
  });

  it("reports a verified route artist name for a bare provider identity", async () => {
    const ref = { ...artist("fixture", "Verified Catalog Artist"),
      artist: { provider: "youtube-music" as const, id: "UCaaaaaaaaaaaaaaaaaaaaaa" } };
    const onArtistSelected = vi.fn();
    render({
      initialArtistRef: ref.artist,
      getArtistProfile: async () => profile(ref),
      onArtistSelected,
    });
    await settle();
    expect(onArtistSelected).toHaveBeenLastCalledWith(ref.artist, ref.name, false);
  });


  it.each([
    ["not configured", "Connect Last.fm in Settings to load top tracks."],
    ["unavailable", "Unavailable right now"],
    ["available", ""],
  ])("shows the specific Last.fm empty state for %s", async (status, message) => {
    const ref = artist("lastfm-coverage-artist", "Fixture Artist");
    const getArtistProfile = vi.fn(async () => ({
      ...profile(ref),
      sourceCoverage: [{ provider: "lastfm", status, detail: "" }],
    }));
    const target = render({
      initialArtistRef: ref.artist, initialSection: "overview", getArtistProfile,
    });
    await settle();
    // Nothing to list, nothing to do and nothing failed: no section at all.
    if (!message) expect(target.querySelector(".top-tracks")).toBeNull();
    else expect(target.querySelector(".top-tracks")?.textContent).toContain(message);
    const retry = [...target.querySelectorAll<HTMLButtonElement>(".top-tracks button")]
      .find(button => button.textContent === "Retry");
    if (status === "unavailable") {
      retry!.click();
      await settle();
      expect(getArtistProfile).toHaveBeenCalledTimes(2);
    } else {
      expect(retry).toBeUndefined();
    }
  });

  it("saves a verified complete release when its album card has no reported track count", async () => {
    const ref=artist('complete-library-artist','Complete Artist');
    const album=release('complete-library-album','Complete Record','https://musicbrainz.org/release/complete','Album');
    const songs:Track[]=[{id:'catalog:complete',provider:'catalog',providerId:'complete',sourceUrl:'',artist:'Complete Artist',title:'Song',favorite:false,provenance:{libraryAlbumSnapshot:{complete:true,total:1}}}];
    const save=vi.fn(async()=>{}),playlist=vi.fn();
    const target=render({initialArtistRef:ref.artist,initialSection:'releases',onSaveAlbumToLibrary:save,onAddAlbumToPlaylist:playlist,getArtistProfile:async()=>profile(ref,emptyReleasePage(ref.artist.id,[album])),getReleaseTracks:async()=>songs});
    await settle();
    menuButton(await openAlbumMenu(target), /^Save .* to Library$/)?.click();await settle();
    expect(save).toHaveBeenCalledWith(songs,album);
    expect(playlist).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(target.querySelector('.album-save-status')?.textContent).toContain('Album saved to library'));
  });

  it("lets a host with global navigation hide the duplicate search-results button", async () => {
    const ref = artist("host-navigation", "Host Artist");
    const target = render({ initialArtistRef: ref.artist, showSearchResultsButton: false,
      getArtistProfile: async () => profile(ref) });
    await settle();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Host Artist");
    expect(target.querySelector("button.back")).toBeNull();
  });

  it("renders albums with repeated unnumbered songs and repeated disc positions", async () => {
    const gillian = artist("gillian-welch", "Gillian Welch");
    const live = release("live", "The Palms, Davis CA", "https://musicbrainz.org/release/live", "Album");
    live.tracks = [
      { position: null, title: "Caleb Meyer", sourceUrl: live.sourceUrl },
      { position: null, title: "Caleb Meyer", sourceUrl: live.sourceUrl },
      { position: "1", title: "Time (The Revelator)", sourceUrl: live.sourceUrl },
      { position: "1", title: "Time (The Revelator)", sourceUrl: live.sourceUrl },
    ];
    const target = render({ initialArtistRef: gillian.artist, initialSection: "releases",
      getArtistProfile: async () => profile(gillian, emptyReleasePage(gillian.artist.id, [live])),
    });
    await settle();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Gillian Welch");
    expect(target.querySelector(".release-list")?.textContent).toContain("The Palms, Davis CA");
    const album = target.querySelector(".release-list .release-card")!;
    [...album.querySelectorAll("button")].find(button => button.textContent === "Preview tracks")!.click();
    await settle();
    const titles = [...target.querySelectorAll(".release-tracklist li")].map(item => item.textContent);
    expect(titles.filter(title => title?.includes("Caleb Meyer"))).toHaveLength(2);
    expect(titles.filter(title => title?.includes("Time (The Revelator)"))).toHaveLength(2);
  });
  it("supports keyboard album menu actions and announces download callback failures", async () => {
    const ref = artist("django", "Django Reinhardt");
    const album = release("django-release", "The Parisian Series", "https://musicbrainz.org/release/django-release", "Album");
    album.trackCount = 1;
    album.credits = [{ name: ref.name, artist: ref.artist, role: "artist credit", sourceUrl: ref.sourceUrl }];
    const songs: Track[] = [{ id: "django-song", provider: "catalog", providerId: "recording-1", sourceUrl: album.sourceUrl,
      artist: ref.name, title: "Swing 42", album: album.title, durationSeconds: 165, favorite: false, provenance: {} }];
    const onDownloadAlbum = vi.fn().mockRejectedValue(new Error("music folder is unavailable"));
    const onSearchAlbumSoulseek = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onDownloadAlbum,
      onSearchAlbumSoulseek, soulseekSearchAvailable: true,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => songs });
    await settle();
    const menu = await openAlbumMenu(target);
    expect(menu.getAttribute("aria-label")).toContain("The Parisian Series");
    const search = menu.querySelector<HTMLButtonElement>('[aria-label="Search album The Parisian Series on Soulseek"]')!;
    search.click(); await settle();
    expect(onSearchAlbumSoulseek).toHaveBeenCalledWith(album);
    expect(target.querySelector("dialog.album-menu")).toBeNull();
    (await openAlbumMenu(target)).querySelector<HTMLButtonElement>('[aria-label="Download album The Parisian Series"]')!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledWith(songs, album);
    await vi.waitFor(() => expect(target.querySelector('[role="status"]')?.textContent).toContain("Could not download this album."));
  });
  it("deduplicates the same Monochrome edition returned in both albums and releases before keyed rendering", async () => {
    const ref = { provider: "monochrome" as const, id: "154167137894666240" };
    const result: ArtistProfile = {
      artist: { artist: ref, name: "Gillian Welch", sourceUrl: `https://tracks.monochrome.st/artists/${ref.id}` },
      aliases: [], genres: [], tags: [], sourceTags: [], links: [], topTracks: [],
      releases: { artist: ref, items: [], nextCursor: null, sourceCoverage: [], warnings: [] },
      discogsAvailable: false, lastfmAvailable: false, sourceCoverage: [], warnings: [],
    };
    const sourceUrl = "https://tracks.monochrome.st/releases/196984799326765056";
    const sameEdition: ArtistReleaseRef = {
      release: { provider: "monochrome", id: "196984799326765056" }, title: "Soul Journey", year: 2003,
      releaseDate: "2003-06-03T00:00:00.000Z", primaryType: "ALBUM", trackCount: 10,
      tracks: [], artworkUrls: ["https://tracks.monochrome.st/proxy/mi/196984799326765056-1A01.jpg"],
      sourceUrl, credits: [{ name: "Gillian Welch", artist: ref, role: "artist credit", sourceUrl }],
    };
    result.releases = { ...result.releases, items: [sameEdition, { ...sameEdition }] };
    const target = render({ initialArtistRef: ref, initialSection: "overview", getArtistProfile: async () => result });
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Artist sections"] button:nth-child(2)')!.click();
    await settle();
    expect(target.querySelector('[aria-label="Discography filters"]')).not.toBeNull();
    expect(target.textContent).not.toContain("Genres and tags by source");
    expect(target.querySelectorAll(".release-list .release-card")).toHaveLength(1);
    expect(target.querySelector('[aria-label="Edition of Soul Journey"]')).toBeNull();
  });
  it("offers explicit Spotify discovery for the exact Discogs artist name without changing the active identity", async () => {
    const name = "The Artist — Live & Unfiltered";
    const discogsArtist = artist("discogs-42", name);
    discogsArtist.artist.provider = "discogs";
    discogsArtist.sourceUrl = "https://www.discogs.com/artist/42";
    const onBrowseArtistProvider = vi.fn();
    const target = render({ initialArtistRef: discogsArtist.artist, onBrowseArtistProvider,
      getArtistProfile: async () => profile(discogsArtist),
    });
    await settle();
    expect(onBrowseArtistProvider).not.toHaveBeenCalled();
    const browse = [...target.querySelectorAll<HTMLButtonElement>(".artist-provider-menu button")].find(button => button.textContent === "Find on Spotify")!;
    expect(browse.textContent).toBe("Find on Spotify");
    browse.click();
    expect(onBrowseArtistProvider).toHaveBeenCalledOnce();
    expect(onBrowseArtistProvider).toHaveBeenCalledWith(name, "spotify");
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe(name);
    expect(target.querySelector(".artist-heading .eyebrow")).toBeNull();
  });
  it("finds Gillian Welch on page one, opens her albums, and loads the next artist page in order", async () => {
    const gillian = artist("gillian-welch", "Gillian Welch");
    const other = artist("gillian-philip", "Gillian Philip");
    const searchArtists = vi.fn(async (_query: string, page: number) => ({
      query: "Gillian Welch", page, pageSize: 20, hasMore: page === 1,
      results: page === 1 ? [gillian] : [other], warnings: [],
    }));
    const target = render({ artistName: "Gillian Welch", initialSection: "releases", searchArtists,
      getArtistProfile: async () => profile(gillian, emptyReleasePage(gillian.artist.id, [
        release("revelator", "Time (The Revelator)", "https://musicbrainz.org/release/revelator", "Album"),
      ])),
    });
    await settle();
    expect(searchArtists).toHaveBeenCalledWith("Gillian Welch", 1);
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Load more artists")!.click();
    await settle();
    expect(searchArtists).toHaveBeenLastCalledWith("Gillian Welch", 2);
    target.querySelector<HTMLButtonElement>(".artist-result")!.click();
    await settle();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Gillian Welch");
    expect(target.querySelector(".tabs button.active")?.textContent).toBe("Discography");
    expect(target.textContent).toContain("Time (The Revelator)");
  });
  it("shows every loaded top track in Overview, not just five", async () => {
    const ref = artist("top-five", "Top Five Artist");
    const topTracks = ["A", "B", "C", "D", "E", "F", "G"].map(title => ({ id: title, provider: "lastfm", providerId: title, sourceUrl: "", artist: "Top Five Artist", title, durationSeconds: 100, favorite: false, provenance: [] }));
    const result = profile(ref);
    result.topTracks = topTracks;
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview", getArtistProfile: async () => result });
    await settle();
    expect([...target.querySelectorAll('[aria-label="Artist top tracks"] .track-title')].map(button => button.textContent?.trim())).toEqual(["A", "B", "C", "D", "E", "F", "G"]);
    expect([...target.querySelectorAll('[aria-label="Artist sections"] button')].map(button => button.textContent)).toEqual(["Overview", "Discography", "Tracks"]);
  });
  it("defaults the shared artist Top Tracks selector to the loaded YouTube Music shelf", async () => {
    const ref = artist("top-source-mb", "Top Source Artist");
    const youtube = { provider: "youtube-music" as const, id: "UCaaaaaaaaaaaaaaaaaaaaaa" };
    const spotify = { provider: "spotify" as const, id: "0123456789012345678901" };
    const lastfm: Track = { id: "lastfm-row", provider: "lastfm", providerId: "lastfm-row", sourceUrl: "", artist: ref.name, title: "Last.fm track", favorite: false, provenance: {} };
    const ytm: Track = { id: "ytm-row", provider: "youtube-music", providerId: "ytm-row", sourceUrl: "", artist: ref.name, title: "YouTube Music track", favorite: false, provenance: {} };
    const spotifyTrack: Track = { id: "spotify-row", provider: "spotify", providerId: "spotify-row", sourceUrl: "", artist: ref.name, title: "Spotify track", favorite: false, provenance: {} };
    const getArtistTopTracks = vi.fn(async (source: ArtistRef) => ({
      items: source.provider === "youtube-music" ? [ytm] : [spotifyTrack],
      nextCursor: null,
    }));
    const target = render({
      initialArtistRef: ref.artist,
      linkedArtistRefs: [youtube, spotify],
      initialSection: "overview",
      getArtistProfile: async () => ({ ...profile(ref), topTracks: [lastfm] }),
      getArtistTopTracks,
    });
    await settle();

    const source = dataSourceSelect(target)!;
    expect(topProviderOf(target)).toBe("youtube-music");
    expect([...source.options].map(option => option.textContent)).toEqual(expect.arrayContaining(["Automatic (YouTube Music)", "Spotify", "YouTube Music"]));
    expect(target.querySelector('[aria-label="Artist top tracks"]')?.textContent).toContain("YouTube Music track");
    expect(target.querySelector('[aria-label="Artist top tracks"]')?.textContent).not.toContain("Last.fm track");
    expect(getArtistTopTracks.mock.calls).toEqual([[youtube, null]]);

    source.value = "spotify";
    source.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(getArtistTopTracks.mock.calls).toEqual([[youtube, null], [spotify, null]]);
    expect(target.querySelector('[aria-label="Artist top tracks"]')?.textContent).toContain("Spotify track");
  });

  it("keeps the first YouTube Music page playable during automatic continuation and retries a failure", async () => {
    const ref = {
      ...artist("top-paging", "Top Paging Artist"),
      artist: { provider: "youtube-music" as const, id: "UCaaaaaaaaaaaaaaaaaaaaaa" },
    };
    const first: Track = { id: "first", provider: "youtube-music", providerId: "first", sourceUrl: "", artist: ref.name, title: "First track", favorite: false, provenance: {} };
    const second = { ...first, id: "second", providerId: "second", title: "Second track" };
    let failPage!: (error: Error) => void;
    const pending = new Promise<never>((_, reject) => { failPage = reject; });
    let attempted = false;
    const getArtistTopTracks = vi.fn(async (_source: ArtistRef, cursor: string | null) => {
      if (!cursor) return { items: [first], nextCursor: "page-two" };
      if (!attempted) {
        attempted = true;
        return pending;
      }
      return { items: [first, second], nextCursor: "page-three" };
    });
    const onPlayTrack = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview",
      getArtistProfile: async () => profile(ref), getArtistTopTracks, onPlayTrack });
    const titles = () => [...target.querySelectorAll<HTMLButtonElement>('.top-tracks .track-title')];
    const continuation = () => [...target.querySelectorAll<HTMLButtonElement>('.top-tracks button')]
      .find(button => /^(Retry|Load more top tracks)$/.test(button.textContent ?? ""));
    await settle();

    expect(getArtistTopTracks.mock.calls).toEqual([[ref.artist, null], [ref.artist, "page-two"]]);
    expect(titles().map(button => button.textContent?.trim())).toEqual(["First track"]);
    expect(continuation()).toBeUndefined();
    titles()[0].click();
    expect(onPlayTrack).toHaveBeenCalled();

    failPage(new Error("Continuation failed"));
    await settle();
    expect(target.querySelector(".top-tracks")?.textContent).toContain("Unavailable right now");
    expect(continuation()?.textContent).toBe("Retry");
    continuation()!.click();
    await settle();

    expect(titles().map(button => button.textContent?.trim())).toEqual(["First track", "Second track"]);
    expect(continuation()).toBeUndefined();
    expect(getArtistTopTracks.mock.calls).toEqual([[ref.artist, null], [ref.artist, "page-two"], [ref.artist, "page-two"]]);
  });

  it("falls back to Spotify only after the default YouTube Music shelf is empty", async () => {
    const ref = artist("top-fallback", "Top Fallback Artist");
    const youtube = { provider: "youtube-music" as const, id: "UCaaaaaaaaaaaaaaaaaaaaaa" };
    const spotify = { provider: "spotify" as const, id: "0123456789012345678901" };
    const fallback: Track = { id: "fallback", provider: "spotify", providerId: "fallback", sourceUrl: "", artist: ref.name, title: "Fallback track", favorite: false, provenance: {} };
    const getArtistTopTracks = vi.fn(async (source: ArtistRef) => ({
      items: source.provider === "youtube-music" ? [] : [fallback], nextCursor: null,
    }));
    const target = render({ initialArtistRef: ref.artist, linkedArtistRefs: [youtube, spotify],
      initialSection: "overview", getArtistProfile: async () => profile(ref), getArtistTopTracks });
    await settle();

    expect(getArtistTopTracks.mock.calls).toEqual([[youtube, null], [spotify, null]]);
    expect(topProviderOf(target)).toBe("spotify");
    expect(target.querySelector('.top-tracks .track-title')?.textContent?.trim()).toBe("Fallback track");
    expect([...target.querySelectorAll(".top-tracks button")].some(button => button.textContent === "Retry YouTube Music")).toBe(false);
  });

  it("offers a YouTube Music retry after falling back from a failed shelf", async () => {
    const ref = artist("top-retry", "Top Retry Artist");
    const youtube = { provider: "youtube-music" as const, id: "UCaaaaaaaaaaaaaaaaaaaaaa" };
    const spotify = { provider: "spotify" as const, id: "0123456789012345678901" };
    const getArtistTopTracks = vi.fn(async (source: ArtistRef) => ({
      items: [{ id: source.provider, provider: source.provider === "spotify" ? "spotify" as const : "youtube" as const,
        providerId: source.id, sourceUrl: "", artist: ref.name, title: source.provider, favorite: false, provenance: {} }],
      nextCursor: null,
    }));
    getArtistTopTracks.mockRejectedValueOnce(new Error("Temporary failure"));
    const target = render({ initialArtistRef: ref.artist, linkedArtistRefs: [youtube, spotify],
      initialSection: "overview", getArtistProfile: async () => profile(ref), getArtistTopTracks });
    await settle();

    const retry = [...target.querySelectorAll<HTMLButtonElement>(".top-tracks button")]
      .find(button => button.textContent === "Retry YouTube Music");
    expect(retry).toBeDefined();
    retry!.click();
    await settle();

    expect(getArtistTopTracks.mock.calls).toEqual([[youtube, null], [spotify, null], [youtube, null]]);
    expect(topProviderOf(target)).toBe("youtube-music");
    expect(target.querySelector(".top-tracks .track-title")?.textContent?.trim()).toBe("youtube-music");
  });

  it("keeps a manually unlinked MusicBrainz identity out of the reverse YouTube Music page", async () => {
    const youtube = { provider: "youtube-music", id: "UCaaaaaaaaaaaaaaaaaaaaaa" } satisfies ArtistRef;
    const musicbrainz = { provider: "musicbrainz", id: "00000000-0000-4000-8000-000000000099" } satisfies ArtistRef;
    const row = { ...artist(youtube.id, "Fixture Artist"), artist: youtube, sourceUrl: `https://music.youtube.com/channel/${youtube.id}` };
    const loadArtistOverrides = vi.fn(async () => ({ links: [], unlinks: [musicbrainz] }));
    const target = render({
      initialArtistRef: youtube, linkedArtistRefs: [musicbrainz],
      getArtistProfile: async () => profile(row),
      loadArtistOverrides,
    });
    await settle();
    expect(loadArtistOverrides).toHaveBeenCalledWith(youtube);
    expect(target.textContent).toContain("MusicBrainz · Not this artist");
    expect(target.textContent).not.toContain("MusicBrainz: Linked via MusicBrainz");
  });

  it("opens an exact linked MusicBrainz work lazily with local availability unknown", async () => {
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const composerMbid = "24f1766e-9635-4d58-a4d4-9413f9f98a4c";
    const workMbid = "55b871c7-5174-422b-9987-01b96e292fbd";
    const primary = { ...artist(spotify.id, "Fixture composer"), artist: spotify };
    const work = {
      mbid: workMbid, title: "Cello Suite no. 1", composers: [], parents: [], parts: [],
      catalogueNumbers: [], hasParts: false, relationsTruncated: false,
    };
    const api = vi.mocked(call);
    api.mockClear();
    api.mockImplementation(async (name) => {
      if (name === "list_composer_works") return { items: [work], hasMore: false, nextOffset: null };
      if (name === "get_catalog_work") return { work };
      return undefined;
    });
    try {
      const target = render({
        initialArtistRef: spotify,
        linkedArtistRefs: [{ provider: "musicbrainz", id: composerMbid }],
        getArtistProfile: async () => profile(primary),
      });
      await settle();
      expect(api.mock.calls.some(([name]) => name === "list_composer_works")).toBe(false);
      const button = (label: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent?.trim() === label);
      button("Browse MusicBrainz works")!.click();
      await settle();
      expect(api).toHaveBeenCalledWith("list_composer_works", { artistMbid: composerMbid, offset: 0, limit: 25 });
      button(work.title)!.click();
      await settle();
      expect(api).toHaveBeenCalledWith("get_catalog_work", { workMbid });
      expect(target.textContent).toContain("Local availability has not been confirmed for this work");
      expect(api.mock.calls.some(([name]) => name === "list_work_recordings")).toBe(false);
    } finally {
      api.mockImplementation(async () => undefined as never);
    }
  });

  it("uses the exact linked catalogs on a shared Spotify-origin artist page", async () => {
    const spotify = { provider: "spotify", id: "0123456789012345678901" } as const;
    const linked: ArtistRef[] = [
      { provider: "musicbrainz", id: "00000000-0000-4000-8000-000000000099" },
      { provider: "youtube-music", id: "UCaaaaaaaaaaaaaaaaaaaaaa" },
      { provider: "discogs", id: "13579" },
      { provider: "bandcamp", id: "https://orchard-fixture.bandcamp.com" },
    ];
    const primary = { ...artist(spotify.id, "Orchard Fixture"), artist: spotify };
    const releaseFor = (ref: ArtistRef): ArtistReleaseRef => ({
      release: { provider: ref.provider, id: `${ref.provider}-edition` },
      sourceUrl: `https://example.invalid/${ref.provider}/edition`,
      title: `Title from ${ref.provider}`, primaryType: "Album", tracks: [],
      credits: [{ name: primary.name, role: "artist", sourceUrl: "" }],
    });
    const getArtistReleases = vi.fn(async (ref: ArtistRef) => ({
      ...emptyReleasePage(ref.id, [releaseFor(ref)]), artist: ref,
    }));
    const getArtistTopTracks = vi.fn(async (ref: ArtistRef) => ({
      items: [{ id: `top-${ref.provider}`, provider: ref.provider, providerId: ref.id,
        sourceUrl: "", artist: primary.name, title: `Shelf from ${ref.provider}`,
        favorite: false, provenance: {} }], nextCursor: null,
    }));
    const target = render({
      initialArtistRef: spotify, linkedArtistRefs: linked, initialSection: "overview",
      getArtistProfile: async () => profile(primary, { ...emptyReleasePage(spotify.id, [releaseFor(spotify)]), artist: spotify }),
      getArtistReleases, getArtistTopTracks,
    });
    await settle();
    const shelf = dataSourceSelect(target)!;
    expect(topProviderOf(target)).toBe("spotify");
    expect([...shelf.options].map(option => option.value)).toEqual(expect.arrayContaining(["auto", "spotify", "youtube-music"]));
    shelf.value = "youtube-music";
    shelf.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(getArtistTopTracks.mock.calls).toEqual([[spotify, null], [linked[1], null]]);
    shelf.value = "auto"; shelf.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    const openTab = (label: string) => [...target.querySelectorAll<HTMLButtonElement>(".tabs button")]
      .find(button => button.textContent?.trim() === label)!.click();
    openTab("Discography");
    await settle();
    for (const ref of linked) {
      expect(getArtistReleases).toHaveBeenCalledWith(ref, null);
      expect(target.querySelector(".release-list")?.textContent).toContain(`Title from ${ref.provider}`);
    }
    openTab("Overview");
    await settle();
    // Top tracks keep the automatic provider after the choice was reset to Automatic.
    expect(topProviderOf(target)).toBe("spotify");
  });

  it("keeps Spotify top tracks first when supplemental YouTube Music and MusicBrainz refs arrive", async () => {
    const spotify = { provider: "spotify" as const, id: "0123456789012345678901" };
    const youtube = { provider: "youtube-music" as const, id: "UCaaaaaaaaaaaaaaaaaaaaaa" };
    const musicbrainz = { provider: "musicbrainz" as const, id: "00000000-0000-4000-8000-000000000099" };
    const ref = { ...artist(spotify.id, "Origin Spotify Artist"), artist: spotify, sourceUrl: "https://open.spotify.com/artist/0123456789012345678901" };
    const spotifyTrack: Track = { id: "sp-top", provider: "spotify", providerId: "sp-top", sourceUrl: "", artist: ref.name, title: "Spotify Origin Track", favorite: false, provenance: {} };
    const youtubeTrack: Track = { id: "yt-top", provider: "youtube", providerId: "yt-top", sourceUrl: "", artist: ref.name, title: "YouTube Supplemental Track", favorite: false, provenance: {} };
    const getArtistTopTracks = vi.fn(async (source: ArtistRef) => ({
      items: source.provider === "spotify" ? [spotifyTrack] : [youtubeTrack],
      nextCursor: null,
    }));
    const target = render({
      initialArtistRef: spotify,
      linkedArtistRefs: [youtube, musicbrainz],
      initialSection: "overview",
      getArtistProfile: async () => profile({ ...ref, artist: spotify }),
      getArtistTopTracks,
    });
    await settle();

    const select = dataSourceSelect(target);
    expect(topProviderOf(target)).toBe("spotify");
    expect([...(select?.options ?? [])].map(option => option.value)).toEqual(expect.arrayContaining(["auto", "spotify", "youtube-music"]));
    expect(target.querySelector(".top-tracks .track-title")?.textContent?.trim()).toBe("Spotify Origin Track");
    expect(getArtistTopTracks.mock.calls).toEqual([[spotify, null]]);
  });

  it("loads artist local recordings in explicit 200-row backend pages with global sort/filter arguments", async () => {
    const ref = artist("local-page", "Exact Local Artist");
    const result = profile(ref);
    result.aliases = ["Exact Local Alias"];
    const first = { id: "local-1", provider: "local", providerId: "local-1", sourceUrl: "", artist: "Exact Local Artist", title: "First", durationSeconds: 90, favorite: false, localAvailability: "available", provenance: {} };
    const second = { id: "local-2", provider: "local", providerId: "local-2", sourceUrl: "", artist: "Exact Local Alias", title: "Second", durationSeconds: 120, favorite: false, localAvailability: "available", provenance: {} };
    const loadPage = vi.fn(async (request: { offset: number; query: string }) => ({
      items: request.offset === 0 ? [first] : [second], total: 2, limit: 200, offset: request.offset,
      sortAvailability: { sourceOrder: true, title: true, artist: true, duration: true },
    }));
    const target = render({ initialArtistRef: ref.artist, initialSection: "local", getArtistProfile: async () => result, onLoadLocalAssetsPage: loadPage });
    await settle();
    expect(loadPage).toHaveBeenCalledTimes(1);
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ names: ["Exact Local Artist", "Exact Local Alias"], limit: 200, offset: 0, query: "", sortField: "sourceOrder", direction: "asc", availability: "all" }));
    expect(target.querySelectorAll('[aria-label="Local artist recordings"] .track-title')).toHaveLength(1);
    // The tab is "In library" with a plain track count and a source filter, not the technical matching text.
    // The menu-only In library section shows as a temporary fourth tab while it is open.
    expect([...target.querySelectorAll(".section-switcher button")].map(b => b.textContent)).toEqual(["Overview", "Discography", "Tracks", "In library"]);
    expect(target.textContent).toContain("2 tracks");
    expect(target.textContent).not.toContain("exact artist-credit");
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ provider: "all" }));
    expect(target.querySelector('[aria-label="Local artist recordings"]')).not.toBeNull();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Load more tracks")!.click();
    await settle();
    expect(loadPage).toHaveBeenCalledTimes(2);
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ offset: 1 }));
    expect(target.querySelectorAll('[aria-label="Local artist recordings"] .track-title')).toHaveLength(2);
    const minimum = durationInput(target, "Minimum")!;
    minimum.value = "100"; minimum.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ offset: 0, minDurationSeconds: 100 }));
  });

  it("says plainly when none of the artist's tracks are in the library", async () => {
    const ref = artist("local-empty", "Chavela Vargas");
    const loadPage = vi.fn(async () => ({ items: [], total: 0, limit: 200, offset: 0, sortAvailability: { sourceOrder: true } }));
    const target = render({ initialArtistRef: ref.artist, initialSection: "local", getArtistProfile: async () => profile(ref), onLoadLocalAssetsPage: loadPage });
    await settle();
    expect(target.textContent).toContain("None of this artist's tracks are in your library yet.");
    expect(target.textContent).toContain("0 tracks");
  });

  it("shows one error state, with Retry, when the In library tracks fail to load", async () => {
    const ref = artist("local-failed", "Chavela Vargas");
    const loadPage = vi.fn()
      .mockRejectedValueOnce(new Error("boom"))
      .mockResolvedValue({ items: [], total: 0, limit: 200, offset: 0, sortAvailability: { sourceOrder: true } });
    const target = render({ initialArtistRef: ref.artist, initialSection: "local", getArtistProfile: async () => profile(ref), onLoadLocalAssetsPage: loadPage });
    await settle();
    expect(target.textContent).toContain("This artist's library tracks are unavailable.");
    // No contradictory "0 tracks" or "none in your library" next to the error.
    expect(target.textContent).not.toContain("None of this artist's tracks are in your library yet.");
    expect([...target.querySelectorAll("p")].map(node => node.textContent).join(" ")).not.toContain("0 tracks");
    [...target.querySelectorAll<HTMLButtonElement>(".notice button")].find(button => button.textContent === "Retry")!.click();
    await settle();
    expect(loadPage).toHaveBeenCalledTimes(2);
    expect(target.textContent).not.toContain("This artist's library tracks are unavailable.");
    expect(target.textContent).toContain("None of this artist's tracks are in your library yet.");
  });

  it("restarts a pending Local page with profile aliases and ignores its earlier response", async () => {
    const ref = artist("local-profile-race", "Exact Local Artist");
    let finishProfile!: (value: ArtistProfile) => void;
    const pending: Array<{
      request: { names: string[]; offset: number };
      resolve: (page: { items: typeof fresh[]; total: number; limit: number; offset: number }) => void;
    }> = [];
    const old = { id: "old-alias-local", provider: "local", providerId: "old-alias-local", sourceUrl: "", artist: "Exact Local Artist", title: "Old", favorite: false, localAvailability: "available", provenance: {} };
    const fresh = { id: "fresh-alias-local", provider: "local", providerId: "fresh-alias-local", sourceUrl: "", artist: "Exact Local Alias", title: "Fresh", favorite: false, localAvailability: "available", provenance: {} };
    const loadPage = vi.fn((request: { names: string[]; offset: number }) => new Promise<{ items: typeof fresh[]; total: number; limit: number; offset: number }>(resolve => pending.push({ request, resolve })));
    const target = render({
      initialArtistRef: ref.artist,
      artistName: "Exact Local Artist",
      initialSection: "overview",
      getArtistProfile: () => new Promise<ArtistProfile>(resolve => { finishProfile = resolve; }),
      onLoadLocalAssetsPage: loadPage,
    });
    await settle();

    target.querySelector<HTMLButtonElement>('[data-testid="artist-tab-local"]')!.click();
    await settle();
    expect(loadPage).toHaveBeenCalledTimes(1);
    expect(pending[0].request).toEqual(expect.objectContaining({ names: ["Exact Local Artist"], offset: 0 }));

    const result = profile(ref);
    result.aliases = ["Exact Local Alias"];
    finishProfile(result);
    await settle();
    expect(loadPage).toHaveBeenCalledTimes(2);
    expect(pending[1].request).toEqual(expect.objectContaining({ names: ["Exact Local Artist", "Exact Local Alias"], offset: 0 }));

    pending[1].resolve({ items: [fresh], total: 1, limit: 200, offset: 0 });
    await settle();
    pending[0].resolve({ items: [old], total: 1, limit: 200, offset: 0 });
    await settle();
    expect(target.querySelector('[aria-label="Local artist recordings"]')?.textContent).toContain("Fresh");
    expect(target.querySelector('[aria-label="Local artist recordings"]')?.textContent).not.toContain("Old");
  });

  it("ignores a stale artist-local page after its filter query changes", async () => {
    const ref = artist("local-stale", "Stale Local Artist");
    const pending: Array<{ request: { query: string }; resolve: (page: { items: typeof fresh[]; total: number; limit: number; offset: number }) => void }> = [];
    const old = { id: "old-local", provider: "local", providerId: "old-local", sourceUrl: "", artist: "Stale Local Artist", title: "Old", favorite: false, localAvailability: "available", provenance: {} };
    const fresh = { id: "fresh-local", provider: "local", providerId: "fresh-local", sourceUrl: "", artist: "Stale Local Artist", title: "Fresh", favorite: false, localAvailability: "available", provenance: {} };
    const loadPage = vi.fn((request: { query: string }) => new Promise<{ items: typeof fresh[]; total: number; limit: number; offset: number }>(resolve => pending.push({ request, resolve })));
    const target = render({ initialArtistRef: ref.artist, initialSection: "local", getArtistProfile: async () => profile(ref), onLoadLocalAssetsPage: loadPage });
    await settle();
    const query = target.querySelector<HTMLInputElement>('[aria-label="Filter local artist recordings"]')!;
    query.value = "fresh"; query.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(loadPage).toHaveBeenCalledTimes(2);
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ query: "fresh", offset: 0 }));
    pending[1].resolve({ items: [fresh], total: 1, limit: 200, offset: 0 });
    await settle();
    pending[0].resolve({ items: [old], total: 1, limit: 200, offset: 0 });
    await settle();
    expect(target.querySelector('[aria-label="Local artist recordings"]')?.textContent).toContain("Fresh");
    expect(target.querySelector('[aria-label="Local artist recordings"]')?.textContent).not.toContain("Old");
  });

  it("clears stale artist pages when a new search starts", async () => {
    let finishOld!: (value: { query: string; page: number; pageSize: number; hasMore: boolean; results: ArtistSearchResult[]; warnings: string[] }) => void;
    const old = artist("old", "Old Artist");
    const fresh = artist("fresh", "Fresh Artist");
    const searchArtists = vi.fn((query: string, page: number) => query === "old"
      ? new Promise<{ query: string; page: number; pageSize: number; hasMore: boolean; results: ArtistSearchResult[]; warnings: string[] }>(resolve => { finishOld = resolve; })
      : Promise.resolve({ query, page, pageSize: 25, hasMore: false, results: [fresh], warnings: [] }));
    const target = render({ artistName: "old", searchArtists });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search artist name']")!;
    input.value = "fresh"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.textContent).toContain("Fresh Artist");
    expect(target.textContent).not.toContain("Old Artist");
    finishOld({ query: "old", page: 1, pageSize: 25, hasMore: true, results: [old], warnings: [] });
    await settle();
    expect(target.textContent).not.toContain("Old Artist");
    expect(target.querySelector<HTMLButtonElement>("button")?.textContent).not.toContain("Load more artists");
  });
  it("deduplicates repeated release identities across pages while keeping master and release URLs distinct", async () => {
    const masterUrl = "https://www.discogs.com/master/123";
    const first: ArtistReleaseRef = {
      ...release("123", "Release", "https://www.discogs.com/release/123", "Album"),
      release: { provider: "discogs", id: "123" }, identityLinks: [masterUrl],
    };
    const master = { ...first, identityLinks: [], sourceUrl: masterUrl };
    const target = render({ initialArtistRef: { provider: "musicbrainz", id: "artist-1" }, initialSection: "releases",
      getArtistProfile: async () => profile(artist("artist-1"), emptyReleasePage("artist-1", [first], "next")),
      getArtistReleases: async () => emptyReleasePage("artist-1", [first, master]),
    });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent?.includes("Load more releases"))?.click();
    await settle();
    expect(target.querySelectorAll(".release-list article").length).toBe(1);
    await openAlbumMenu(target);
    expect(target.querySelector<HTMLSelectElement>('[aria-label="Edition of Release"]')?.options.length).toBe(2);
  });

  it("shows album rows under the default Albums filter and opens source with no active track", async () => {
    const album = release("album-1", "Dragon New Warm Mountain", "https://musicbrainz.org/release-group/album-1", "Album");
    const ep = release("ep-1", "Little Things", "https://musicbrainz.org/release-group/ep-1", "EP");
    const onScroll = vi.fn();
    const target = render({ initialArtistRef: { provider: "musicbrainz", id: "artist-2" }, initialSection: "releases", scrollRestore: { top: 46 }, onScroll,
      getArtistProfile: async () => profile(artist("artist-2"), emptyReleasePage("artist-2", [album, ep])),
    });
    await settle();
    const page = target.querySelector<HTMLElement>(".artist-page")!;
    expect(page.scrollTop).toBe(46);
    page.dispatchEvent(new Event("scroll"));
    expect(onScroll).toHaveBeenCalledWith(46);
    expect(target.textContent).toContain("Dragon New Warm Mountain");
    expect(target.textContent).not.toContain("Little Things");
    const card = target.querySelector(".release-card")!;
    expect(card.querySelector("dialog.album-menu")).toBeNull();
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    await settle();
    expect(card.querySelector("dialog.album-menu")?.textContent).toContain("Open album source");
    expect(target.querySelector<HTMLButtonElement>(".release-actions button")?.disabled).toBe(true);
  });

  it("clears discography filters without changing provider-only scope", async () => {
    const ref = artist("artist-scope");
    const album = release("album-scope", "A Saved Album", "https://musicbrainz.org/release-group/album-scope", "Album");
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", artistProviderOnly: true,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
    });
    await settle();
    const toggle = target.querySelector(".release-list")!;
    expect(toggle.getAttribute("data-shared")).toBe("false");
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Search discography"]')!;
    filter.value = "No matches";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Clear filters")!.click();
    await settle();
    expect(toggle.getAttribute("data-shared")).toBe("false");
    expect(target.querySelector(".release-list")?.textContent).toContain("A Saved Album");
  });

  it("makes Clear filters the same as the panel's Reset, and offers all releases when there are no albums", async () => {
    const ref = artist("artist-singles");
    const single = release("single-only", "A Lone Single", "https://musicbrainz.org/release-group/single-only", "Single");
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases",
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [single])),
    });
    await settle();
    const button = (name: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(item => item.textContent === name);
    expect(button("Clear filters")).toBeUndefined();
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Search discography"]')!;
    filter.value = "No matches";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    button("Clear filters")!.click();
    await settle();
    expect(filter.value).toBe("");
    button("Show all releases")!.click();
    await settle();
    expect(target.querySelector(".release-list")?.textContent).toContain("A Lone Single");
  });

  it("ignores a stale profile response and preserves the requested section", async () => {
    let finishOld!: (value: ArtistProfile) => void;
    const old = artist("old", "Old Artist");
    const current = artist("current", "Current Artist");
    const target = render({ artistName: "artist", searchArtists: async () => ({ query: "artist", page: 1, pageSize: 25, hasMore: false, results: [old, current], warnings: [] }),
      initialSection: "releases",
      getArtistProfile: (ref: { id: string }) => ref.id === "old" ? new Promise<ArtistProfile>((resolve) => { finishOld = resolve; }) : Promise.resolve(profile(current)),
    });
    await settle();
    const resultButtons = target.querySelectorAll<HTMLButtonElement>(".artist-result");
    resultButtons[0].click(); resultButtons[1].click();
    await settle();
    finishOld(profile(old)); await settle();
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("Current Artist");
    expect(target.querySelector(".tabs button.active")?.textContent).toBe("Discography");
  });

  it("dismisses the artist provider menu on Escape and returns focus to its trigger", async () => {
    const ref = artist("provider-menu", "Menu Artist");
    const target = render({ initialArtistRef: ref.artist, getArtistProfile: async () => profile(ref) });
    await settle();
    const menu = target.querySelector<HTMLDetailsElement>(".artist-page > .artist-heading .artist-provider-menu")!;
    const trigger = menu.querySelector("summary")!;
    const link = menu.querySelector("button")!;
    menu.open = true;
    link.focus();
    expect(document.activeElement).toBe(link);
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    link.dispatchEvent(escape);
    expect(menu.open).toBe(false);
    expect(escape.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(trigger);

    const escapeWhileClosed = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    trigger.dispatchEvent(escapeWhileClosed);
    expect(escapeWhileClosed.defaultPrevented).toBe(false);

    menu.open = true;
    target.querySelector('[aria-label="Artist sections"] button')!.dispatchEvent(
      new MouseEvent("pointerdown", { bubbles: true }),
    );
    expect(menu.open).toBe(false);
  });

  it("shows album loading and errors without expanding tracks, and closes the action menu", async () => {
    const ref = artist("pending", "Pending Artist");
    const album = release("pending-album", "Pending Record", "https://musicbrainz.org/release/pending", "Album");
    let reject!: (error: Error) => void;
    const getReleaseTracks = vi.fn(() => new Promise<Track[]>((_, fail) => { reject = fail; }));
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onPlayTrack: vi.fn(), onQueueTracks: vi.fn(),
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])), getReleaseTracks });
    await settle();
    const menu = await openAlbumMenu(target);
    menu.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector("dialog.album-menu")).toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="Play album Pending Record"]')!.click();
    await settle();
    expect(target.querySelector('[role="status"].album-load-status')?.textContent).toContain("Loading tracks for Pending Record");
    expect(target.querySelector(".expanded-tracks")).toBeNull();
    reject(new Error("Source unavailable"));
    await settle();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Could not load tracks for Pending Record.");
    expect(target.querySelector(".album-load-status")).toBeNull();
  });

  it("keeps album actions open through pointer down and closes after activation or Escape", async () => {
    const ref = artist("menu", "Menu Artist");
    const album = release("menu-album", "Menu Record", "https://musicbrainz.org/release/menu", "Album");
    const songs: Track[] = [{ id: "menu-song", provider: "musicbrainz", providerId: "menu-song", sourceUrl: "", artist: "Menu Artist", title: "Song", favorite: false, provenance: {} }];
    const onQueueTracks = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onQueueTracks,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])), getReleaseTracks: async () => songs });
    await settle();
    const menu = await openAlbumMenu(target);
    const queue = menu.querySelector<HTMLButtonElement>('[aria-label="Play album Menu Record next"]')!;
    queue.click();
    await settle();
    expect(onQueueTracks).toHaveBeenCalledWith(songs, "next");
    expect(target.querySelector("dialog.album-menu")).toBeNull();
    const reopened = await openAlbumMenu(target);
    reopened.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector("dialog.album-menu")).toBeNull();
  });

  it("plays the full selected edition in order and starts a clicked track at its album offset", async () => {
    const ref = artist("playable", "Playable Artist");
    const album = release("album", "First Record", "https://musicbrainz.org/release/album", "Album");
    const songs = ["One", "Two", "Three"].map((title, index) => ({ id: `song-${index}`, provider: "musicbrainz", providerId: `song-${index}`, sourceUrl: "", artist: "Playable Artist", title, favorite: false, provenance: {} }));
    const onPlayTrack = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onPlayTrack,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => songs,
    });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".release-actions button")];
    buttons.find((button) => button.textContent === "Play album")!.click(); await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(songs[0], songs, 0);
    buttons.find((button) => button.textContent === "Preview tracks")!.click(); await settle();
    target.querySelectorAll<HTMLButtonElement>(".expanded-tracks .track-title")[2].click(); await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(songs[2], songs, 2);
  });

  it("filters and sorts expanded release tracks while preserving album playback order and duplicate occurrences", async () => {
    const ref = artist("sortable", "Sortable Artist");
    const album = release("album", "Sortable Record", "https://musicbrainz.org/release/sortable", "Album");
    const alpha = { id: "one", provider: "musicbrainz", providerId: "one", sourceUrl: "", artist: "Sortable Artist", title: "Alpha", durationSeconds: 120, favorite: false, provenance: {} };
    const beta = { id: "two", provider: "musicbrainz", providerId: "two", sourceUrl: "", artist: "Sortable Artist", title: "Beta", durationSeconds: 60, favorite: false, provenance: {} };
    const shortAlpha = { id: "short", provider: "musicbrainz", providerId: "short", sourceUrl: "", artist: "Sortable Artist", title: "Alpha", durationSeconds: 30, favorite: false, provenance: {} };
    const songs = [alpha, beta, alpha, shortAlpha];
    const onPlayTrack = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onPlayTrack,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => songs,
    });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".release-actions button")].find(button => button.textContent === "Preview tracks")!.click();
    await settle();
    const nestedFilter = target.querySelector('[aria-label="Filter loaded release tracks"]')!;
    expect(nestedFilter.closest(".release-track-controls")?.classList.contains("sticky-toolbar")).toBe(false);
    expect(target.querySelectorAll(".artist-page .sticky-toolbar")).toHaveLength(1);
    const releaseControls = target.querySelector<HTMLElement>(".release-track-controls")!;
    await chooseSort(releaseControls, "title");
    const minimum = durationInput(releaseControls, "Minimum")!;
    minimum.value = "60"; minimum.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    const visibleTitles = [...target.querySelectorAll<HTMLButtonElement>(".expanded-tracks .track-title")];
    expect(visibleTitles.map(button => button.textContent?.trim())).toEqual(["Alpha", "Alpha", "Beta"]);
    visibleTitles[1].click();
    await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(alpha, songs, 2);
    expect(songs.map(track => track.id)).toEqual(["one", "two", "one", "short"]);
  });

  it("keeps original source occurrence indices when descending sort reverses a repeated reference", async () => {
    const ref = artist("descending-occurrences", "Descending Occurrences");
    const album = release("album", "Repeated Record", "https://musicbrainz.org/release/repeated", "Album");
    const repeated = { id: "repeat", provider: "musicbrainz", providerId: "repeat", sourceUrl: "", artist: ref.name, title: "Same", favorite: false, provenance: {} };
    const middle = { id: "middle", provider: "musicbrainz", providerId: "middle", sourceUrl: "", artist: ref.name, title: "Middle", favorite: false, provenance: {} };
    const songs = [repeated, middle, repeated];
    const onPlayTrack = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onPlayTrack,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => songs,
    });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".release-actions button")].find(button => button.textContent === "Preview tracks")!.click();
    await settle();
    // "Album order" has no direction buttons: choosing it again reverses it.
    sortRow(target.querySelector(".release-track-controls")!, "sourceOrder")!.click();
    await settle();
    expect([...target.querySelectorAll<HTMLElement>(".expanded-tracks .track-position")].map(node => node.textContent?.trim())).toEqual(["3", "2", "1"]);
    target.querySelector<HTMLButtonElement>('.expanded-tracks [aria-label="Play Same"]')!.click();
    await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(repeated, songs, 2);
  });

  it.each(["musicbrainz", "discogs"] as const)("queues a %s edition directly from its card", async (provider) => {
    const ref = artist(`queueable-${provider}`, "Queueable Artist");
    ref.artist.provider = provider;
    const album = release("album", "Queue Record", `https://${provider}.org/release/queue`, "Album");
    album.release.provider = provider;
    const songs = ["A", "B"].map((title, index) => ({ id: `queue-${index}`, provider, providerId: `queue-${index}`, sourceUrl: "", artist: "Queueable Artist", title, favorite: false, provenance: {} }));
    const onPlayTrack = vi.fn(); const onQueueTracks = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onPlayTrack, onQueueTracks,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])), getReleaseTracks: async () => songs,
    });
    await settle();
    expect(target.querySelector("dialog.album-menu")).toBeNull();
    (await openAlbumMenu(target)).querySelector<HTMLButtonElement>('[aria-label="Queue album Queue Record"]')!.click();
    await settle();
    expect(onQueueTracks).toHaveBeenCalledWith(songs, "append");
    expect(onPlayTrack).not.toHaveBeenCalled();
    expect(target.querySelector(".expanded-tracks")).toBeNull();
  });

  it.each([
    [{ provider: "musicbrainz", id: "123e4567-e89b-12d3-a456-426614174000" }, true],
    [{ provider: "discogs", id: "12345" }, false],
  ] as const)("starts Tracks before the profile only with an exact MusicBrainz identity %j", async (identity, overlaps) => {
    const ref = { ...artist(identity.id, "Track Artist"), artist: identity };
    let releaseProfile!: (value: ArtistProfile) => void;
    const profileRead = new Promise<ArtistProfile>(resolve => { releaseProfile = resolve; });
    const getArtistTracks = vi.fn(async () => ({
      artist: ref.artist, items: [], source: "Fixture recordings", warnings: [],
    }));
    const target = render({ initialArtistRef: ref.artist, initialSection: "tracks",
      getArtistProfile: () => profileRead, getArtistTracks });
    await settle();
    try {
      expect(getArtistTracks).toHaveBeenCalledTimes(overlaps ? 1 : 0);
    } finally {
      releaseProfile(profile(ref));
    }
    await settle();
    expect(getArtistTracks).toHaveBeenCalledExactlyOnceWith(ref.artist, undefined, undefined);
    expect(target.textContent).toContain("Fixture recordings · 0 tracks");
  });

  it("searches the catalog from an empty Tracks tab and keeps the title on later pages", async () => {
    const ref = artist("artist-catalog", "Track Artist");
    const recording = (id: string, title: string): Track => ({
      id, title, artist: ref.name, provider: "musicbrainz", providerId: id, sourceUrl: "", favorite: false, provenance: {},
    });
    const getArtistTracks = vi.fn(async (_artist, cursor?: string, query?: string) => ({
      artist: ref.artist,
      source: "MusicBrainz recordings",
      items: query ? [cursor ? recording("live", "Song Title (Live)") : recording("original", "Song Title")] : [],
      nextCursor: query && !cursor ? "100" : null,
      warnings: [],
    }));
    const target = render({ initialArtistRef: ref.artist, initialSection: "tracks",
      getArtistProfile: async () => profile(ref), getArtistTracks });
    await settle();
    expect(target.textContent).toContain("0 tracks");
    // One text field: the loaded-list filter also searches the catalog, with Enter or its button.
    expect(target.querySelector('[aria-label="Artist catalog search"]')).toBeNull();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Filter loaded tracks"]')!;
    input.value = "Song Title";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    expect(getArtistTracks).toHaveBeenLastCalledWith(ref.artist, undefined, "Song Title");
    expect(target.querySelector(".shared-track-list")?.textContent).toContain("Song Title");
    expect(target.textContent).toContain("MusicBrainz recordings · 1 track · more load as you scroll");
    [...target.querySelectorAll("button")].find(button => button.textContent === "Load more tracks")!.click();
    await settle();
    expect(target.textContent).toContain("MusicBrainz recordings · 2 tracks");
    expect(target.textContent).not.toContain("more load as you scroll");
    expect(getArtistTracks).toHaveBeenLastCalledWith(ref.artist, "100", "Song Title");
    expect(target.querySelectorAll(".shared-track-list .track-title")).toHaveLength(2);
    [...target.querySelectorAll("button")].find(button => button.textContent === "Clear catalog search")!.click();
    await settle();
    expect(getArtistTracks).toHaveBeenLastCalledWith(ref.artist, undefined, undefined);
    expect(target.textContent).toContain("0 tracks");
  });

  it("offers an explicit name search when a selected artist has no catalog link", async () => {
    const base = artist("909", "The Pogues");
    const ref: ArtistSearchResult = { ...base, artist: { provider: "discogs", id: "909" } };
    const onSearchCatalogByName = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "tracks",
      getArtistProfile: async () => profile(ref), onSearchCatalogByName,
      getArtistTracks: async () => ({ artist: ref.artist, items: [], source: "MusicBrainz recordings",
        catalogSearchAvailable: false, warnings: ["This Discogs artist has no verified MusicBrainz link."] }),
    });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Filter loaded tracks"]')!;
    input.value = "A Pair of Brown Eyes";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    [...target.querySelectorAll("button")].find(button => button.textContent === "Find songs by artist name")!.click();
    await settle();
    expect(onSearchCatalogByName).toHaveBeenCalledWith("The Pogues", "A Pair of Brown Eyes");
  });

  it("filters loaded tracks and plays in the displayed sorted context", async () => {
    const ref = artist("tracks", "Track Artist");
    const songs = [
      { id: "b", provider: "musicbrainz", providerId: "b", sourceUrl: "", artist: "Track Artist", title: "Zulu", album: "Blue Record", releaseDate: "2001", durationSeconds: 60, favorite: false, provenance: {} },
      { id: "a", provider: "musicbrainz", providerId: "a", sourceUrl: "", artist: "Track Artist", title: "Alpha", album: "Blue Record", releaseDate: "2002", durationSeconds: 180, favorite: false, provenance: {} },
      { id: "c", provider: "musicbrainz", providerId: "c", sourceUrl: "", artist: "Track Artist", title: "Gamma", album: "Other Record", durationSeconds: 300, favorite: false, provenance: {} },
    ];
    const onPlayTrack = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview", onPlayTrack,
      getArtistProfile: async () => profile(ref), getArtistTracks: async () => ({ artist: ref.artist, items: songs, source: "MusicBrainz", warnings: [] }),
    });
    await settle();
    target.querySelector<HTMLButtonElement>('.tabs button:nth-child(3)')!.click(); await settle();
    await chooseSort(target, "title"); await settle();
    const rows = target.querySelectorAll(".shared-track-list li");
    expect(rows[0].textContent).toContain("Alpha");
    expect(rows[0].closest(".track-list-viewport.playlist.external-scroll")?.parentElement).toBe(target.querySelector(".artist-page"));
    rows[0].querySelector<HTMLButtonElement>(".position-slot .row-play")!.click(); await settle();
    expect(onPlayTrack).toHaveBeenLastCalledWith(songs[1], [songs[1], songs[2], songs[0]], 0);
    const search = target.querySelector<HTMLInputElement>('[aria-label="Filter loaded tracks"]')!;
    const controls = search.closest(".artist-list-controls.sticky-toolbar");
    expect(target.querySelector('[aria-label="Artist catalog search"]')).toBeNull();
    expect(controls?.querySelector("form")).toBeNull();
    expect(controls?.parentElement).toBe(target.querySelector(".artist-page"));
    search.value = "Blue Record"; search.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(2);
    expect(target.querySelector(".shared-track-list")?.textContent).toContain("Zulu");
    expect(target.querySelector(".shared-track-list")?.textContent).toContain("Alpha");
    expect(target.querySelector(".shared-track-list")?.textContent).not.toContain("Gamma");
    const minimumDuration = durationInput(target, "Minimum")!;
    minimumDuration.value = "2:00"; minimumDuration.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    expect(target.querySelector(".shared-track-list")?.textContent).toContain("Alpha");
    expect(target.querySelector(".shared-track-list")?.textContent).not.toContain("Zulu");
    expect(target.querySelector(".shared-track-list")?.textContent).not.toContain("Gamma");
    search.value = ""; search.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    await chooseSort(target, "duration"); await settle();
    await setDirection(target, "desc"); await settle();
    expect(target.querySelector(".track-title")?.textContent).toContain("Gamma");
  });

  it("keeps artist source sort fields enabled across filters and unfinished pages", async () => {
    const ref = artist("source-sort-availability", "Source Sort Artist");
    const songs = [
      { id: "has-bpm", provider: "musicbrainz", providerId: "has-bpm", sourceUrl: "", artist: "Source Sort Artist", title: "Zulu BPM", bpm: 120, durationSeconds: 180, favorite: false, provenance: {} },
      { id: "no-bpm", provider: "musicbrainz", providerId: "no-bpm", sourceUrl: "", artist: "Source Sort Artist", title: "Alpha", durationSeconds: 180, favorite: false, provenance: {} },
    ];
    const target = render({ initialArtistRef: ref.artist, getArtistProfile: async () => profile(ref), getArtistTracks: async () => ({ artist: ref.artist, items: songs, source: "MusicBrainz", warnings: [] }) });
    await settle(); target.querySelector<HTMLButtonElement>('.tabs button:nth-child(3)')!.click(); await settle();
    const query = target.querySelector<HTMLInputElement>('[aria-label="Filter loaded tracks"]')!;
    query.value = "Alpha"; query.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    expect(sortRow(target, "bpm")).not.toBeNull();
    destroy?.(); destroy = undefined;

    const paged = render({ initialArtistRef: ref.artist, getArtistProfile: async () => profile(ref), getArtistTracks: async () => ({ artist: ref.artist, items: [songs[1]], source: "MusicBrainz", nextCursor: "next", warnings: [] }) });
    await settle(); paged.querySelector<HTMLButtonElement>('.tabs button:nth-child(3)')!.click(); await settle();
    expect(sortRow(paged, "bpm")).not.toBeNull();
  });

  it("ignores a pending album play after navigating to another artist", async () => {
    const old = artist("old-artist", "Old Artist"); const next = artist("new-artist", "New Artist");
    const album = release("old-album", "Old Record", "https://musicbrainz.org/release/old-album", "Album");
    let finishTracks!: (tracks: import("./lib/types").Track[]) => void;
    let loadSignal: AbortSignal | undefined;
    const songs = [{ id: "old-song", provider: "musicbrainz", providerId: "old-song", sourceUrl: "", artist: "Old Artist", title: "Late Result", favorite: false, provenance: {} }];
    const onPlayTrack = vi.fn();
    const target = render({ artistName: "Artist", initialSection: "releases", onPlayTrack,
      searchArtists: async () => ({ query: "Artist", page: 1, pageSize: 25, hasMore: false, results: [old, next], warnings: [] }),
      getArtistProfile: async (ref: { id: string }) => profile(ref.id === old.artist.id ? old : next, emptyReleasePage(ref.id, ref.id === old.artist.id ? [album] : [])),
      getReleaseTracks: (_release: ArtistReleaseRef, _artist: ArtistRef, signal: AbortSignal) =>
        new Promise((resolve) => { finishTracks = resolve; loadSignal = signal; }),
    });
    await settle(); target.querySelector<HTMLButtonElement>(".artist-result")!.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".release-actions button")].find((button) => button.textContent === "Play album")!.click();
    await settle();
    expect(loadSignal?.aborted).toBe(false);
    target.querySelector<HTMLButtonElement>(".back")!.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".artist-result")].find((button) => button.textContent?.includes("New Artist"))!.click(); await settle();
    finishTracks(songs); await settle();
    expect(loadSignal?.aborted).toBe(true);
    expect(target.querySelector(".artist-heading h2")?.textContent).toBe("New Artist");
    expect(onPlayTrack).not.toHaveBeenCalled();
  });

  it("keeps concurrent edition track loads independent and cached", async () => {
    const ref = artist("editions", "Edition Artist");
    const first = release("first", "Shared Album", "https://musicbrainz.org/release/first", "Album");
    first.year = 2002;
    first.releaseGroupId = "188892cf-19ce-46c6-9f3d-f3b31bf61c32";
    const second = { ...release("second", "Shared Album", "https://musicbrainz.org/release/second", "Album"), year: 2010, releaseGroupId: first.releaseGroupId };
    const results: Record<string, (tracks: import("./lib/types").Track[]) => void> = {};
    const trackFor = (id: string, title: string) => ({ id, provider: "musicbrainz", providerId: id, sourceUrl: "", artist: "Edition Artist", title, favorite: false, provenance: {} });
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases",
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [first, second])),
      getReleaseTracks: (edition: ArtistReleaseRef) => new Promise((resolve) => { results[edition.sourceUrl] = resolve; }),
    });
    await settle();
    const card = target.querySelector(".release-list article")!;
    await openAlbumMenu(target);
    const editionSelect = target.querySelector<HTMLSelectElement>('[aria-label="Edition of Shared Album"]')!;
    expect(editionSelect.closest("label")?.textContent).toContain("Choose edition");
    editionSelect.value = first.sourceUrl; editionSelect.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    card.querySelector<HTMLButtonElement>('.release-actions button[aria-expanded="false"]')!.click();
    await settle();
    editionSelect.value = second.sourceUrl; editionSelect.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(results[first.sourceUrl]).toBeDefined(); expect(results[second.sourceUrl]).toBeDefined();
    results[first.sourceUrl]([trackFor("first-song", "First Edition Song")]); await settle();
    results[second.sourceUrl]([trackFor("second-song", "Second Edition Song")]); await settle();
    editionSelect.value = first.sourceUrl; editionSelect.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(card.textContent).toContain("First Edition Song");
    editionSelect.value = second.sourceUrl; editionSelect.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(card.textContent).toContain("Second Edition Song");
  });

  it("sorts album groups by their earliest known edition year", async () => {
    const ref = artist("chronology", "Chronology Artist");
    const albumA = release("a", "Early Record", "https://musicbrainz.org/release/a", "Album"); albumA.year = 2012;
    const albumAReissue = release("a-reissue", "Early Record", "https://musicbrainz.org/release/a-reissue", "Album"); albumAReissue.year = 2024;
    albumA.releaseGroupId = albumAReissue.releaseGroupId = "9de49424-740a-4ae2-a237-0340f2536016";
    const albumB = release("b", "Later Record", "https://musicbrainz.org/release/b", "Album"); albumB.year = 2016;
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [albumB, albumAReissue, albumA])) });
    await settle();
    expect([...target.querySelectorAll(".release-info strong")].map((node) => node.textContent)).toEqual(["Later Record", "Early Record"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Discography filters"] .sm-dir button[aria-pressed="false"]')!.click(); await settle();
    expect([...target.querySelectorAll(".release-info strong")].map((node) => node.textContent)).toEqual(["Early Record", "Later Record"]);
    expect(target.querySelector(".catalog-count")?.textContent).toContain("2 albums · 3 editions loaded");
  });

  it("shares release-order pagination when the same artist re-enters the discography", async () => {
    const ref = artist("release-order-flight", "Order Artist");
    const index = release("rg-order", "Indexed Album", "https://musicbrainz.org/release-group/rg-order", "Album");
    let resolvePage!: (page: ArtistReleasePage) => void;
    const getArtistReleases = vi.fn((_artist: { id: string }, cursor?: string | null) => {
      if (!cursor) return Promise.resolve(emptyReleasePage(ref.artist.id, [index], "next-cursor"));
      return new Promise<ArtistReleasePage>(resolve => { resolvePage = resolve; });
    });
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getArtistReleases,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [index], "next-cursor")) });
    await settle();
    target.querySelector<HTMLButtonElement>('.tabs button:nth-child(2)')!.click();
    await settle();
    expect(getArtistReleases.mock.calls.filter(call => call[1] === "next-cursor")).toHaveLength(1);
    resolvePage(emptyReleasePage(ref.artist.id, [], null));
    await settle();
  });

  it("keeps release pages loaded during a pending profile lookup", async () => {
    const ref = artist("profile-index-race", "Race Artist");
    const first = release("rg-first", "First Indexed Album", "https://musicbrainz.org/release-group/rg-first", "Album");
    const second = release("rg-second", "Second Indexed Album", "https://musicbrainz.org/release-group/rg-second", "Album");
    let resolveProfile!: (value: ArtistProfile) => void;
    const getArtistProfile = vi.fn(() => new Promise<ArtistProfile>(resolve => { resolveProfile = resolve; }));
    const getArtistReleases = vi.fn(async (_artist: { id: string }, cursor?: string | null) => cursor
      ? emptyReleasePage(ref.artist.id, [second])
      : emptyReleasePage(ref.artist.id, [first], "index-cursor"));
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview", getArtistProfile, getArtistReleases });
    await settle();
    target.querySelector<HTMLButtonElement>('.tabs button:nth-child(2)')!.click();
    await settle();
    expect(target.querySelector(".release-list")?.textContent).toContain("First Indexed Album");
    expect(getArtistProfile).toHaveBeenCalledTimes(1);
    expect(getArtistReleases).toHaveBeenCalledWith(ref.artist, "index-cursor");
    expect(target.querySelector(".release-list")?.textContent).toContain("Second Indexed Album");
    resolveProfile(profile(ref, emptyReleasePage(ref.artist.id, [])));
    await settle();
    expect(target.querySelectorAll(".release-card")).toHaveLength(2);
  });

  it("clears an unavailable warning after retry and continues through the returned cursor", async () => {
    vi.useFakeTimers();
    const ref = artist("retry-discography", "Retry Artist");
    const first = release("retry-first", "Recovered Album", "https://musicbrainz.org/release-group/retry-first", "Album");
    const second = release("retry-second", "Next Album", "https://musicbrainz.org/release-group/retry-second", "Album");
    const getArtistReleases = vi.fn(async (_artist: { id: string }, cursor?: string | null) => {
      if (cursor === "retry-cursor") return { ...emptyReleasePage(ref.artist.id, [first], "second-cursor"), sourceCoverage: [{ provider: "musicbrainz", status: "available", detail: "Recovered" }], warnings: [] };
      if (cursor === "second-cursor") return emptyReleasePage(ref.artist.id, [second]);
      throw new Error(`Unexpected release cursor ${cursor}`);
    });
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getArtistReleases,
      getArtistProfile: async () => profile(ref, { ...emptyReleasePage(ref.artist.id, [], "retry-cursor"), sourceCoverage: [{ provider: "musicbrainz", status: "unavailable", detail: "Timed out" }], warnings: ["MusicBrainz unavailable"] }) });
    await settle();
    expect(target.querySelector(".source-coverage")?.textContent).toContain("unavailable");
    expect(getArtistReleases).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(2000);
    await settle();
    expect(getArtistReleases).toHaveBeenCalledWith(ref.artist, "retry-cursor");
    expect(getArtistReleases).toHaveBeenCalledWith(ref.artist, "second-cursor");
    expect(target.querySelector(".release-list")?.textContent).toContain("Recovered Album");
    expect(target.querySelector(".release-list")?.textContent).toContain("Next Album");
    expect(target.querySelector(".notice")?.textContent ?? "").not.toContain("MusicBrainz unavailable");
  });

  it.each([false, true])("retries failed discography sources from the catalog menu (phone: %s)", async phone => {
    const layout = vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
    try {
      const primary = artist("menu-retry", "Retry Artist");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const initial = release("retry-visible", "Already Visible", "https://musicbrainz.org/release/retry-visible", "Album");
      const recovered = { ...initial, title: "Recovered Release", release: { provider: "youtube-music" as const, id: "MPREb_recovered" },
        sourceUrl: "https://music.youtube.com/browse/MPREb_recovered" };
      const getArtistReleases = vi.fn()
        .mockRejectedValueOnce(new Error("Catalog unavailable"))
        .mockResolvedValue({ artist: linked, items: [recovered], nextCursor: null, sourceCoverage: [], warnings: [] });
      const target = render({
        initialArtistRef: primary.artist, initialSection: "releases", getArtistReleases,
        getArtistProfile: async () => ({ ...profile(primary, emptyReleasePage(primary.artist.id, [initial])),
          links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }] }),
      });
      await settle();
      expect(getArtistReleases).toHaveBeenCalledExactlyOnceWith(linked, null);
      expect(target.querySelector(".release-pagination")?.textContent).not.toContain("Retry");
      target.querySelector<HTMLButtonElement>('[aria-label="Discography filters"] [aria-label="Filter"]')!.click();
      await settle();
      target.querySelector<HTMLElement>('[aria-label="Catalog source status"]')!.click();
      await settle();
      const menu = target.querySelector(".catalog-provider-details")!;
      const retries = [...menu.querySelectorAll<HTMLButtonElement>("button")].filter(button => button.textContent === "Retry");
      expect(retries).toHaveLength(1);
      retries[0].click();
      await settle();
      expect(getArtistReleases.mock.calls).toEqual([[linked, null], [linked, null]]);
      expect(target.querySelector(".release-list")?.textContent).toContain("Already Visible");
      expect(target.querySelector(".release-list")?.textContent).toContain("Recovered Release");
      expect(menu.querySelector("button")).toBeNull();
    } finally { layout.mockRestore(); }
  });

  it("keeps inline tracks on a phone when the release has no catalog ID", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const ref = artist("inline-artist");
    const album = release("", "Inline Album", "https://example.test/inline", "Album");
    const onOpenAlbumPage = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onOpenAlbumPage,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])) });
    await settle();
    target.querySelector<HTMLElement>(".release-card .card-art")!.click();
    await settle();
    expect(onOpenAlbumPage).not.toHaveBeenCalled();
    expect(target.querySelector(".album-title")?.getAttribute("aria-expanded")).toBe("true");
  });

  it("keeps preview separate from album navigation when a provider page is outside the current grant", async () => {
    const ref = artist("guest-granted-album");
    const album = release("public-album", "Public Album", "https://musicbrainz.org/release/public-album", "Album");
    const onOpenAlbumPage = vi.fn();
    const canOpenAlbumPage = vi.fn(() => false);
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onOpenAlbumPage, canOpenAlbumPage,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])) });
    await settle();
    const title = target.querySelector<HTMLButtonElement>(".album-title")!;
    title.click();
    await settle();
    expect(canOpenAlbumPage).toHaveBeenCalledWith("musicbrainz");
    expect(onOpenAlbumPage).not.toHaveBeenCalled();
    expect(title.getAttribute("aria-expanded")).toBe("true");
  });

  it("hands the selected edition's pending preview to the album and restores filter, order and scroll", async () => {
    const ref = artist("snapshot-handoff", "Fixture Composer");
    const one = { ...release("one", "Winter Suite", "https://musicbrainz.org/release/one", "Album"), year: 1990 };
    const two = { ...release("two", "Summer Suite", "https://musicbrainz.org/release/two", "Album"), year: 1980 };
    const tracks: Track[] = [{
      id: "track-one", provider: "musicbrainz", providerId: "track-one", sourceUrl: "",
      artist: ref.name, title: "Movement one", favorite: false, provenance: {},
    }];
    let complete!: (rows: Track[]) => void;
    const getReleaseTracks = vi.fn(() => new Promise<Track[]>(resolve => { complete = resolve; }));
    let openedPreview: Promise<Track[]> | undefined;
    const onOpenAlbumPage = vi.fn((_album: ArtistReleaseRef, _artist: ArtistRef, preview?: Promise<Track[]>) => {
      openedPreview = preview;
      snapshotInstance.captureNavigationSnapshot("pending-album-preview");
    });
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onOpenAlbumPage, getReleaseTracks,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [one, two])) });
    await settle();
    const instance = snapshotInstance as unknown as { applyDiscographyOptions: (options: Record<string, unknown>) => Promise<Record<string, unknown>> };
    await instance.applyDiscographyOptions({ sort: "oldest" });
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Search discography"]')!;
    filter.value = "Suite"; filter.dispatchEvent(new Event("input", { bubbles: true }));
    const titles = () => [...target.querySelectorAll<HTMLButtonElement>(".album-title")];
    await settle();
    expect(titles().map(button => button.textContent)).toEqual([two.title, one.title]);
    const row = titles()[0]!.closest(".release-card")!;
    const previewButton = [...row.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Preview tracks")!;
    previewButton.click();
    await settle();
    expect(onOpenAlbumPage).not.toHaveBeenCalled();
    const frame = target.querySelector<HTMLElement>(".artist-page")!;
    frame.scrollTop = 216;
    titles()[0]!.click();
    await settle();
    expect(onOpenAlbumPage).toHaveBeenCalledWith(two, ref.artist, expect.any(Promise));
    expect(getReleaseTracks).toHaveBeenCalledExactlyOnceWith(two, ref.artist, expect.any(AbortSignal));
    await instance.applyDiscographyOptions({ sort: "newest" });
    filter.value = "Winter"; filter.dispatchEvent(new Event("input", { bubbles: true }));
    frame.scrollTop = 0;
    complete(tracks);
    await expect(openedPreview).resolves.toEqual(tracks);
    await settle();
    await snapshotInstance.restoreNavigationSnapshot("pending-album-preview");
    await settle();
    expect(filter.value).toBe("Suite");
    expect(titles().map(button => button.textContent)).toEqual([two.title, one.title]);
    expect(target.querySelector(".expanded-tracks")?.textContent).toContain("Movement one");
    expect(frame.scrollTop).toBe(216);
    expect(getReleaseTracks).toHaveBeenCalledTimes(1);
    providerNavigationSnapshots.clear();
  });

  it("opens phone overview albums directly and stays in Overview", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const ref = artist("overview-artist");
    const album = release("one", "First Album", "https://musicbrainz.org/release/one", "Album");
    const onOpenAlbumPage = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview", onOpenAlbumPage,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])) });
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Albums"] .overview-album')!.click();
    await settle();
    expect(onOpenAlbumPage).toHaveBeenCalledExactlyOnceWith(album, ref.artist);
    expect(target.querySelector(".release-list")).toBeNull();
  });

  it.each([false, true])("switches the discography between list and grid from the filter options (phone: %s)", async phone => {
    const layout = vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
    try {
      const ref = artist("layout-artist", "Layout Artist");
      const one = release("layout-one", "First Album", "https://musicbrainz.org/release/layout-one", "Album");
      const onOpenAlbumPage = vi.fn();
      const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onOpenAlbumPage,
        getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [one])) });
      await settle();
      expect(target.querySelector(".release-list.discography-grid")).toBeNull();
      target.querySelector<HTMLElement>(".release-card .card-art")!.click();
      await settle();
      const title = target.querySelector<HTMLButtonElement>(".album-title")!;
      expect(title.getAttribute("aria-expanded")).toBeNull();
      title.click();
      await settle();
      expect(target.querySelector(".release-card.expanded")).toBeNull();
      expect(onOpenAlbumPage).toHaveBeenCalledTimes(2);
      target.querySelector<HTMLButtonElement>('[aria-label="Discography filters"] [aria-label="Filter"]')!.click();
      await settle();
      [...target.querySelectorAll<HTMLButtonElement>('[aria-label="View"] [role="radio"]')].find(b => b.textContent === "Grid")!.click();
      await settle();
      expect(target.querySelector(".release-list.discography-grid")).not.toBeNull();
      if (phone) {
        for (const selector of [".card-cover", ".album-title", ".album-head", ".release-card"]) {
          target.querySelector<HTMLElement>(selector)!.click();
          await settle();
        }
        expect(onOpenAlbumPage).toHaveBeenCalledTimes(6);
        expect(onOpenAlbumPage).toHaveBeenLastCalledWith(one, ref.artist);
      }
      [...target.querySelectorAll<HTMLButtonElement>('[aria-label="View"] [role="radio"]')].find(b => b.textContent === "List")!.click();
      await settle();
      expect(target.querySelector(".release-list.discography-grid")).toBeNull();
    } finally { layout.mockRestore(); }
  });

  it("on a phone shows the biography in Overview before Top tracks, as a collapsed excerpt", async () => {
    const layout = vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    try {
      const ref = artist("bio-artist", "Bio Artist");
      const track = { id: "bio-t1", provider: "spotify", providerId: "bio-t1", sourceUrl: "", title: "Song", artist: "Bio Artist", album: null, favorite: false, provenance: {} };
      const target = render({ initialArtistRef: ref.artist,
        getArtistProfile: async () => ({ ...profile(ref), biography: "An American indie folk band.", biographySource: "Last.fm", topTracks: [track] }) });
      await settle();
      const bio = target.querySelector(".artist-biography");
      expect(bio?.textContent).toContain("An American indie folk band.");
      expect(target.querySelector(".bio.preview")).not.toBeNull();
      const top = target.querySelector(".top-tracks");
      if (top) expect(bio!.compareDocumentPosition(top) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    } finally { layout.mockRestore(); }
  });

  it("keeps distinct MusicBrainz release groups with the same title as separate albums", async () => {
    const ref = artist("same-title-groups", "Group Artist");
    const first = release("group-id-one", "Same Title", "https://musicbrainz.org/release-group/group-id-one", "Album");
    const second = release("group-id-two", "Same Title", "https://musicbrainz.org/release-group/group-id-two", "Album");
    const otherProvider: ArtistReleaseRef = { ...release("discogs-same-title", "Same Title", "https://discogs.com/release/123", "Album"), release: { provider: "discogs", id: "123" } };
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases",
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [first, second, otherProvider])) });
    await settle();
    expect(target.querySelectorAll(".release-card")).toHaveLength(3);
    expect(target.querySelector(".catalog-count")?.textContent).toContain("3 albums loaded");
  });

  it("requires identity evidence to group cross-provider releases even when there is one same-title candidate", async () => {
    const ref = artist("single-title-group", "Single Group Artist");
    const group = release("unique-group", "Unique Album", "https://musicbrainz.org/release-group/unique-group", "Album");
    const otherProvider: ArtistReleaseRef = { ...release("discogs-unique", "Unique Album", "https://discogs.com/release/456", "Album"), release: { provider: "discogs", id: "456" } };
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases",
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [group, otherProvider])) });
    await settle();
    expect(target.querySelectorAll(".release-card")).toHaveLength(2);
    expect(target.querySelector('[aria-label="Edition of Unique Album"]')).toBeNull();
  });

  it.each([false, true])("shows the primary discography while linked pages load and uses the chosen source’s exact artist and edition (phone %s)", async phone => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
    const onOpenAlbumPage = vi.fn();
    const primary = artist("linked-discography", "Linked Artist");
    const youtubeArtist = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
    const youtubeUrl = "https://music.youtube.com/browse/MPREb_linked_album";
    const mbAlbum = release("linked-album", "Linked Album", "https://musicbrainz.org/release/linked-album", "Album");
    mbAlbum.identityLinks = [youtubeUrl];
    const youtubeAlbum: ArtistReleaseRef = {
      ...mbAlbum, identityLinks: [], release: { provider: "youtube-music", id: "MPREb_linked_album" }, sourceUrl: youtubeUrl,
    };
    let resolveYoutube!: (page: ArtistReleasePage) => void;
    const getArtistReleases = vi.fn((_artist: ArtistRef) => new Promise<ArtistReleasePage>(resolve => { resolveYoutube = resolve; }));
    const getReleaseTracks = vi.fn(async () => []);
    const target = render({
      initialArtistRef: primary.artist, initialSection: "releases", getArtistReleases, getReleaseTracks, onOpenAlbumPage,
      getArtistProfile: async () => ({
        ...profile(primary, emptyReleasePage(primary.artist.id, [mbAlbum])),
        links: [
          { label: "YouTube Music", url: `https://music.youtube.com/channel/${youtubeArtist.id}` },
          { label: "YouTube", url: "https://www.youtube.com/channel/UCzyxwvutsrqponmlkjihgfe" },
        ],
      }),
    });
    await settle();
    expect(target.querySelector(".release-list")?.textContent).toContain("Linked Album");
    expect(target.textContent).toContain("Loading YouTube Music releases");
    expect(getArtistReleases).toHaveBeenCalledExactlyOnceWith(youtubeArtist, null);
    expect(getReleaseTracks).not.toHaveBeenCalled();

    resolveYoutube({ artist: youtubeArtist, items: [youtubeAlbum], nextCursor: null, sourceCoverage: [], warnings: [] });
    await settle();
    expect(target.querySelectorAll(".release-card")).toHaveLength(1);
    await openAlbumMenu(target);
    const edition = target.querySelector<HTMLSelectElement>('[aria-label="Edition of Linked Album"]')!;
    expect([...edition.options].map(option => option.value)).toEqual(expect.arrayContaining([mbAlbum.sourceUrl, youtubeUrl]));
    edition.value = youtubeUrl;
    edition.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    target.querySelector<HTMLButtonElement>(".album-title")!.click();
    await settle();
    expect(onOpenAlbumPage).toHaveBeenCalledExactlyOnceWith(youtubeAlbum, youtubeArtist);
    expect(getReleaseTracks).not.toHaveBeenCalled();
  });

  it("continues edition proof batches and retries transient track failures", async () => {
    vi.useFakeTimers();
    try {
      const primary = artist("proof-batches", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const mb = Array.from({ length: 5 }, (_, i) => release(`proof-${i}`, `Album ${i}`, `https://musicbrainz.org/release-group/00000000-0000-0000-0000-00000000000${i}`, "Album"));
      const yt = mb.map((item, i) => ({ ...item, release: { provider: "youtube-music" as const, id: `yt-${i}` }, sourceUrl: `https://music.youtube.com/browse/MPREb_proof${i}` }));
      const attempts = new Map<string, number>();
      const getReleaseTracks = vi.fn(async (item: ArtistReleaseRef) => {
        const count = (attempts.get(item.sourceUrl) ?? 0) + 1; attempts.set(item.sourceUrl, count);
        if (item.sourceUrl === yt[3].sourceUrl && count === 1) return [];
        if (item.sourceUrl === yt[4].sourceUrl && count === 1) throw new Error("temporary failure");
        return [1, 2].map(i => ({ id: `${item.sourceUrl}-${i}`, provider: "catalog", providerId: String(i), sourceUrl: item.sourceUrl, artist: "Big Thief", title: `Track ${i}`, durationSeconds: 180, trackNumber: i, favorite: false, provenance: { libraryAlbumSnapshot: { complete: true, total: 2 } } } as Track));
      });
      const target = render({ initialArtistRef: primary.artist, initialSection: "releases", getReleaseTracks,
        getArtistProfile: async () => ({ ...profile(primary, emptyReleasePage(primary.artist.id, mb)), links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }] }),
        getArtistReleases: async (ref: ArtistRef) => ({ ...emptyReleasePage(ref.id, ref.provider === linked.provider ? yt : mb), artist: ref }),
      });
      await settle();
      for (let i = 0; i < 5; i++) { await vi.advanceTimersByTimeAsync(800); await settle(); }
      expect(attempts.get(yt[3].sourceUrl)).toBe(2);
      expect(attempts.get(mb[3].sourceUrl)).toBe(1);
      expect(attempts.get(yt[4].sourceUrl)).toBe(2);
      expect(attempts.get(mb[4].sourceUrl)).toBe(1);
      expect(target.querySelectorAll(".release-card")).toHaveLength(5);
    } finally { vi.useRealTimers(); }
  });

  it("shares a pending background edition track request when the user opens Tracks", async () => {
    vi.useFakeTimers();
    try {
      const primary = artist("proof-overlap", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const mb = release("mb-overlap", "Proof Album", "https://musicbrainz.org/release/mb-overlap", "Album");
      const yt: ArtistReleaseRef = { ...mb, release: { provider: linked.provider, id: "yt-overlap" }, sourceUrl: "https://music.youtube.com/browse/MPREb_overlap" };
      const resolutions = new Map<string, (tracks: Track[]) => void>();
      const getReleaseTracks = vi.fn((edition: ArtistReleaseRef) => new Promise<Track[]>(resolve => resolutions.set(edition.sourceUrl, resolve)));
      const target = render({ initialArtistRef: primary.artist, initialSection: "releases", getReleaseTracks,
        getArtistProfile: async () => ({ ...profile(primary, emptyReleasePage(primary.artist.id, [mb])), links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }] }),
        getArtistReleases: async (ref: ArtistRef) => ({ ...emptyReleasePage(ref.id, [ref.provider === linked.provider ? yt : mb]), artist: ref }),
      });
      await settle();
      expect(target.querySelectorAll(".release-card")).toHaveLength(2);
      await vi.advanceTimersByTimeAsync(800);
      expect(getReleaseTracks.mock.calls.map(([edition]) => edition.sourceUrl)).toEqual(expect.arrayContaining([mb.sourceUrl, yt.sourceUrl]));

      const tracksButton = target.querySelector<HTMLButtonElement>('.release-actions button[aria-expanded="false"]')!;
      tracksButton.click();
      await settle();
      expect(getReleaseTracks).toHaveBeenCalledTimes(2);

      for (const [sourceUrl, resolve] of resolutions) {
        resolve([{ id: sourceUrl, provider: "catalog", providerId: sourceUrl, sourceUrl, artist: "Big Thief", title: "Requested Track", durationSeconds: 180, favorite: false, provenance: {} }]);
      }
      await settle();
      expect(target.textContent).toContain("Requested Track");
      expect(getReleaseTracks).toHaveBeenCalledTimes(2);
    } finally { vi.useRealTimers(); }
  });

  it("bounds parallel edition reads and detaches a stalled read so later batches proceed", async () => {
    vi.useFakeTimers();
    try {
      const primary = artist("proof-detach", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const mb = Array.from({ length: 3 }, (_, i) => release(
        `proof-detach-${i}`, `Album ${i}`, `https://musicbrainz.org/release/proof-detach-${i}`, "Album",
      ));
      const yt = mb.map((item, i) => ({
        ...item, release: { provider: linked.provider, id: `detach-${i}` },
        sourceUrl: `https://music.youtube.com/browse/MPREb_detach${i}`,
      }));
      const pending = new Map<string, (rows: Track[]) => void>();
      const getReleaseTracks = vi.fn((item: ArtistReleaseRef) =>
        new Promise<Track[]>(resolve => pending.set(item.sourceUrl, resolve)));
      render({
        initialArtistRef: primary.artist, initialSection: "releases", getReleaseTracks,
        getArtistProfile: async () => ({
          ...profile(primary, emptyReleasePage(primary.artist.id, mb)),
          links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }],
        }),
        getArtistReleases: async () => ({ ...emptyReleasePage(linked.id, yt), artist: linked }),
      });
      await settle();
      await vi.advanceTimersByTimeAsync(800);
      expect(getReleaseTracks).toHaveBeenCalledTimes(4);
      expect(new Set(getReleaseTracks.mock.calls.map(([item]) => item.sourceUrl)).size).toBe(4);
      expect(pending.has(mb[0]!.sourceUrl)).toBe(true);
      for (const [url, resolve] of pending) {
        if (url === mb[0]!.sourceUrl) continue;
        resolve([1, 2].map(index => ({
          id: `${url}:${index}`, provider: "catalog", providerId: String(index), sourceUrl: url,
          artist: "Big Thief", title: `Track ${index}`, durationSeconds: 180, trackNumber: index,
          favorite: false, provenance: { libraryAlbumSnapshot: { complete: true, total: 2 } },
        })));
      }
      await vi.advanceTimersByTimeAsync(12_000);
      expect(getReleaseTracks.mock.calls.filter(([item]) => item.sourceUrl === mb[0]!.sourceUrl)).toHaveLength(1);
      expect(getReleaseTracks.mock.calls.length).toBe(6);
    } finally { vi.useRealTimers(); }
  });

  function probeTracks(edition: ArtistReleaseRef): Track[] {
    return [1, 2].map(index => ({
      id: `${edition.release.id}:${index}`, provider: "catalog", providerId: String(index), sourceUrl: edition.sourceUrl,
      artist: "Big Thief", title: `Proof track ${index}`, durationSeconds: 180, trackNumber: index,
      favorite: false, provenance: { libraryAlbumSnapshot: { complete: true, total: 2 } },
    }));
  }

  it("explains a partial-credit comparison and keeps the exact editions selectable", async () => {
    vi.useFakeTimers();
    try {
      const primary = artist("proof-partial-credits", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const mb = { ...release("partial-credit-proof", "Four Tracks", "https://musicbrainz.org/release/partial-credit-proof", "Album"), trackCount: 4 };
      const youtube: ArtistReleaseRef = { ...mb, release: { provider: linked.provider, id: "MPREb_partial_credits" }, sourceUrl: "https://music.youtube.com/browse/MPREb_partial_credits" };
      const target = render({
        initialArtistRef: primary.artist, initialSection: "releases",
        getArtistProfile: async () => ({
          ...profile(primary, emptyReleasePage(primary.artist.id, [mb])),
          links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }],
        }),
        getArtistReleases: async () => ({ ...emptyReleasePage(linked.id, [youtube]), artist: linked }),
        getReleaseTracks: async (edition: ArtistReleaseRef) => Array.from({ length: 4 }, (_, index) => ({
          ...probeTracks(edition)[0],
          id: `${edition.release.id}:${index}`,
          title: edition.release.provider === "youtube-music" && index === 0
            ? "Proof track 1 (feat. Example Guest)" : `Proof track ${index + 1}`,
          trackNumber: index + 1,
          provenance: { catalogProvider: edition.release.provider, artistCredits: mb.credits,
            releaseTrackArtistCredits: index < 2 ? [...mb.credits, { name: "Example Guest", role: "artist" }] : mb.credits },
        })),
      });
      await settle();
      await vi.advanceTimersByTimeAsync(800);
      await settle();
      expect(target.querySelectorAll(".release-card")).toHaveLength(1);
      await openAlbumMenu(target);
      const chooser = target.querySelector<HTMLSelectElement>('[aria-label="Edition of Four Tracks"]')!;
      expect([...chooser.options].map(option => option.value)).toEqual(expect.arrayContaining([mb.sourceUrl, youtube.sourceUrl]));
      const note = document.getElementById(chooser.getAttribute("aria-describedby")!);
      expect(note?.textContent).toBe("Sources list different artist credits on 1 track.");
    } finally { vi.useRealTimers(); }
  });

  it.each([false, true])("honors the 45-second edition probe ceiling with a foreground join=%s", async foreground => {
    vi.useFakeTimers();
    try {
      const primary = artist("proof-ceiling", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const mb = { ...release("proof-ceiling-mb", "Proof Album", "https://musicbrainz.org/release/proof-ceiling-mb", "Album"), trackCount: 2 };
      const youtube: ArtistReleaseRef = { ...mb, release: { provider: linked.provider, id: "MPREb_proof_ceiling" }, sourceUrl: "https://music.youtube.com/browse/MPREb_proof_ceiling" };
      const reads: Array<{ signal: AbortSignal; resolve: (tracks: Track[]) => void }> = [];
      const getReleaseTracks = vi.fn((edition: ArtistReleaseRef, _artist: ArtistRef, signal: AbortSignal) =>
        edition.release.provider === "musicbrainz"
          ? new Promise<Track[]>(resolve => reads.push({ signal, resolve }))
          : Promise.resolve(probeTracks(edition)));
      const onPlayTrack = vi.fn();
      const target = render({
        initialArtistRef: primary.artist, initialSection: "releases", getReleaseTracks, onPlayTrack,
        getArtistProfile: async () => ({
          ...profile(primary, emptyReleasePage(primary.artist.id, [mb])),
          links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }],
        }),
        getArtistReleases: async () => ({ ...emptyReleasePage(linked.id, [youtube]), artist: linked }),
      });
      await settle();
      await vi.advanceTimersByTimeAsync(750);
      expect(getReleaseTracks).toHaveBeenCalledTimes(2);
      expect(reads).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(8_000);
      if (foreground) {
        const card = [...target.querySelectorAll(".release-card")].find(row => row.querySelector(".album-card-meta")?.textContent?.includes("MusicBrainz"))!;
        card.querySelector<HTMLButtonElement>('[aria-label="Play album Proof Album"]')!.click();
        await settle();
        expect(getReleaseTracks).toHaveBeenCalledTimes(2);
      }
      await vi.advanceTimersByTimeAsync(36_999);
      expect(reads[0].signal.aborted).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      expect(reads[0].signal.aborted).toBe(!foreground);

      if (foreground) {
        const tracks = probeTracks(mb);
        reads[0].resolve(tracks);
        await settle();
        expect(onPlayTrack).toHaveBeenCalledExactlyOnceWith(tracks[0], tracks, 0);
        expect(getReleaseTracks).toHaveBeenCalledTimes(2);
      } else {
        // The provider ignores cancellation. A late success must not populate
        // the track cache or prevent the two remaining background attempts.
        reads[0].resolve(probeTracks(mb));
        await settle();
        for (const count of [2, 3]) {
          await vi.advanceTimersByTimeAsync(750);
          expect(reads).toHaveLength(count);
          expect(reads[count - 1].signal.aborted).toBe(false);
          await vi.advanceTimersByTimeAsync(45_000);
          expect(reads[count - 1].signal.aborted).toBe(true);
        }
        await vi.advanceTimersByTimeAsync(9_000);
        expect(reads).toHaveLength(3);
        expect(getReleaseTracks.mock.calls.filter(([edition]) => edition.sourceUrl === youtube.sourceUrl)).toHaveLength(1);
        expect(target.querySelectorAll(".release-card")).toHaveLength(2);
      }
    } finally { vi.useRealTimers(); }
  });

  it.each(["empty", "rejected"])("publishes two matching peers while the %s edition exhausts three attempts", async failure => {
    vi.useFakeTimers();
    try {
      const primary = artist("proof-third-peer", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const mb = { ...release("proof-third-mb", "Third Peer Album", "https://musicbrainz.org/release/proof-third-mb", "Album"), trackCount: 2 };
      const failed: ArtistReleaseRef = { ...mb, release: { provider: "discogs", id: "123" }, sourceUrl: "https://www.discogs.com/release/123" };
      const youtube: ArtistReleaseRef = { ...mb, release: { provider: linked.provider, id: "MPREb_third_peer" }, sourceUrl: "https://music.youtube.com/browse/MPREb_third_peer" };
      let finishFirstFailure!: () => void;
      let failedAttempts = 0;
      const fail = (resolve: (tracks: Track[]) => void, reject: (reason: Error) => void) => {
        if (failure === "empty") resolve([]);
        else reject(new Error("Discogs tracklist unavailable"));
      };
      const getReleaseTracks = vi.fn((edition: ArtistReleaseRef) => {
        if (edition.sourceUrl !== failed.sourceUrl) return Promise.resolve(probeTracks(edition));
        return new Promise<Track[]>((resolve, reject) => {
          if (++failedAttempts === 1) finishFirstFailure = () => fail(resolve, reject);
          else fail(resolve, reject);
        });
      });
      const target = render({
        initialArtistRef: primary.artist, initialSection: "releases", getReleaseTracks,
        getArtistProfile: async () => ({
          ...profile(primary, emptyReleasePage(primary.artist.id, [mb, failed])),
          links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }],
        }),
        getArtistReleases: async () => ({ ...emptyReleasePage(linked.id, [youtube]), artist: linked }),
      });
      await settle();
      await vi.advanceTimersByTimeAsync(750);
      await settle();
      expect(getReleaseTracks).toHaveBeenCalledTimes(3);
      expect(failedAttempts).toBe(1);
      expect(target.querySelectorAll(".release-card")).toHaveLength(2);
      await openAlbumMenu(target);
      const proven = target.querySelector<HTMLSelectElement>('[aria-label="Edition of Third Peer Album"]')!;
      expect([...proven.options].map(option => option.value)).toEqual(expect.arrayContaining([mb.sourceUrl, youtube.sourceUrl]));
      expect([...proven.options].map(option => option.value)).not.toContain(failed.sourceUrl);
      finishFirstFailure();
      await settle();
      await vi.advanceTimersByTimeAsync(9_000);
      expect(failedAttempts).toBe(3);
      expect(getReleaseTracks.mock.calls.filter(([edition]) => edition.sourceUrl === mb.sourceUrl)).toHaveLength(1);
      expect(getReleaseTracks.mock.calls.filter(([edition]) => edition.sourceUrl === youtube.sourceUrl)).toHaveLength(1);
      expect(target.querySelectorAll(".release-card")).toHaveLength(2);
    } finally { vi.useRealTimers(); }
  });

  it("checks only unresolved release links in display order while a row is expanded", async () => {
    vi.useFakeTimers();
    try {
      const primary = artist("release-link-order", "Big Thief");
      const linked = { provider: "youtube-music", id: "UCabcdefghijklmnopqrstuv" } as const;
      const groups: ArtistReleaseRef[] = ["Older", "Already linked", "Newest"].map((title, index) => {
        const id = `00000000-0000-4000-8000-00000000011${index}`;
        return { ...release(id, title, `https://musicbrainz.org/release-group/${id}`, "Album"), year: 2020 + index };
      });
      const youtube = groups.map((group, index) => ({
        ...group, year: undefined, release: { provider: linked.provider, id: `MPREb_fixture${index}` },
        sourceUrl: `https://music.youtube.com/browse/MPREb_fixture${index}`,
      }));
      groups[1] = { ...groups[1]!, identityLinks: [youtube[1]!.sourceUrl] };
      const signals: AbortSignal[] = [];
      const linkResults = new Map<string, (links: Record<string, string[]>) => void>();
      const enrichReleaseIdentity = vi.fn((items: readonly ArtistReleaseRef[], signal: AbortSignal) => {
        signals.push(signal);
        return new Promise<Record<string, string[]>>(resolve => linkResults.set(items[0]!.title, resolve));
      });
      const getReleaseTracks = vi.fn(async (item: ArtistReleaseRef) => [{
        id: item.sourceUrl, provider: "catalog", providerId: item.release.id, sourceUrl: item.sourceUrl,
        title: `Track from ${item.release.provider}`, artist: primary.name, favorite: false, provenance: {},
      }]);
      const target = render({
        initialArtistRef: primary.artist, initialSection: "releases", getReleaseTracks, enrichReleaseIdentity,
        getArtistProfile: async () => ({
          ...profile(primary, emptyReleasePage(primary.artist.id, groups)),
          links: [{ label: "YouTube Music", url: `https://music.youtube.com/channel/${linked.id}` }],
        }),
        getArtistReleases: async () => ({ ...emptyReleasePage(linked.id, youtube), artist: linked }),
      });
      await settle();
      target.querySelector<HTMLButtonElement>('.release-actions button[aria-expanded="false"]')!.click();
      await settle();
      await vi.advanceTimersByTimeAsync(510);
      expect(enrichReleaseIdentity.mock.calls.map(([items]) => items[0]?.title)).toEqual(["Newest", "Older"]);
      const opened = () => target.querySelector('.release-card:has(.release-actions button[aria-expanded="true"])');
      const originalTrack = opened()?.textContent?.match(/Track from [a-z-]+/)?.[0];
      expect(originalTrack).toBeDefined();
      linkResults.get("Newest")!({ [`musicbrainz:${groups[2]!.release.id}`]: [youtube[2]!.sourceUrl] });
      await settle();
      expect(target.querySelectorAll(".release-card")).toHaveLength(4);
      expect(opened()?.textContent).toContain(originalTrack);
      destroy?.();
      destroy = undefined;
      expect(signals).toHaveLength(2);
      expect(signals.every(signal => signal.aborted)).toBe(true);
    } finally { vi.useRealTimers(); }
  });

  it("loads MusicBrainz editions only on request and uses the selected exact edition for tracks", async () => {
    const ref = artist("lazy-editions", "Edition Artist");
    const group = release("group-lazy", "Lazy Album", "https://musicbrainz.org/release-group/group-lazy", "Album");
    const edition: ArtistReleaseRef = { ...release("exact-lazy", "Lazy Album", "https://musicbrainz.org/release/exact-lazy", "Album"), year: 2023 };
    const groupTracks: Track[] = [{ id: "group-track", provider: "musicbrainz", providerId: "g", sourceUrl: group.sourceUrl, artist: ref.name, title: "Representative", favorite: false, provenance: {} }];
    const editionTracks: Track[] = [{ id: "edition-track", provider: "musicbrainz", providerId: "e", sourceUrl: edition.sourceUrl, artist: ref.name, title: "Exact edition track", favorite: false, provenance: {} }];
    const getReleaseEditions = vi.fn(async () => emptyReleasePage(ref.artist.id, [edition]));
    const getReleaseTracks = vi.fn(async (releaseRef: ArtistReleaseRef) => releaseRef.sourceUrl === edition.sourceUrl ? editionTracks : groupTracks);
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getReleaseEditions, getReleaseTracks, onPlayTrack: vi.fn(),
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [group])) });
    await settle();
    expect(getReleaseEditions).not.toHaveBeenCalled();
    expect(target.querySelector(".catalog-count")?.textContent).toContain("1 album loaded");
    expect(target.querySelector(".catalog-count")?.textContent).not.toContain("editions loaded");
    expect(target.querySelector(".release-list")?.textContent).not.toContain("? tracks");
    target.querySelector<HTMLButtonElement>('[aria-label="Play album Lazy Album"]')!.click(); await settle();
    expect(getReleaseEditions).not.toHaveBeenCalled();
    [...target.querySelectorAll<HTMLButtonElement>(".release-actions button")].find(button => button.textContent?.trim() === "Preview tracks")!.click(); await settle();
    expect(getReleaseEditions).not.toHaveBeenCalled();
    expect(target.querySelector(".edition-discovery button")?.textContent).toBe("Check editions");
    expect(target.textContent).not.toContain("Choose edition");
    target.querySelector<HTMLButtonElement>(".edition-discovery button")!.click(); await settle();
    expect(getReleaseEditions).toHaveBeenCalledTimes(1);
    expect(target.querySelector('[aria-label="Edition of Lazy Album"]')).toBeNull();
    expect(target.querySelector(".edition-discovery button")).toBeNull();
    expect(getReleaseTracks).toHaveBeenCalledWith(edition, ref.artist, expect.any(AbortSignal));
    expect(target.querySelector(".expanded-tracks")?.textContent).toContain("Exact edition track");
  });

  it("downloads the complete selected edition after loading its tracks", async () => {
    const ref = artist("download", "Download Artist");
    const album = release("album-download", "Download Record", "https://musicbrainz.org/release/download", "Album");
    const songs: Track[] = [
      { id: "d2", provider: "musicbrainz", providerId: "d2", sourceUrl: "", artist: "Download Artist", title: "Second", favorite: false, provenance: { position: "2" } },
      { id: "d1", provider: "musicbrainz", providerId: "d1", sourceUrl: "", artist: "Download Artist", title: "First", favorite: false, provenance: { position: "1" } },
    ];
    const onDownloadAlbum = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onDownloadAlbum,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => songs,
    });
    await settle();
    await openAlbumMenu(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Download album Download Record"]')!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledWith(songs, album);
  });

  it("saves the full source-order album while its expanded track list is filtered", async () => {
    const ref = artist("save-library", "Save Artist");
    const album = release("save-album", "Save Record", "https://musicbrainz.org/release/save", "Album");
    album.trackCount = 4;
    const songs: Track[] = ["First", "Second", "Third"].map((title, index) => ({
      id: `save-${index}`, provider: "musicbrainz", providerId: `save-${index}`, sourceUrl: "",
      artist: "Save Artist", title, favorite: false, provenance: { position: String(index + 1) },
    }));
    const onSaveAlbumToLibrary = vi.fn(async () => {});
    const onPlayTrack = vi.fn();
    const onQueueTracks = vi.fn();
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onSaveAlbumToLibrary, onPlayTrack, onQueueTracks,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album])),
      getReleaseTracks: async () => songs,
    });
    await settle();
    target.querySelector<HTMLButtonElement>('.release-actions button[aria-expanded="false"]')?.click();
    await settle();
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter loaded release tracks"]')!;
    filter.value = "Second"; filter.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelector(".release-track-controls .list-count")?.textContent).toContain("1 of 3 tracks");
    expect(target.querySelector(".expanded-tracks")?.textContent).toContain("Second");
    expect(target.querySelector(".expanded-tracks")?.textContent).not.toContain("First");
    await openAlbumMenu(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Save Save Record to Library"]')!.click();
    await settle();
    expect(onSaveAlbumToLibrary).not.toHaveBeenCalled();
    expect(onPlayTrack).not.toHaveBeenCalled();
    expect(onQueueTracks).not.toHaveBeenCalled();
    expect(target.querySelector(".album-save-status")?.textContent).toContain("complete album tracklist is still loading");
  });

  it("ignores duplicate and stale save requests when the selected edition changes", async () => {
    const ref = artist("save-stale", "Save Artist");
    const first = release("save-first", "Shared Save", "https://musicbrainz.org/release/save-first", "Album"); first.year = 2002;
    first.releaseGroupId = "c59d409f-3b75-450a-b41b-c2913d9619e4";
    const second = { ...release("save-second", "Shared Save", "https://musicbrainz.org/release/save-second", "Album"), year: 2010, releaseGroupId: first.releaseGroupId };
    let finishLoad!: (tracks: Track[]) => void;
    const getReleaseTracks = vi.fn(() => new Promise<Track[]>(resolve => { finishLoad = resolve; }));
    const onSaveAlbumToLibrary = vi.fn(async () => {});
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", onSaveAlbumToLibrary,
      getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [first, second])), getReleaseTracks,
    });
    await settle();
    await openAlbumMenu(target);
    const saveButton = target.querySelector<HTMLButtonElement>('[aria-label="Save Shared Save to Library"]')!;
    saveButton.click();
    await openAlbumMenu(target);
    const edition = target.querySelector<HTMLSelectElement>('[aria-label="Edition of Shared Save"]')!;
    edition.value = first.sourceUrl; edition.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    finishLoad([{ id: "stale", provider: "musicbrainz", providerId: "stale", sourceUrl: "", artist: "Save Artist", title: "Stale", favorite: false, provenance: {} }]);
    await settle();
    expect(getReleaseTracks).toHaveBeenCalledTimes(1);
    expect(onSaveAlbumToLibrary).not.toHaveBeenCalled();
    await openAlbumMenu(target);
    expect(target.querySelector('[aria-label="Save Shared Save to Library"]')?.textContent).toContain("Save to Library");
  });
});

describe("catalog artist history snapshots",()=>{
  it("restores expanded release filters and duration controls per history entry",async()=>{
    const ref=artist("snapshot-artist");const album=release("snapshot-release","Snapshot Release","https://musicbrainz.org/release/snapshot-release","Album");
    const songs=["One","Two"].map((title,index)=>({id:`song-${index}`,provider:"musicbrainz",providerId:`song-${index}`,sourceUrl:"",artist:ref.name,title,durationSeconds:180,favorite:false,provenance:{}}));
    const target=render({initialArtistRef:ref.artist,initialSection:"releases",getArtistProfile:async()=>profile(ref,emptyReleasePage(ref.artist.id,[album])),getReleaseTracks:async()=>songs});await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".release-actions button")].find(button=>button.textContent==="Preview tracks")!.click();await settle();
    const filter=target.querySelector<HTMLInputElement>('[aria-label="Filter loaded release tracks"]')!;
    filter.value="Two";filter.dispatchEvent(new Event("input",{bubbles:true}));await settle();snapshotInstance.captureNavigationSnapshot("catalog-a");
    filter.value="One";filter.dispatchEvent(new Event("input",{bubbles:true}));await settle();snapshotInstance.captureNavigationSnapshot("catalog-b");
    await snapshotInstance.restoreNavigationSnapshot("catalog-a");await settle();
    expect(target.querySelector<HTMLInputElement>('[aria-label="Filter loaded release tracks"]')?.value).toBe("Two");
    expect(target.querySelector(".expanded-tracks")?.textContent).toContain("Two");
    expect(target.querySelector(".expanded-tracks")?.textContent).not.toContain("One");
    await snapshotInstance.restoreNavigationSnapshot("catalog-b");await settle();
    expect(target.querySelector<HTMLInputElement>('[aria-label="Filter loaded release tracks"]')?.value).toBe("One");
    providerNavigationSnapshots.put({kind:"artist-page",key:"eviction-pressure",accountScope:"public-catalog",snapshot:{},rows:20001,stripRows:()=>({})});
    await snapshotInstance.restoreNavigationSnapshot("catalog-a");await settle();
    expect(target.querySelector<HTMLInputElement>('[aria-label="Filter loaded release tracks"]')?.value).toBe("Two");
    expect(target.querySelector(".expanded-tracks")?.textContent).toContain("Two");
    providerNavigationSnapshots.clear();
  });
});

describe("artist discography ordering", () => {
  it("loads later release pages before ordering albums by full release date", async () => {
    const ref = artist("paged-discography", "Paged Discography");
    const datedRelease = (id: string, title: string, date: string) => {
      const item = release(id, title, `https://musicbrainz.org/release/${id}`, "Album");
      item.releaseDate = date;
      item.year = Number(date.slice(0, 4));
      return item;
    };
    const firstPage = emptyReleasePage(ref.artist.id, [
      datedRelease("older", "Older Album", "2013-06-01"),
    ], "page-2");
    const getArtistReleases = vi.fn(async (_artist: { id: string }, cursor?: string | null) => {
      if (!cursor) return firstPage;
      expect(cursor).toBe("page-2");
      return emptyReleasePage(ref.artist.id, [
        datedRelease("newest", "Newest Album", "2018-12-01"),
        datedRelease("earlier-2018", "Earlier 2018 Album", "2018-02-01"),
      ]);
    });
    const target = render({
      initialArtistRef: ref.artist,
      initialSection: "releases",
      getArtistProfile: async () => profile(ref, firstPage),
      getArtistReleases,
    });

    await settle();

    const albumTitles = [...target.querySelectorAll(".release-list article strong")]
      .map((element) => element.textContent?.trim());
    expect(getArtistReleases).toHaveBeenCalledOnce();
    expect(albumTitles).toEqual(["Newest Album", "Earlier 2018 Album", "Older Album"]);
  });
});

 it("expands the phone biography inline without creating a nested scroller", async () => {
   vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
   // jsdom has no layout. Model a four-line preview of a long biography.
   vi.spyOn(Element.prototype, "scrollHeight", "get").mockReturnValue(640);
   vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(96);
   const ref = artist("phone-bio");
   const biography = "A line of biography.\n".repeat(24);
   const target = render({ initialArtistRef: ref.artist, getArtistProfile: async () => ({ ...profile(ref), biography }) });
   await settle();
   const bio = target.querySelector<HTMLElement>(".artist-biography .bio")!;
   const toggle = target.querySelector<HTMLButtonElement>(".artist-biography button")!;
   for (const expanded of [false, true, false]) {
     expect(getComputedStyle(bio).overflow).toBe(expanded ? "visible" : "clip");
     expect(getComputedStyle(bio).overflowY).not.toMatch(/auto|scroll/);
     expect(getComputedStyle(bio).maxHeight).toBe("none");
     expect(bio.classList.contains("preview")).toBe(!expanded);
     expect(toggle.textContent?.trim()).toBe(expanded ? "Less" : "More");
     expect(toggle.getAttribute("aria-expanded")).toBe(String(expanded));
     toggle.click();
     await tick();
   }
 });

 it("places the formatted Discogs biography above genres, aliases, and coverage", async () => {
   const ref: ArtistSearchResult = { artist: { provider: "discogs", id: "70857" }, name: "Beck", sourceUrl: "https://www.discogs.com/artist/70857", disambiguation: "American musician." };
   const target=render({initialArtistRef:ref.artist,getArtistProfile:async()=>({...profile(ref),biography:"American musician.\r\n\r\nSon of [a=David Campbell] and [a=Bibbe Hansen].",biographySource:"Discogs"})});
   await settle();
   const bio=target.querySelector<HTMLElement>('.artist-biography')!;
   expect(target.querySelector('.artist-heading')?.textContent).not.toContain("American musician.");
   expect(bio.textContent).toContain("American musician.");
   expect(bio.textContent).toContain("Son of David Campbell and Bibbe Hansen.");
   expect(bio.textContent).not.toContain("[a=");
   expect(bio.querySelector('a')?.href).toBe('https://www.discogs.com/search/?q=David+Campbell&type=artist');
   const details = target.querySelector<HTMLDetailsElement>(".artist-details")!;
   expect(details.open).toBe(false);
   expect(bio.compareDocumentPosition(details) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
   expect(bio.querySelector('.bio')?.textContent).toContain("musician.\n\nSon");
 });

 it.each([true, false])("opens a vetted biography alias or shows the candidate for selection (vetted=%s)", async (vetted) => {
   const lamomali = artist("lamomali", "Lamomali");
   const chedid = {
     ...artist("99513c45-6c2d-4a6b-a089-074360591f01", "‐M‐"),
     nameAliases: vetted ? [{ name: "Matthieu Chedid", primary: false }] : [],
   };
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: "Formed by [a=Matthieu Chedid].", biographySource: "Discogs" }
     : profile(chedid));
   const searchArtists = vi.fn(async (query: string) => ({
     query, page: 1, pageSize: 25, hasMore: false,
     results: query.includes('alias:"Matthieu Chedid"') ? [chedid] : [], warnings: [],
   }));
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(searchArtists).toHaveBeenCalledWith('artist:"Matthieu Chedid" OR alias:"Matthieu Chedid"', 1);
   if (!vetted) {
     expect(getArtistProfile).not.toHaveBeenCalledWith(chedid.artist);
     const candidate = target.querySelector<HTMLButtonElement>(".artist-result")!;
     expect(candidate.textContent).toContain("‐M‐");
     candidate.click();
     await settle();
   }
   expect(getArtistProfile).toHaveBeenCalledWith(chedid.artist);
 });

 it.each([
   ["Greek casing", "Μιχάλης", "ΜΙΧΆΛΗΣ"],
   ["Cyrillic casing", "Даниил Трифонов", "даниил трифонов"],
   ["Japanese", "坂本龍一", "坂本龍一"],
   ["NFC composition", "Café", "Cafe\u0301"],
 ])("auto-opens a biography alias using NFC/case-only exact matching (%s)", async (_label, aliasName, biographyName) => {
   const lamomali = artist("lamomali", "Lamomali");
   const candidate = {
     ...artist("alias-positive", "Different Artist"),
     nameAliases: [{ name: aliasName, primary: false }],
   };
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: `Formed by [a=${biographyName}].`, biographySource: "Discogs" }
     : profile(candidate));
   const searchArtists = vi.fn(async (search: string, page: number) => ({
     query: search, page: 1, pageSize: 25, hasMore: false,
     results: page === 1 && search.includes('alias:"') ? [candidate] : [], warnings: [],
   }));
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(getArtistProfile).toHaveBeenCalledWith(candidate.artist);
   expect(target.querySelector(".artist-result")).toBeNull();
 });

 it.each([
   ["accent near-miss", "Aliki Vougiouklaki", "Aliki Vougiouklak"],
   ["transliteration near-miss", "Ryūichi Sakamoto", "Ryuichi Sakamoto"],
   ["compatibility variant", "ＡＢＣ", "ABC"],
   ["reverse compatibility variant", "ABC", "ＡＢＣ"],
   ["non-breaking space variant", "Foo\u00A0Bar", "Foo Bar"],
 ])("does not auto-open a near-miss biography alias (%s)", async (_label, aliasName, biographyName) => {
   const lamomali = artist("lamomali", "Lamomali");
   const candidate = {
     ...artist("alias-near-miss", "Different Artist"),
     nameAliases: [{ name: aliasName, primary: false }],
   };
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: `Formed by [a=${biographyName}].`, biographySource: "Discogs" }
     : profile(candidate));
   const searchArtists = vi.fn(async (search: string, page: number) => ({
     query: search, page, pageSize: 25, hasMore: false,
     results: search.includes('alias:"') ? [candidate] : [], warnings: [],
   }));
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(getArtistProfile).not.toHaveBeenCalledWith(candidate.artist);
   const results = target.querySelectorAll<HTMLButtonElement>(".artist-result");
   expect(results).toHaveLength(1);
   expect(results[0]!.textContent).toContain("Different Artist");
 });

 it("does not auto-open a biography result when the narrowed search has warnings", async () => {
   const lamomali = artist("lamomali", "Lamomali");
   const discogsExact = { ...artist("discogs-exact", "Matthieu Chedid") };
   discogsExact.artist = { provider: "discogs", id: "99513" };
   discogsExact.sourceUrl = "https://www.discogs.com/artist/99513";
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: "Formed by [a=Matthieu Chedid].", biographySource: "Discogs" }
     : profile(discogsExact));
   const searchArtists = vi.fn(async (search: string, page: number) => ({
     query: search, page, pageSize: 25, hasMore: false,
     results: search.includes('alias:"') ? [discogsExact] : [],
     warnings: search.includes('alias:"') ? ["MusicBrainz artist search failed"] : [],
   }));
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(getArtistProfile).not.toHaveBeenCalledWith(discogsExact.artist);
   expect(target.querySelector<HTMLElement>(".notice")?.textContent).toContain("Some catalog results are unavailable.");
   const candidate = target.querySelector<HTMLButtonElement>(".artist-result")!;
   expect(candidate.textContent).toContain("Matthieu Chedid");
   candidate.click();
   await settle();
   expect(getArtistProfile).toHaveBeenCalledWith(discogsExact.artist);
 });

 it("keeps two exact biography alias matches selectable instead of auto-opening one", async () => {
   const lamomali = artist("lamomali", "Lamomali");
   const exactName = artist("alias-exact-name", "Matthieu Chedid");
   const exactAlias = {
     ...artist("alias-exact-alias", "Different Artist"),
     nameAliases: [{ name: "Matthieu Chedid", primary: false }],
   };
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: "Formed by [a=Matthieu Chedid].", biographySource: "Discogs" }
     : profile(ref.id === exactAlias.artist.id ? exactAlias : exactName));
   const searchArtists = vi.fn(async (search: string, page: number) => ({
     query: search, page, pageSize: 25, hasMore: false,
     results: search.includes('alias:"') ? [exactName, exactAlias] : [], warnings: [],
   }));
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(getArtistProfile).not.toHaveBeenCalledWith(exactName.artist);
   expect(getArtistProfile).not.toHaveBeenCalledWith(exactAlias.artist);
   const candidates = [...target.querySelectorAll<HTMLButtonElement>(".artist-result")];
   expect(candidates).toHaveLength(2);
   expect(candidates.map(candidate => candidate.textContent)).toEqual([
     expect.stringContaining("Matthieu Chedid"),
     expect.stringContaining("Different Artist"),
   ]);
   candidates[1]!.click();
   await settle();
   expect(getArtistProfile).toHaveBeenCalledWith(exactAlias.artist);
 });

 it("keeps narrowed biography candidate pagination usable without loading a duplicate general page", async () => {
   const lamomali = artist("lamomali", "Lamomali");
   const exact = artist("alias-paged-one", "Matthieu Chedid");
   const others = Array.from({ length: 19 }, (_, index) => artist(`alias-other-${index}`, `Other ${index}`));
   const next = artist("alias-paged-two", "Matthieu Chedid Page 2");
   const narrowedQuery = 'artist:"Matthieu Chedid" OR alias:"Matthieu Chedid"';
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: "Formed by [a=Matthieu Chedid].", biographySource: "Discogs" }
     : profile(exact));
   const searchArtists = vi.fn(async (search: string, page: number) => {
     if (search === narrowedQuery && page === 1) {
       return { query: search, page: 1, pageSize: 20, hasMore: true, results: [exact, ...others], warnings: [] };
     }
     if (search === narrowedQuery && page === 2) {
       return { query: search, page: 2, pageSize: 20, hasMore: false, results: [exact, next], warnings: [] };
     }
     return { query: search, page, pageSize: 20, hasMore: false, results: [], warnings: [] };
   });
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(getArtistProfile).not.toHaveBeenCalledWith(exact.artist);
   expect(searchArtists).toHaveBeenCalledTimes(1);
   expect(searchArtists).toHaveBeenCalledWith(narrowedQuery, 1);
   expect(searchArtists).not.toHaveBeenCalledWith("Matthieu Chedid", 1);
   expect(target.querySelectorAll(".artist-result")).toHaveLength(20);
   const loadMore = [...target.querySelectorAll<HTMLButtonElement>("button")]
     .find(button => button.textContent === "Load more artists")!;
   loadMore.click();
   await settle();
   expect(searchArtists).toHaveBeenCalledTimes(2);
   expect(searchArtists).toHaveBeenLastCalledWith(narrowedQuery, 2);
   const candidates = [...target.querySelectorAll<HTMLButtonElement>(".artist-result")];
   expect(candidates).toHaveLength(21);
   expect(candidates.map(candidate => candidate.textContent).join(" ")).toContain("Matthieu Chedid Page 2");
   expect([...target.querySelectorAll<HTMLButtonElement>("button")].some(button => button.textContent === "Load more artists")).toBe(false);
 });

 it("keeps generic search fallback and pagination when the narrowed exact-name search has more pages", async () => {
   const exact = artist("narrow-exact", "Initial Artist");
   const generalOne = artist("general-page-one", "General One");
   const generalTwo = artist("general-page-two", "General Two");
   const searchArtists = vi.fn(async (search: string, page: number) => {
     if (search === 'artist:"Initial Artist"') {
       return { query: search, page: 1, pageSize: 20, hasMore: true, results: [exact], warnings: [] };
     }
     if (search === "Initial Artist" && page === 1) {
       return { query: search, page: 1, pageSize: 20, hasMore: true, results: [generalOne], warnings: [] };
     }
     if (search === "Initial Artist" && page === 2) {
       return { query: search, page: 2, pageSize: 20, hasMore: false, results: [generalTwo], warnings: [] };
     }
     throw new Error(`unexpected artist search ${search} page ${page}`);
   });
   const target = render({
     activeTrack: {
       id: "track-1", provider: "local", providerId: "track-1", sourceUrl: "",
       artist: "Initial Artist", title: "Song", favorite: false, provenance: {},
     },
     searchArtists,
   });
   await settle();
   expect(searchArtists).toHaveBeenNthCalledWith(1, 'artist:"Initial Artist"', 1);
   expect(searchArtists).toHaveBeenNthCalledWith(2, "Initial Artist", 1);
   expect(target.querySelector(".artist-heading")).toBeNull();
   const initialCandidates = [...target.querySelectorAll<HTMLButtonElement>(".artist-result")];
   expect(initialCandidates).toHaveLength(1);
   expect(initialCandidates[0]!.textContent).toContain("General One");
   expect(initialCandidates[0]!.textContent).not.toContain("Initial Artist");
   const loadMore = [...target.querySelectorAll<HTMLButtonElement>("button")]
     .find(button => button.textContent === "Load more artists")!;
   expect(loadMore).toBeTruthy();
   loadMore.click();
   await settle();
   expect(searchArtists).toHaveBeenCalledTimes(3);
   expect(searchArtists).toHaveBeenLastCalledWith("Initial Artist", 2);
   const candidates = [...target.querySelectorAll<HTMLButtonElement>(".artist-result")];
   expect(candidates.map(candidate => candidate.textContent).join(" ")).toContain("General Two");
   expect([...target.querySelectorAll<HTMLButtonElement>("button")].some(button => button.textContent === "Load more artists")).toBe(false);
 });

 it("ignores a stale biography-link completion after another search starts", async () => {
   const lamomali = artist("lamomali", "Lamomali");
   const stale = artist("stale-bio-exact", "Matthieu Chedid");
   const fresh = artist("fresh-search", "Fresh Artist");
   const narrowedQuery = 'artist:"Matthieu Chedid" OR alias:"Matthieu Chedid"';
   let finishStale!: (value: { query: string; page: number; pageSize: number; hasMore: boolean; results: ArtistSearchResult[]; warnings: string[] }) => void;
   const getArtistProfile = vi.fn(async (ref: ArtistRef) => ref.id === lamomali.artist.id
     ? { ...profile(lamomali), biography: "Formed by [a=Matthieu Chedid].", biographySource: "Discogs" }
     : profile(ref.id === stale.artist.id ? stale : fresh));
   const searchArtists = vi.fn((search: string, page: number) => search === narrowedQuery
     ? new Promise<{ query: string; page: number; pageSize: number; hasMore: boolean; results: ArtistSearchResult[]; warnings: string[] }>(resolve => { finishStale = resolve; })
     : Promise.resolve({ query: search, page, pageSize: 25, hasMore: false, results: [fresh], warnings: [] }));
   const target = render({ initialArtistRef: lamomali.artist, getArtistProfile, searchArtists });
   await settle();
   target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
   await settle();
   expect(searchArtists).toHaveBeenCalledWith(narrowedQuery, 1);
   const input = target.querySelector<HTMLInputElement>("[aria-label='Search artist name']")!;
   input.value = "Fresh Artist"; input.dispatchEvent(new Event("input", { bubbles: true }));
   target.querySelector(".search")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
   await settle();
   expect(searchArtists).toHaveBeenLastCalledWith("Fresh Artist", 1);
   expect([...target.querySelectorAll<HTMLButtonElement>(".artist-result")].map(candidate => candidate.textContent)).toEqual([
     expect.stringContaining("Fresh Artist"),
   ]);
   finishStale({ query: narrowedQuery, page: 1, pageSize: 25, hasMore: false, results: [stale], warnings: [] });
   await settle();
   expect(getArtistProfile).not.toHaveBeenCalledWith(stale.artist);
   expect([...target.querySelectorAll<HTMLButtonElement>(".artist-result")].map(candidate => candidate.textContent)).toEqual([
     expect.stringContaining("Fresh Artist"),
   ]);
   expect(target.querySelector(".artist-heading")).toBeNull();
 });

 it("switches the biography source per artist, remembers it, and links to Wikipedia", async () => {
   stubStorage();
   const ref=artist("mb-switch","Herb Alpert");
   const withSources=()=>({...profile(ref),biography:"Wikipedia text",biographySource:"Wikipedia",
     biographies:[{source:"wikipedia",text:"Wikipedia text",url:"https://en.wikipedia.org/wiki/Herb_Alpert"},{source:"lastfm",text:"Lastfm text"}],
     images:[{source:"discogs",url:"https://i/d.jpg"},{source:"lastfm",url:"https://i/l.jpg"}]});
   const target=render({initialArtistRef:ref.artist,getArtistProfile:async()=>withSources()});
   await settle();
   const bio=target.querySelector<HTMLElement>('.artist-biography')!;
   expect(bio.textContent).toContain("Wikipedia text");
   expect(bio.querySelector<HTMLAnchorElement>('a.wikipedia-link')?.href).toBe("https://en.wikipedia.org/wiki/Herb_Alpert");
   const select=target.querySelector<HTMLSelectElement>('select[aria-label="Biography source"]')!;
   expect(Array.from(select.options).map(option=>option.textContent)).toEqual(["Wikipedia","Last.fm"]);
   select.value="lastfm"; select.dispatchEvent(new Event("change",{bubbles:true}));
   await settle();
   expect(target.querySelector('.artist-biography')?.textContent).toContain("Lastfm text");
   expect(target.querySelector<HTMLSelectElement>('select[aria-label="Biography source"]')!.value).toBe("lastfm");
   expect(target.querySelector('.artist-biography a.wikipedia-link')).not.toBeNull();
   expect(localStorage.getItem("burrata.artist.source-choices.v1")).toContain("lastfm");
   expect(target.querySelector('select[aria-label="Photo source"]')).not.toBeNull();
   // Photo source sits on the portrait, not in the ⋯ menu; aliases and the bio source sit by the bio, not in the menu.
   expect(target.querySelector('.portrait-tools select[aria-label="Photo source"]')).not.toBeNull();
   expect(target.querySelector('.artist-provider-menu select')).toBeNull();
 });

 it("lists aliases as a quiet line under the biography heading, never a popover over the text", async () => {
   stubStorage();
   const ref=artist("mb-alias","Alias Artist");
   const target=render({initialArtistRef:ref.artist,getArtistProfile:async()=>({...profile(ref),aliases:["A. Artist","The Aliases"],biography:"Some bio",biographySource:"Discogs",biographies:[{source:"discogs",text:"Some bio"}]})});
   await settle();
   expect(target.querySelector('.artist-biography details.alias-disclosure')).toBeNull();
   expect(target.querySelector('.artist-biography .alias-line')?.textContent).toBe("Also known as A. Artist · The Aliases");
   expect(target.querySelector(".artist-aka")).toBeNull();
 });

 it("hides the source switcher and Wikipedia link when there is one source and no Wikipedia URL", async () => {
   stubStorage();
   const ref=artist("mb-single","Solo");
   const target=render({initialArtistRef:ref.artist,getArtistProfile:async()=>({...profile(ref),biography:"Only text",biographySource:"Discogs",biographies:[{source:"discogs",text:"Only text"}]})});
   await settle();
   expect(target.querySelector('.artist-biography')?.textContent).toContain("Only text");
   expect(target.querySelector('select[aria-label="Biography source"]')).toBeNull();
   expect(target.querySelector('a.wikipedia-link')).toBeNull();
 });

 it("combines repeated genres and tags while retaining their provider attribution", async () => {
   const ref=artist("beck", "Beck");
   const target=render({initialArtistRef:ref.artist,getArtistProfile:async()=>({...profile(ref),sourceTags:[
     {provider:"musicbrainz",name:"alternative rock",kind:"genre"},
     {provider:"musicbrainz",name:"alternative rock",kind:"tag"},
     {provider:"lastfm",name:"alternative rock",kind:"tag"},
   ]})});
   await settle();
   const rows=[...target.querySelectorAll('.source-tags li')];
   expect(rows).toHaveLength(2);
   expect(rows[0]?.textContent).toContain('genre, tag · MusicBrainz');
   expect(rows[1]?.textContent).toContain('tag · Last.fm');
 });

 it("shows a friendly Bandcamp error with retry and browser fallback when listing fails", async () => {
   const bandcampRef: ArtistRef = { provider: "bandcamp", id: "https://soloproject.bandcamp.com" };
   const bandcampResult: ArtistSearchResult = { artist: bandcampRef, name: "Solo Project", sourceUrl: "https://soloproject.bandcamp.com" };
   const getArtistProfile = vi.fn()
     .mockRejectedValueOnce({ code: "bandcamp_unreadable", message: "Invalid Bandcamp artist listing URL" })
     .mockResolvedValueOnce(profile(bandcampResult));
   const target = render({ initialArtistRef: bandcampRef, artistName: "Solo Project", getArtistProfile });
   await settle();
   const alert = target.querySelector('[role="alert"]');
   expect(alert?.textContent).toContain("Couldn't read this Bandcamp page.");
   expect(alert?.textContent).not.toContain("Invalid Bandcamp artist listing URL");
   expect(alert?.querySelector('a[href="https://soloproject.bandcamp.com"]')?.textContent).toContain("Open in browser");
   const retry = [...target.querySelectorAll('[role="alert"] button')].find(button => button.textContent?.trim() === "Retry") as HTMLButtonElement;
   expect(retry).toBeTruthy();
   retry.click();
   await settle();
   expect(getArtistProfile).toHaveBeenCalledTimes(2);
   expect(target.querySelector('[role="alert"]')).toBeNull();
 });

  it("renders grouped, de-duplicated relationships with provider badges and compact status", async () => {
    const ref = artist("disiz", "Disiz");
    const rel = (provider: "musicbrainz" | "discogs", id: string, name: string, role: string, description: string | null) => ({
      credits: [{ name: "Disiz", artist: ref.artist, role: "artist", sourceUrl: ref.sourceUrl },
        { name, artist: { provider, id }, role, sourceUrl: `https://${provider}.test/${id}` }],
      description, sourceUrl: ref.sourceUrl,
    });
    const onArtistNavigate = vi.fn();
    const target = render({
      initialArtistRef: ref.artist, initialSection: "overview", onArtistNavigate,
      getArtistProfile: async () => profile(ref),
      getArtistCollaborations: async (source: ArtistRef) => ({ artist: source, nextCursor: null, warnings: [],
        sourceCoverage: [{ provider: "musicbrainz", status: "available", detail: "Artist relationships loaded." },
          { provider: "discogs", status: "available", detail: "Artist member and group relationships loaded." }],
        items: [rel("musicbrainz", "fd", "Fuck Dat", "founder", "Relationship direction: forward"),
          rel("musicbrainz", "sm", "Sérigne M'Baye Gueye", "is person", "Relationship direction: backward"),
          rel("musicbrainz", "os", "One Shot", "member of band", "Relationship direction: forward"),
          rel("discogs", "77", "One Shot", "Group member of", "Active relationship")] }),
    });
    await settle();
    await settle();
    const text = target.textContent ?? "";
    expect(text).not.toContain("Relationship direction");
    expect(text).not.toContain("Date unknown");
    expect([...target.querySelectorAll(".rel-overview-group h3")].map(h => h.textContent)).toEqual(["Part of", "Projects & duos"]);
    // Aliases ("is person") are not relationships; the same person from MusicBrainz and Discogs appears once.
    expect(text).not.toContain("Sérigne");
    const oneShot = [...target.querySelectorAll(".rel-chips li")].filter(e => e.textContent?.includes("One Shot"));
    expect(oneShot).toHaveLength(1);
    expect(oneShot[0].querySelector(".rel-hint")?.textContent).toContain("Discogs");
    expect(oneShot[0].querySelector(".rel-hint")?.textContent).toContain("MusicBrainz");
    expect([...target.querySelectorAll('[aria-label="Artist sections"] button')].map(b => b.textContent)).not.toContain("Collaborations");
    target.querySelector<HTMLButtonElement>("button.rel-chip")?.click();
    expect(onArtistNavigate).toHaveBeenCalled();
  });

it("plays and shuffles the loaded artist tracks without changing the displayed order", async () => {
  const ref = artist("artist-play");
  const items = ["First", "Second"].map(title => ({ title, id: title, provider: "musicbrainz", providerId: title,
    artist: ref.name, favorite: false, sourceUrl: "", provenance: {} }));
  const onPlayTrack = vi.fn();
  const target = render({ initialArtistRef: ref.artist, initialSection: "tracks", onPlayTrack,
    getArtistTracks: async () => ({ artist: ref.artist, items, source: "MusicBrainz", warnings: [] }) });
  await settle();
  const buttons = target.querySelectorAll<HTMLButtonElement>('.collection-actions .collection-play, .collection-actions .collection-shuffle');
  expect(buttons).toHaveLength(2);
  expect(buttons[0]!.getAttribute("aria-label")).toMatch(/^Play /);
  expect(buttons[1]!.getAttribute("aria-label")).toMatch(/^Shuffle /);
  buttons[0]!.click();
  expect(onPlayTrack).toHaveBeenLastCalledWith(items[0], items, 0);
  vi.spyOn(Math, "random").mockReturnValue(0);
  buttons[1]!.click();
  expect(onPlayTrack).toHaveBeenLastCalledWith(items[1], [...items].reverse(), 0);
  buttons[0]!.click();
  expect(onPlayTrack).toHaveBeenLastCalledWith(items[0], items, 0);
});

describe("ArtistPage compact layout (Overview · Discography · Tracks)", () => {
  const relItem = (name: string, role: string, url: string, extra: Record<string, unknown> = {}) => ({
    credits: [{ name: "Fixture Artist", role: "artist", sourceUrl: "" }, { name, role, artist: { provider: "musicbrainz", id: name.toLowerCase().replace(/\W/g, "") }, sourceUrl: url }], description: "", sourceUrl: url, ...extra,
  });
  it("shows a compact header: one summary line, aliases, one action row, and provider links only in the menu", async () => {
    const ref: ArtistSearchResult = { ...artist("hdr", "Fixture Artist"), artistType: "Group", country: "GB", beginDate: "1990-01-01", endDate: null };
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview", onPlayTrack: vi.fn(),
      getArtistProfile: async () => ({ ...profile(ref), aliases: ["The Fixtures", "Fix Art"], links: [{ label: "Home", url: "https://example.com" }] }) });
    await settle();
    expect(target.querySelector(".artist-summary")?.textContent).toContain("Group");
    expect(target.querySelector(".artist-summary")?.textContent).toContain("1990–present");
    expect(target.querySelector(".artist-aka")?.textContent).toBe("Also known as The Fixtures · Fix Art");
    expect(target.querySelectorAll(".linked-provider-icons > *")).toHaveLength(1);
    const actions = target.querySelector(".artist-actions")!;
    expect(actions.querySelector('[aria-label^="Play"]')).not.toBeNull();
    expect(actions.querySelector("details.artist-provider-menu summary")).not.toBeNull();
  });
  it("orders Overview as biography, top tracks, latest release, albums, relationships and keeps empty parts out", async () => {
    const ref = artist("ovw", "Fixture Artist");
    const old = release("old", "Old Album", "https://musicbrainz.org/release/old", "Album"); old.year = 2001;
    const fresh = release("new", "New Album", "https://musicbrainz.org/release/new", "Album"); fresh.year = 2022;
    const single = release("single", "New Single", "https://musicbrainz.org/release/single", "Single"); single.year = 2024;
    const members = Array.from({ length: 8 }, (_, index) => relItem(`Member ${index}`, "member", `https://musicbrainz.org/artist/m${index}`));
    const target = render({ initialArtistRef: ref.artist, initialSection: "overview", onArtistNavigate: vi.fn(),
      getArtistProfile: async () => ({ ...profile(ref, emptyReleasePage(ref.artist.id, [old, fresh, single])), biography: "Bio text." }),
      getArtistCollaborations: async (source: ArtistRef) => ({ artist: source, nextCursor: null, warnings: [], sourceCoverage: [], items: members }) });
    await settle(); await settle();
    const order = ["Artist biography", "Latest release", "Albums", "Relationships"].map(label => target.querySelector(`[aria-label="${label}"]`));
    expect(order.every(Boolean)).toBe(true);
    for (let index = 1; index < order.length; index++) expect(order[index - 1]!.compareDocumentPosition(order[index]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(target.querySelector('[aria-label="Latest release"]')?.textContent).toContain("New Single");
    expect([...target.querySelectorAll('[aria-label="Albums"] .overview-album-title')].map(node => node.textContent)).toEqual(["New Album", "Old Album"]);
    expect(target.querySelector('[aria-label="In your library"]')).toBeNull();
    expect(target.querySelectorAll('[data-relationship-group="members"] .rel-chips li')).toHaveLength(6);
    [...target.querySelectorAll<HTMLButtonElement>('[data-relationship-group="members"] .show-all')].find(button => button.textContent?.startsWith("Show all"))!.click();
    await settle();
    expect(target.querySelectorAll('[data-relationship-group="members"] .rel-chips li')).toHaveLength(8);
  });
  it("filters the discography by release type from the shared panel", async () => {
    const ref = artist("types", "Big Thief");
    const album = release("a", "Studio Album", "https://musicbrainz.org/release/a", "Album");
    const live = { ...release("l", "On Stage", "https://musicbrainz.org/release/l", "Album"), secondaryTypes: ["Live"] };
    const comp = { ...release("c", "Greatest Bits", "https://musicbrainz.org/release/c", "Album"), secondaryTypes: ["Compilation"] };
    const other = { ...release("o", "Their Record", "https://musicbrainz.org/release/o", "Album"), credits: [{ name: "Someone Else", role: "artist", artist: { provider: "musicbrainz" as const, id: "else" }, sourceUrl: "x" }] };
    const target = render({ initialArtistRef: ref.artist, initialSection: "releases", getArtistProfile: async () => profile(ref, emptyReleasePage(ref.artist.id, [album, live, comp, other])) });
    await settle();
    const titles = () => [...target.querySelectorAll(".release-list .release-card")].map(card => card.textContent ?? "");
    expect(titles()).toHaveLength(1); expect(titles()[0]).toContain("Studio Album");
    for (const [kind, title] of [["Live", "On Stage"], ["Compilations", "Greatest Bits"], ["Appears on", "Their Record"]] as const) {
      pickChip(target, "Release type", kind); await settle();
      expect(titles()).toHaveLength(1); expect(titles()[0]).toContain(title);
    }
  });
});

describe("ArtistPage Discogs biography release links", () => {
  it("opens a referenced release in-app, shows a muted placeholder until resolved and retries resolution once", async () => {
    const ref: ArtistSearchResult = { artist: { provider: "discogs", id: "70857" }, name: "Beck", sourceUrl: "https://www.discogs.com/artist/70857" };
    const onOpenDiscogsRelease = vi.fn();
    const calls = vi.mocked(call);
    calls.mockImplementation(async (command: string) => { if (command === "resolve_artist_biography_entities") return {}; return undefined as never; });
    vi.useFakeTimers();
    const target = render({ initialArtistRef: ref.artist, onOpenDiscogsRelease,
      getArtistProfile: async () => ({ ...profile(ref), biography: "Debut [r15703] and master [m2] by [l7].", biographySource: "Discogs", sourceCoverage: [{ provider: "discogs", status: "available", detail: "", sourceUrl: "https://www.discogs.com/artist/70857" }] }) });
    await settle();
    const links = [...target.querySelectorAll<HTMLAnchorElement>(".artist-biography a")];
    expect(links.map(link => link.textContent)).toEqual(["release", "release", "Label on Discogs"]);
    expect(links[0]!.classList.contains("unresolved")).toBe(true);
    links[0]!.click();
    expect(onOpenDiscogsRelease).toHaveBeenCalledWith({ kind: "release", id: "15703" }, "");
    links[2]!.click();
    expect(onOpenDiscogsRelease).toHaveBeenCalledTimes(1);
    const resolveCalls = () => calls.mock.calls.filter(([command]) => command === "resolve_artist_biography_entities").length;
    expect(resolveCalls()).toBe(1);
    await vi.advanceTimersByTimeAsync(5100); await settle();
    expect(resolveCalls()).toBe(2);
    await vi.advanceTimersByTimeAsync(20_000); await settle();
    expect(resolveCalls()).toBe(2);
  });
});

describe("ArtistPage Wikipedia biography links", () => {
  it("shows the text first, then opens a named artist by catalog id", async () => {
    const ref: ArtistSearchResult = { artist: { provider: "musicbrainz", id: "band" }, name: "Example Band", sourceUrl: "https://musicbrainz.org/artist/band" };
    const article = "https://en.wikipedia.org/wiki/Example_Band";
    let answer!: (links: unknown) => void;
    const calls = vi.mocked(call);
    calls.mockImplementation(async (command: string) => command === "resolve_artist_biography_links" ? new Promise(resolve => { answer = resolve; }) as never : undefined as never);
    const getArtistProfile = vi.fn(async () => ({ ...profile(ref), biography: "Singers include Ana Ruiz.", biographySource: "Wikipedia",
      links: [{ label: "Wikipedia biography", url: article, provider: "wikipedia" }] }));
    const target = render({ initialArtistRef: ref.artist, getArtistProfile });
    await settle();
    expect(target.querySelector(".artist-biography .bio")!.textContent).toBe("Singers include Ana Ruiz.");
    expect(target.querySelector(".artist-biography .bio a")).toBeNull();
    expect(calls).toHaveBeenCalledWith("resolve_artist_biography_links", { wikipediaUrl: article, text: "Singers include Ana Ruiz." });
    answer([{ text: "Ana Ruiz", name: "Ana Ruiz", artist: { provider: "musicbrainz", id: "ana" } }]);
    await settle();
    target.querySelector<HTMLAnchorElement>(".artist-biography .bio a")!.click();
    await settle();
    expect(getArtistProfile).toHaveBeenLastCalledWith({ provider: "musicbrainz", id: "ana" });
  });
});

describe("ArtistPage provider-only page", () => {
  it("offers Find on <provider> in the menu without the linked-source manager", async () => {
    const ref: ArtistSearchResult = { artist: { provider: "spotify", id: "0123456789012345678901" }, name: "Solo Spotify", sourceUrl: "https://open.spotify.com/artist/0123456789012345678901" };
    const onBrowseArtistProvider = vi.fn();
    const target = render({ initialArtistRef: ref.artist, artistProviderOnly: true, onBrowseArtistProvider,
      artistSearchProviders: [{ id: "spotify", name: "Spotify" }, { id: "musicbrainz", name: "MusicBrainz" }],
      getArtistProfile: async () => profile(ref) });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".artist-provider-menu button")].filter(button => button.textContent?.startsWith("Find on"));
    expect(buttons.map(button => button.textContent)).toEqual(["Find on MusicBrainz"]);
    expect(target.querySelector(".artist-source-options")).toBeNull();
    buttons[0]!.click();
    expect(onBrowseArtistProvider).toHaveBeenCalledWith("Solo Spotify", "musicbrainz");
  });
});

it("shows a failed save outside the menu that closed, on a small phone", async () => {
  vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
  vi.spyOn(phoneLayout, "isSmallPhone").mockReturnValue(true);
  let refuse!: (reason: Error) => void;
  vi.mocked(call).mockImplementation((async (command: string) =>
    command === "save_library_artist" ? new Promise((_, reject) => { refuse = reject; }) : undefined) as never);
  try {
    const target = render({ initialArtistRef: artist("vale", "Aurora Vale").artist,
      mobileBack: createRawSnippet(() => ({ render: () => `<button class="mobile-list-back">←</button>` })) });
    await settle();
    const menu = target.querySelector<HTMLDetailsElement>(".artist-provider-menu")!;
    menu.open = true;
    menu.querySelector<HTMLButtonElement>(".save-artist")!.click(); await settle();
    expect(menu.open).toBe(false);
    refuse(new Error("The library is read-only.")); await settle();
    const alerts = [...target.querySelectorAll('[role="alert"]')].filter(node => node.textContent?.includes("The library is read-only."));
    expect(alerts).toHaveLength(1);
    expect(alerts[0].closest("details")).toBeNull();
    menu.open = true;
    menu.querySelector<HTMLButtonElement>(".save-artist")!.click(); await settle();
    expect(target.querySelector('[role="alert"]')).toBeNull();
  } finally { vi.mocked(call).mockImplementation(async () => undefined as never); vi.restoreAllMocks(); }
});

it("shows a catalog artist's concerts on a phone with one row and the pages in a drop-down", async () => {
  const mbid = "7a1c9d52-2222-4bbb-8bbb-000000000001";
  const ref = artist(mbid, "Listed Artist");
  vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
  const concerts = await import("./lib/live-concerts");
  vi.spyOn(concerts, "liveConcertCall").mockImplementation((async () => ({ provider: "relisten", shows: [], years: [], venues: [], songs: [], coverage: "catalog", truncated: false, nextCursor: null, nextOffset: null })) as never);
  const read = vi.mocked(call);
  const original = read.getMockImplementation()!;
  read.mockImplementation((async (command: string, args?: never) => command === "search_live_artists"
    ? { artists: [{ id: "a", name: "Listed Artist", slug: "a", musicbrainzId: mbid, url: "" }] } : original(command as never, args)) as never);
  try {
    const target = render({ initialArtistRef: ref.artist, onOpenConcerts: vi.fn(), getArtistProfile: async () => profile(ref) });
    await settle();
    target.querySelector<HTMLButtonElement>('[data-testid="artist-tab-concerts"]')!.click();
    await vi.waitFor(() => expect(target.querySelector(".concert-view.embedded .embedded-page")).not.toBeNull(), { timeout: 10_000 });
    expect(target.querySelector('.concert-view.embedded [role="tablist"]')).toBeNull();
  } finally { read.mockImplementation(original); vi.restoreAllMocks(); }
});
