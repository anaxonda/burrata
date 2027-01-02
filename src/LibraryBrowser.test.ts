// @vitest-environment jsdom
// @ts-expect-error Use the browser runtime in jsdom.
import { mount, tick, unmount } from '../node_modules/svelte/src/index-client.js';
import { openAlbumMenu } from './album-menu-test-helper';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
// @ts-expect-error Match the browser runtime for reactive controlled props.
import { fromStore, writable } from '../node_modules/svelte/src/store/index-client.js';
// @ts-expect-error Use the browser runtime in jsdom.
vi.mock('svelte', async () => await import('../node_modules/svelte/src/index-client.js'));
const viewport = vi.hoisted(() => ({ phone: false, small: false }));
vi.mock('./lib/phone.svelte', async original => ({
  ...(await original<typeof import('./lib/phone.svelte')>()),
  isPhone: () => viewport.phone,
  isSmallPhone: () => viewport.small,
}));
import { gridCardPrefs } from './lib/grid-card-prefs.svelte';
import LibraryBrowser from './LibraryBrowser.svelte';
import libraryBrowserSource from './LibraryBrowser.svelte?raw';
import albumDetailViewSource from './AlbumDetailView.svelte?raw';
import SaveArtistButton from './SaveArtistButton.svelte';
import { initialLibraryBrowserState, saveCompleteLibraryAlbum, completeLibraryAlbumTrackCount, type LibraryBrowserState, type LibraryEntity } from './lib/library';
import type { Track } from './lib/types';

let destroy: (() => void) | undefined;
const layoutPreferenceKey = 'burrata.library-browser-layouts.v1';
const layoutPrefs = new Map<string, string>();
beforeEach(() => { gridCardPrefs.detailed = false; viewport.phone = false; viewport.small = false; globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver; layoutPrefs.clear(); vi.stubGlobal('localStorage', { getItem: (key: string) => layoutPrefs.get(key) ?? null, setItem: (key: string, value: string) => layoutPrefs.set(key, value), removeItem: (key: string) => layoutPrefs.delete(key) }); });
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ''; vi.unstubAllGlobals(); });
async function settle() { for (let i=0;i<15;i++) await Promise.resolve(); await tick(); }
function clearRendered() { const dispose = destroy as (() => void) | undefined; dispose?.(); destroy = undefined; document.body.innerHTML = ''; }
const artist: LibraryEntity = { id: 'artist:ref:spotify:one', kind: 'artist', name: 'Artist', artist: '', provider: 'spotify', providerId: 'one', explicitlySaved: true, trackCount: 1, albumCount: 1 };
const albumVersion = (id: string, name: string, artistName: string, provider: string, releaseDate: string): LibraryEntity => ({ id, kind: 'album', name, artist: artistName, provider, providerId: `${provider}-id`, releaseDate, explicitlySaved: false, trackCount: 3, totalTracks: 12, albumCount: 0 });
const saved: Track = { id: 'fixture:saved', provider: 'fixture', providerId: 'saved', title: 'Saved song', artist: 'Artist', sourceUrl: '', favorite: false, provenance: {} };
function render(extra: Record<string, unknown> = {}, activeState?: { readonly current: LibraryBrowserState }) {
  const target = document.createElement('div'); document.body.append(target);
  const initialState: LibraryBrowserState = { ...initialLibraryBrowserState(), tab: 'artists' };
  const props = { get browserState() { return activeState?.current ?? initialState; }, call: vi.fn(async (_command: string, _args?: Record<string, unknown>) => ({ items: [artist], total: 1 })), onNavigate: vi.fn(), onStateChange: vi.fn(), onBrowse: vi.fn(), onPlay: vi.fn(), onQueue: vi.fn(), onDownload: vi.fn(), onFavorite: vi.fn(), onPlaylist: vi.fn(), onArtist: vi.fn(), onAlbum: vi.fn(), onContext: vi.fn(), onAddSelectedToPlaylist: vi.fn(), ...extra };
  const instance = mount(LibraryBrowser, { target, props: props as never }); destroy = () => unmount(instance);
  return { target, props };
}

describe('saved library views', () => {
  it('scrolls a long artist song list with its page on phones, not in a box without room under the header', async () => {
    const many = Array.from({ length: 300 }, (_, index) => ({ ...saved, id: `fixture:${index}`, providerId: String(index), title: `Song ${index}` }));
    const call = vi.fn(async () => ({ tracks: many, total: many.length }));
    for (const phone of [true, false]) {
      viewport.phone = phone;
      const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist, section: 'tracks' }, call }); await settle();
      const list = target.querySelector('.track-list-viewport.virtualized');
      expect(list).not.toBeNull();
      expect(list!.classList.contains('external-scroll')).toBe(phone);
      clearRendered();
    }
  });

  it('shows the error with Retry, not a zero count or an empty library, when the list cannot be loaded', async () => {
    const { target } = render({ call: vi.fn(async () => { throw new Error('Server not reachable.'); }) });
    await settle();
    expect(target.textContent).toContain('Server not reachable.');
    expect(target.textContent).not.toMatch(/\b0 artists\b/);
    expect(target.textContent).not.toContain('No saved music here yet');
  });
  it('loads a missing portrait by exact provider ID in the artist list', async () => {
    const id = 'AAAAAAAAAAAAAAAAAAAAAA';
    const portrait = 'https://i.scdn.co/image/library-portrait';
    const entry = { ...artist, id: `artist:ref:spotify:${id}`, provider: 'spotify', providerId: id, artworkUrl: null };
    const call = vi.fn(async (command: string) => command === 'get_artist_artwork'
      ? { imageUrl: portrait } : { items: [entry], total: 1 });
    const { target } = render({ call });
    await vi.waitFor(() => expect(target.querySelector<HTMLImageElement>('.entity-card img')?.src).toBe(portrait));
    expect(call).toHaveBeenCalledWith('get_artist_artwork', { artist: { provider: 'spotify', id } });
    expect(target.querySelector('[aria-label="Filter saved artists"]')).not.toBeNull();
  });

  it.each([true, false])('has a Source section in the filter only where sources can be chosen (host %s)', async hostTools => {
    const call = vi.fn(async () => ({ items: [artist], total: 1 }));
    const { target } = render({ call, page: { hostTools } });
    await settle();
    const headings = () => [...document.querySelectorAll('.filter-panel h3')].map(node => node.textContent);
    if (!headings().length) { target.querySelector<HTMLButtonElement>('[aria-label="Filter"]')?.click(); await settle(); }
    expect(headings()).toContain('View');
    expect(headings().includes('Source')).toBe(hostTools);
  });

  it('passes saved track credits from the album list and banner to the shared artist action', async () => {
    const album = { ...albumVersion('album:fixture:credited', 'Saved album', saved.artist, 'musicbrainz', '2000'), trackCount: 1 };
    const onOpenAlbumArtist = vi.fn();
    const call = vi.fn(async (command: string) => command === 'list_library_entity_tracks'
      ? { tracks: [saved], total: 1 } : { items: [album], total: 1 });
    const browserState = { ...initialLibraryBrowserState(), tab: 'albums' as const };
    const list = render({ browserState, call, onOpenAlbumArtist });
    await settle();
    list.target.querySelector<HTMLButtonElement>('button.album-artist')!.click();
    await settle();
    expect(onOpenAlbumArtist).toHaveBeenLastCalledWith(saved.artist, [saved]);
    clearRendered();

    const detail = render({ browserState: { ...browserState, entity: album }, call, onOpenAlbumArtist });
    await settle();
    detail.target.querySelector<HTMLButtonElement>('.artists button.artist-credit')!.click();
    await settle();
    expect(onOpenAlbumArtist).toHaveBeenCalledTimes(2);
    expect(onOpenAlbumArtist).toHaveBeenLastCalledWith(saved.artist, [saved]);
  });

  it('keeps a non-own-scrolling album in the outer scroll flow so Load more remains below it', async () => {
    // One rendered row and a pending page exercise the scroll contract without
    // mounting 200 full track rows in jsdom.
    const album = { ...albumVersion('album:fixture:long', 'Long fixture album', 'Fixture artist', 'musicbrainz', '2000'),
      trackCount: 400, totalTracks: 400 };
    const call = vi.fn(async (command: string) => command === 'list_library_entity_tracks'
      ? { tracks: [saved], total: album.trackCount } : { items: [], total: 0 });
    const { target } = render({
      browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: album }, call,
    });
    await settle();

    expect(call.mock.calls.filter(([command]) => command === 'list_library_entity_tracks')).toHaveLength(1);
    const browser = target.querySelector<HTMLElement>('.library-browser')!;
    const detail = browser.querySelector<HTMLElement>('.album-detail')!;
    expect(detail.textContent).toContain(saved.title);
    const loadMore = [...browser.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === 'Load more')!;
    // jsdom doesn't perform layout. Pin the production CSS contract and use the
    // real rendered DOM to verify the detail's ownership and sibling ordering.
    expect(libraryBrowserSource).toContain('.library-browser{min-height:0;flex:1;overflow:auto;');
    expect(albumDetailViewSource).toContain('.album-detail:not(.owns-scroll){height:auto;overflow:visible;flex-shrink:0}');
    expect(detail.classList.contains('owns-scroll')).toBe(false);
    expect(detail.closest('.library-browser')).toBe(browser);
    const banner = detail.querySelector('.album-hero');
    const filterBar = detail.querySelector('.album-filter-bar');
    expect(banner?.nextElementSibling).toBe(filterBar);
    expect(filterBar?.querySelector('[aria-label="Filter tracks"]')).not.toBeNull();
    expect(loadMore.parentElement).toBe(browser);
    expect(detail.compareDocumentPosition(loadMore) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('keeps the search row clean on phones and offers the saved album layout toggle in the sort and filter sheet', async () => {
    viewport.phone = true;
    const browserState = { ...initialLibraryBrowserState(), tab: 'albums' as const };
    const onStateChange = vi.fn();
    const { target } = render({ browserState, onStateChange });
    await settle();

    const browser = target.querySelector('.library-browser')!;
    const toolbar = browser.querySelector('.library-filter-bar')!;
    expect(browser.firstElementChild).toBe(toolbar);
    expect(toolbar.querySelector('[aria-label="Filter saved albums"]')).not.toBeNull();
    expect(toolbar.querySelector('[aria-label^="View albums as"]')).toBeNull();
    const options = toolbar.querySelector<HTMLButtonElement>('[aria-label="Filter"]')!;
    expect(options.getAttribute('aria-expanded')).toBe('false');
    options.click();
    await settle();
    const radio = (label: string) => [...document.querySelectorAll<HTMLButtonElement>('[aria-label="View"] [role="radio"]')].find(button => button.textContent === label)!;
    const list = radio('List'), grid = radio('Grid');
    expect(grid.getAttribute('aria-checked')).toBe('true');

    list.click();
    expect(onStateChange).toHaveBeenLastCalledWith(expect.objectContaining({ albumLayout: 'list' }));
    expect(initialLibraryBrowserState().albumLayout).toBe('list');
  });

  it('remembers independent artist and album layouts and omits the toggle in track views', async () => {
    expect(initialLibraryBrowserState()).toMatchObject({ artistLayout: 'grid', albumLayout: 'grid' });
    const stateChange = vi.fn((_next: LibraryBrowserState) => {});
    const { target } = render({ onStateChange: stateChange }); await settle();
    const list = target.querySelector<HTMLButtonElement>('[aria-label="View artists as a list"]')!;
    const grid = target.querySelector<HTMLButtonElement>('[aria-label="View artists as a grid"]')!;
    expect(list.getAttribute('aria-pressed')).toBe('false');
    expect(grid.getAttribute('aria-pressed')).toBe('true');
    list.click();
    expect(stateChange).toHaveBeenLastCalledWith(expect.objectContaining({ artistLayout: 'list', albumLayout: 'grid' }));
    expect(initialLibraryBrowserState()).toMatchObject({ artistLayout: 'list', albumLayout: 'grid' });
    clearRendered();

    const albums = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums' }, onStateChange: stateChange }); await settle();
    expect(albums.target.querySelector('[aria-label="View albums as a grid"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(albums.target.querySelector('.entity-grid')?.classList.contains('entity-list')).toBe(false);
    albums.target.querySelector<HTMLButtonElement>('[aria-label="View albums as a list"]')!.click();
    expect(stateChange).toHaveBeenLastCalledWith(expect.objectContaining({ artistLayout: 'list', albumLayout: 'list' }));
    clearRendered();

    const trackView = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: albumVersion('album:test', 'Test', 'Artist', 'spotify', '2000') } }); await settle();
    expect(trackView.target.querySelector('[aria-label="Library layout"]')).toBeNull();
  });

  it('keeps long artist and album card text inside cards, preserves separate profiles, and uses singular counts', async () => {
    gridCardPrefs.detailed = true;
    const longName = 'The Absolutely Impossibly Long Artist Name With Several Collaborating Performers & Guests';
    const longAlbum = 'An Extremely Long Album Title That Should Wrap Cleanly Across Several Lines (Expanded Edition)';
    const profiles: LibraryEntity[] = [
      { ...artist, id: 'artist:ref:beatport:long-one', name: longName, provider: 'beatport', providerId: 'beatport-profile-with-long-reference-123456789', trackCount: 1, albumCount: 1 },
      { ...artist, id: 'artist:ref:traxsource:long-two', name: longName, provider: 'traxsource', providerId: 'traxsource-profile-with-long-reference-123456789', trackCount: 1, albumCount: 1 },
    ];
    const artistCall = vi.fn(async () => ({ items: profiles, total: profiles.length }));
    const artistView = render({ showCatalogProviderFilter: true, browserState: { ...initialLibraryBrowserState(), tab: 'artists' }, call: artistCall }); await settle();
    const artistCard = artistView.target.querySelector<HTMLElement>('.artist-family')!;
    expect(artistCard.querySelector('.ec-title strong')?.textContent).toBe(longName);
    expect(artistCard.querySelectorAll('.version-choice')).toHaveLength(2);
    expect(artistCard.querySelector('details')?.hasAttribute('open')).toBe(false);
    expect(artistView.target.querySelector<HTMLSelectElement>('select[aria-label="Added from"]')?.innerHTML).toContain('value="beatport"');
    expect(artistView.target.querySelector<HTMLSelectElement>('select[aria-label="Added from"]')?.innerHTML).toContain('value="traxsource"');
    artistCard.querySelector('summary')!.click();
    await settle();
    expect(artistCard.querySelector('details')?.hasAttribute('open')).toBe(true);
    expect(artistCard.querySelectorAll('.version-choice')).toHaveLength(2);
    expect(artistCard.textContent).toContain('1 saved track');
    expect(artistCard.textContent).toContain('1 album');
    clearRendered();

    const longEntry = { ...albumVersion('album:ref:beatport:long', longAlbum, longName, 'beatport', '2001-11-03'), trackCount: 1, totalTracks: 1 };
    const albumCall = vi.fn(async () => ({ items: [longEntry], total: 1 }));
    const albumView = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums' }, call: albumCall }); await settle();
    const albumCard = albumView.target.querySelector<HTMLButtonElement>('.entity-card')!;
    expect(albumCard.querySelector('.album-title')?.textContent).toBe(longAlbum);
    expect(albumCard.querySelector('.album-artist')?.textContent).toBe(longName);
    expect(albumCard.textContent).toContain('1 saved track');
    expect(albumCard.textContent).not.toContain('1 of 1 track');
  });

  it('renders artist source profile disclosures in list layout', async () => {
    const profiles = [artist, { ...artist, id: 'artist:ref:discogs:one', provider: 'discogs', providerId: 'one' }];
    const call = vi.fn(async () => ({ items: profiles, total: 2 }));
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', artistLayout: 'list' }, call }); await settle();
    expect(target.querySelector('.entity-grid')?.classList.contains('entity-list')).toBe(true);
    expect(target.querySelector('.artist-family')).not.toBeNull();
    target.querySelector<HTMLElement>('.artist-family summary')!.click();
    expect(target.querySelectorAll('.artist-family .version-choice')).toHaveLength(2);
  });

  it.each(['grid', 'list'] as const)('a touch tap on an artist opens it in %s layout', async artistLayout => {
    const call = vi.fn(async () => ({ items: [artist], total: 1 }));
    const { target, props } = render({ call, browserState: { ...initialLibraryBrowserState(), tab: 'artists', artistLayout } }); await settle();
    const button = target.querySelector<HTMLElement>('.entity-card .ec-title, .entity-card .phone-row-main')!;
    for (const type of ['pointerdown', 'pointerup']) { const event = new Event(type, { bubbles: true, cancelable: true }); Object.assign(event, { pointerType: 'touch', pointerId: 3, clientX: 10, clientY: 10 }); button.dispatchEvent(event); }
    button.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
    await settle();
    expect(props.onNavigate).toHaveBeenLastCalledWith(expect.objectContaining({ entity: expect.objectContaining({ id: artist.id }) }));
  });

  it('tapping a grouped artist card opens the best profile directly (saved first, then most tracks)', async () => {
    const discogs = { ...artist, id: 'artist:ref:discogs:one', provider: 'discogs', providerId: 'one', trackCount: 9, explicitlySaved: false };
    const saved = { ...artist, id: 'artist:ref:spotify:saved', providerId: 'saved', explicitlySaved: true, trackCount: 1 };
    const call = vi.fn(async () => ({ items: [discogs, saved], total: 2 }));
    const { target, props } = render({ call }); await settle();
    target.querySelector<HTMLButtonElement>('.artist-family .ec-title')!.click(); await settle();
    expect(props.onNavigate).toHaveBeenLastCalledWith(expect.objectContaining({ entity: expect.objectContaining({ id: 'artist:ref:spotify:saved' }) }));
  });

  it.each(['list', 'grid'] as const)('opens the grouped artist source chooser in %s layout', async artistLayout => {
    const discogs = { ...artist, id: 'artist:ref:discogs:one', provider: 'discogs', providerId: 'one' };
    const solo = { ...artist, id: 'artist:ref:spotify:solo', providerId: 'solo', name: 'Solo Artist' };
    const call = vi.fn(async () => ({ items: [artist, discogs, solo], total: 3 }));
    const { target, props } = render({ call, browserState: { ...initialLibraryBrowserState(), artistLayout } }); await settle();
    const card = target.querySelector<HTMLElement>('.artist-family')!;
    const chooser = card.querySelector('details')!;
    const summary = chooser.querySelector('summary')!;
    const discogsChoice = chooser.querySelector<HTMLButtonElement>('button[aria-label*="Discogs"]')!;

    const rightClick = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
    card.querySelector('strong')!.dispatchEvent(rightClick);
    expect(rightClick.defaultPrevented).toBe(true);
    expect(chooser.open).toBe(true);
    expect(document.activeElement).toBe(summary);

    discogsChoice.focus();
    const openShortcut = new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true, cancelable: true });
    discogsChoice.dispatchEvent(openShortcut);
    expect(openShortcut.defaultPrevented).toBe(true);
    expect(chooser.open).toBe(true);
    expect(document.activeElement).toBe(discogsChoice);
    const insideClick = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
    discogsChoice.dispatchEvent(insideClick);
    expect(insideClick.defaultPrevented).toBe(true);
    expect(chooser.open).toBe(true);
    expect(document.activeElement).toBe(discogsChoice);
    expect(props.onNavigate).not.toHaveBeenCalled();

    discogsChoice.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    expect(chooser.open).toBe(false);
    expect(document.activeElement).toBe(summary);

    const closedEscape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    summary.dispatchEvent(closedEscape);
    expect(closedEscape.defaultPrevented).toBe(false);

    for (const shortcut of [{ key: 'F10', shiftKey: true }, { key: 'ContextMenu' }]) {
      const keydown = new KeyboardEvent('keydown', { ...shortcut, bubbles: true, cancelable: true });
      summary.dispatchEvent(keydown);
      expect(keydown.defaultPrevented).toBe(true);
      expect(chooser.open).toBe(true);
      summary.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      expect(chooser.open).toBe(false);
    }
    const soloClick = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
    target.querySelector('.entity-card:not(.artist-family) .ec-title, .entity-card:not(.artist-family) .phone-row-main')!.dispatchEvent(soloClick);
    expect(soloClick.defaultPrevented).toBe(true);
    await settle();
    expect(document.querySelector('[aria-label="Artist actions for Solo Artist"]')).toBeTruthy();
    expect(props.onNavigate).not.toHaveBeenCalled();

    summary.click();
    expect(chooser.open).toBe(true);
    discogsChoice.click();
    expect(props.onNavigate).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ entity: discogs }));
  });

  it('loads paginated saved artists and opens their library albums', async () => {
    const { target, props } = render(); await settle();
    expect(props.call).toHaveBeenCalledWith('list_library_entities', expect.objectContaining({ kind: 'artist', artistId: null, artistGrouping: 'individual', offset: 0, limit: 200 }));
    target.querySelector<HTMLButtonElement>('.entity-card .ec-title, .entity-card .phone-row-main')!.click(); await settle();
    expect(props.onNavigate).toHaveBeenCalledWith(expect.objectContaining({ entity: artist, section: 'albums', tab: 'artists' }));
  });

  it('switches to credited combinations, remembers the grouping, and opens their saved album scope', async () => {
    const combination: LibraryEntity = {
      ...artist, id: 'artist:combination:nipsey-bino', name: 'Nipsey Hussle, Bino Rideaux',
      provider: null, providerId: null, explicitlySaved: false, trackCount: 3, albumCount: 2,
    };
    const call = vi.fn(async (_command: string, args?: Record<string, unknown>) => {
      if (args?.kind === 'album') return { items: [], total: 0 };
      return { items: [args?.artistGrouping === 'credited' ? combination : artist], total: 1 };
    });
    const initialState: LibraryBrowserState = {
      ...initialLibraryBrowserState(), tab: 'artists', artistLayout: 'list', query: 'Nipsey',
      entityAddedFrom: 'discogs', entitySort: 'tracks', entityDescending: true, loadedCount: 400, scroll: 80,
    };
    const state = writable(initialState);
    const onNavigate = vi.fn((next: LibraryBrowserState) => state.set(next));
    const model = fromStore(state);
    const { target } = render({ call, onNavigate, onStateChange: state.set, showCatalogProviderFilter: true }, model);
    await settle();
    const grouping = () => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Artists"] .fp-chip')];
    expect(grouping().find(chip => chip.getAttribute('aria-pressed') === 'true')?.textContent).toBe('Individual artists');
    grouping().find(chip => chip.textContent === 'Credited combinations')!.click();
    await settle();

    expect(call).toHaveBeenLastCalledWith('list_library_entities', expect.objectContaining({
      kind: 'artist', artistGrouping: 'credited', query: 'Nipsey', source: null, addedFrom: 'discogs',
      sort: 'tracks', descending: true, limit: 200, offset: 0,
    }));
    expect(model.current).toMatchObject({ artistLayout: 'list', loadedCount: 200, scroll: 0 });
    expect(initialLibraryBrowserState().artistGrouping).toBe('credited');
    expect(target.textContent).toContain('1 of 1 credited combinations');
    target.querySelector<HTMLButtonElement>('.entity-card .ec-title, .entity-card .phone-row-main')!.click();
    await settle();

    expect(onNavigate).toHaveBeenCalledWith(expect.objectContaining({ entity: combination, artistGrouping: 'credited' }));
    const lastArgs = call.mock.lastCall?.[1];
    expect(lastArgs).toMatchObject({ kind: 'album', artistId: combination.id });
    expect(lastArgs).not.toHaveProperty('artistGrouping');
    expect(target.querySelector('[aria-label="Artists"] .fp-chip')).toBeNull();
    expect(target.textContent).not.toContain('Browse catalog');
  });

  it('reacts to a typed filter and artist navigation and ignores a stale artist response', async () => {
    viewport.phone = true;
    const alan = { ...artist, id: 'artist:fixture:alan', name: 'Alan Walker' };
    const old = { ...artist, id: 'artist:fixture:old', name: 'Stale Artist' };
    const album = albumVersion('album:fixture:alan', 'Matching Album', alan.name, 'fixture', '2021');
    let finishOld!: (page: { items: LibraryEntity[]; total: number }) => void;
    const stale = new Promise<{ items: LibraryEntity[]; total: number }>(resolve => { finishOld = resolve; });
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command !== 'list_library_entities') return { items: [], total: 0 };
      if (args?.kind === 'album' && args.artistId === alan.id) return { items: [album], total: 1 };
      if (args?.query === alan.name) return { items: [alan], total: 1 };
      return stale;
    });
    const state = writable<LibraryBrowserState>({ ...initialLibraryBrowserState(), tab: 'artists', scroll: 80 });
    const model = fromStore(state);
    const { target } = render({ call, onNavigate: state.set, onStateChange: state.set }, model);
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Filter saved artists"]')!;
    input.value = alan.name;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();
    expect(target.textContent).toContain('1 of 1 artists');
    expect(model.current.scroll).toBe(0);
    target.querySelector<HTMLButtonElement>('.entity-card .ec-title, .entity-card .phone-row-main')!.click();
    await settle();
    finishOld({ items: [old], total: 2469 });
    await settle();

    expect(call).toHaveBeenCalledWith('list_library_entities', expect.objectContaining({ kind: 'album', artistId: alan.id }));
    expect(target.textContent).toContain('1 of 1 albums');
    expect(target.textContent).toContain(album.name);
    expect(target.textContent).not.toContain(old.name);
    expect(target.textContent).not.toContain('2469');
    const calls = call.mock.calls.length;
    state.update((current: LibraryBrowserState) => ({ ...current, scroll: 125, loadedCount: 400 }));
    await settle();
    expect(call).toHaveBeenCalledTimes(calls);
  });

  it('labels album and artist filters by the fields users can search', async () => {
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums' } }); await settle();
    expect(target.querySelector<HTMLInputElement>('input[type="search"]')?.getAttribute('aria-label')).toBe('Filter saved albums');
    expect(target.querySelector<HTMLInputElement>('input[type="search"]')?.placeholder).toBe('Filter 1 album…');
    destroy?.(); destroy = undefined; document.body.innerHTML = '';
    const artistView = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists' } }); await settle();
    expect(artistView.target.querySelector<HTMLInputElement>('input[type="search"]')?.getAttribute('aria-label')).toBe('Filter saved artists');
    expect(artistView.target.querySelector<HTMLInputElement>('input[type="search"]')?.placeholder).toBe('Filter 1 artist…');
  });

  it('counts the whole library in the filter box, not the grouped cards of the loaded page', async () => {
    const items = [albumVersion('a', 'Night Drive', 'The Band', 'musicbrainz', '1999'), albumVersion('b', 'Night Drive', 'The Band', 'spotify', '1999')];
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums' }, call: vi.fn(async () => ({ items, total: 3395 })) });
    await settle();
    expect(target.querySelector<HTMLInputElement>('input[type="search"]')?.placeholder).toBe('Filter 3,395 albums…');
    expect(target.querySelector('[data-testid="list-count"]')?.textContent).toBe('2 of 3,395 albums');
  });

  it('shows exact-title edition families once and opens only the selected version ID', async () => {
    gridCardPrefs.detailed = true;
    const catalog = albumVersion('album:ref:musicbrainz:catalog-one', 'Night Drive', 'The Band', 'musicbrainz', '1999-03-01');
    const metadata = albumVersion('album:metadata:["the band","night drive",""]', ' NIGHT   DRIVE ', 'the band', 'spotify', '2001');
    const otherArtist = albumVersion('album:ref:spotify:other-artist', 'Night Drive', 'Other Band', 'spotify', '1999');
    const deluxe = albumVersion('album:ref:spotify:deluxe', 'Night Drive (Deluxe Edition)', 'The Band', 'spotify', '1999');
    const call = vi.fn(async () => ({ items: [catalog, metadata, otherArtist, deluxe], total: 4 }));
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums' }, call }); await settle();
    expect(target.querySelectorAll('.album-family')).toHaveLength(1);
    expect(target.querySelectorAll('.entity-card')).toHaveLength(3);
    const family = target.querySelector<HTMLElement>('.album-family')!;
    await openAlbumMenu(family);
    expect(family.textContent).toContain('2 versions');
    expect(family.textContent).toContain('2 sources');
    const chooser = family.querySelector<HTMLSelectElement>('select')!;
    expect(chooser.options).toHaveLength(2);
    expect(chooser.options[0].title).toBe('musicbrainz-id');
    expect(chooser.options[0].textContent).toContain('1999-03-01');
    expect(chooser.options[1].title).toBe('spotify-id');
    expect(chooser.options[1].textContent).toContain('2001');
    chooser.value = metadata.id;
    chooser.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    family.querySelector<HTMLButtonElement>('.album-title')!.click();
    expect(props.onNavigate).toHaveBeenCalledWith(expect.objectContaining({ entity: metadata }));
    expect(props.onNavigate.mock.calls[0][0].entity.id).toBe(metadata.id);
  });

  it('expands a visible Jellyfin edition using its advertised server track scope', async () => {
    const edition = { ...albumVersion('album:ref:jellyfin:fixture', 'Server Album', 'The Band', 'jellyfin', '2001'), trackCount: 1, totalTracks: 1 };
    const song = { ...saved, provider: 'jellyfin', title: 'Unsaved Server Song' };
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => command === 'list_library_entities'
      ? { items: [edition], total: 1 }
      : { tracks: args?.savedOnly ? [] : [song], total: args?.savedOnly ? 0 : 1 });
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums' }, libraryServers: { jellyfin: true, subsonic: false }, call });
    await settle();

    const card = target.querySelector<HTMLElement>('.compact-album-card')!;
    card.querySelector<HTMLButtonElement>('.album-actions button[aria-expanded]')!.click();
    await settle();

    const request = call.mock.calls.find(([command]) => command === 'list_library_entity_tracks');
    expect(request?.[1]).toMatchObject({ id: edition.id, sort: 'sourceOrder' });
    expect(request?.[1]).not.toHaveProperty('savedOnly');
    expect(card.querySelector('.album-card-meta')?.textContent).toContain('1 server track');
    expect(card.querySelector('.expanded-tracks')?.textContent).toContain(song.title);
    expect(card.querySelector<HTMLButtonElement>('[aria-label="Play saved tracks for Server Album"]')?.disabled).toBe(true);
    expect(props.onPlay).not.toHaveBeenCalled();
  });

  it.each(['list', 'grid'] as const)('uses the exact selected saved edition for inline tracks and playback in %s', async albumLayout => {
    const first = albumVersion('album:ref:musicbrainz:first', 'Shared Album', 'The Band', 'musicbrainz', '1999');
    const second = albumVersion('album:ref:spotify:second', 'Shared Album', 'The Band', 'spotify', '2001');
    const song = { ...saved, title: 'Second Edition Song' };
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => command === 'list_library_entities'
      ? { items: [first, second], total: 2 }
      : { tracks: args?.id === second.id ? [song] : [], total: args?.id === second.id ? 1 : 0 });
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', albumLayout }, call });
    await settle();

    const card = target.querySelector<HTMLElement>('.compact-album-card')!;
    expect(card.classList.contains('grid')).toBe(albumLayout === 'grid');
    card.querySelector<HTMLButtonElement>('.album-title')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true }));
    await settle();
    const menu = card.querySelector<HTMLDialogElement>('dialog.album-menu')!;
    expect(menu).not.toBeNull();
    const editions = menu.querySelector<HTMLSelectElement>('select')!;
    editions.value = second.id;
    editions.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    card.querySelector<HTMLButtonElement>('.album-actions button[aria-expanded]')!.click();
    await settle();

    expect(call).toHaveBeenCalledWith('list_library_entity_tracks', expect.objectContaining({
      id: second.id, familyListingId: null, savedOnly: true, sort: 'sourceOrder',
    }));
    expect(call.mock.calls.some(([command, args]) => command === 'list_library_entity_tracks' && args?.id === first.id)).toBe(false);
    expect(card.querySelector('.expanded-tracks')?.textContent).toContain(song.title);
    expect(card.querySelector('.album-card-meta')?.textContent).toContain('1 of 12 tracks saved');
    card.querySelector<HTMLButtonElement>('[aria-label="Play saved tracks for Shared Album"]')!.click();
    await settle();
    expect(props.onPlay).toHaveBeenCalledWith(song, [song], 0);
  });

  it('groups exact artist names as separate source profiles and leaves unstructured collaborations intact', async () => {
    const metadataProfile: LibraryEntity = { ...artist, id: 'artist:metadata:["gillian welch"]', name: 'Gillian Welch', provider: null, providerId: null, explicitlySaved: false, trackCount: 14, albumCount: 0 };
    const unresolvedDiscogs: LibraryEntity = { ...artist, id: 'artist:ref:discogs:0', name: 'Gillian Welch', provider: 'discogs', providerId: '0', explicitlySaved: false, trackCount: 16, albumCount: 1 };
    const catalogProfile: LibraryEntity = { ...artist, id: 'artist:ref:musicbrainz:canonical', name: 'Gillian Welch', provider: 'discogs', providerId: '255403', aliases: ['artist:ref:musicbrainz:canonical', 'artist:ref:discogs:255403'], explicitlySaved: false, trackCount: 48, albumCount: 4 };
    const jellyfinProfile: LibraryEntity = { ...artist, id: 'artist:ref:jellyfin:scoped-jellyfin-id', name: 'Gillian Welch', provider: 'jellyfin', providerId: 'scoped-jellyfin-id', explicitlySaved: false, trackCount: 11, albumCount: 1 };
    const subsonicProfile: LibraryEntity = { ...jellyfinProfile, id: 'artist:ref:subsonic:scoped-subsonic-id', provider: 'subsonic', providerId: 'scoped-subsonic-id' };
    const rawCollaboration: LibraryEntity = { ...artist, id: 'artist:metadata:["gillian welch & david rawlings"]', name: 'Gillian Welch & David Rawlings', provider: null, providerId: null, explicitlySaved: false, trackCount: 1, albumCount: 0 };
    const creditedDuet: LibraryEntity = { ...artist, id: 'artist:metadata:["gillian welch, alison krauss"]', name: 'Gillian Welch, Alison Krauss', provider: null, providerId: null, explicitlySaved: false, trackCount: 1, albumCount: 0 };
    const call = vi.fn(async () => ({ items: [metadataProfile, unresolvedDiscogs, catalogProfile, jellyfinProfile, subsonicProfile, rawCollaboration, creditedDuet], total: 7 }));
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists' }, call }); await settle();
    expect(target.querySelectorAll('.artist-family')).toHaveLength(1);
    expect(target.querySelectorAll('.entity-card')).toHaveLength(3);
    const family = target.querySelector<HTMLElement>('.artist-family')!;
    expect(family.textContent).toContain('5 profiles');
    expect(family.textContent).toContain('4 sources');
    const profiles = family.querySelectorAll<HTMLButtonElement>('.version-choice');
    expect(profiles).toHaveLength(5);
    expect(profiles[0].textContent).toContain('Local library');
    expect(profiles[0].textContent).toContain('14 saved tracks');
    expect(profiles[1].textContent).toContain('identity unresolved');
    expect(profiles[2].textContent).toContain('4 albums');
    expect(profiles[3].getAttribute('aria-label')).toBe('Open Gillian Welch, Jellyfin, 11 tracks, 1 album');
    expect(profiles[4].getAttribute('aria-label')).toContain('Subsonic');
    expect(family.innerHTML).not.toContain('scoped-jellyfin-id');
    expect(family.innerHTML).not.toContain('scoped-subsonic-id');
    profiles[3].click();
    expect(props.onNavigate).toHaveBeenCalledWith(expect.objectContaining({ entity: jellyfinProfile }));
    expect(props.onNavigate.mock.calls[0][0].entity.id).toBe(jellyfinProfile.id);
    const separateCards = [...target.querySelectorAll('.entity-card')].filter(card => !card.classList.contains('artist-family'));
    expect(separateCards.some(card => card.textContent?.includes('Gillian Welch & David Rawlings'))).toBe(true);
    expect(separateCards.some(card => card.textContent?.includes('Gillian Welch, Alison Krauss'))).toBe(true);
  });

  it.each(['jellyfin', 'subsonic'])('loads the validated %s cover into the album hero through a track from the album', async (provider) => {
    const account = 'a'.repeat(64);
    const album = { ...albumVersion(`album:ref:${provider}:${account}.Y292ZXI`, 'Server Album', 'Artist', provider, '2021'), trackCount: 1 };
    const track = { ...saved, id: `${provider}:${account}.track`, provider, providerId: `${account}.track`, album: album.name, provenance: { serverAlbumId: 'cover' } };
    const cover = 'data:image/png;base64,iVBORw0KGgo=';
    const commandName = `get_${provider}_track_artwork`;
    const call = vi.fn(async (command: string) => command === commandName ? cover : { tracks: [track], total: 1 });
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: album }, call });
    await vi.waitFor(() => expect(target.querySelector('[aria-label="Album overview"] .portrait img')?.getAttribute('src')).toBe(cover));
    expect(call).toHaveBeenCalledWith(commandName, { trackId: track.id });
  });

  it('lazily loads the exact Subsonic artist banner and the server version of a grouped album', async () => {
    const account = 'b'.repeat(64);
    const provider = 'subsonic';
    const artistProviderId = `${account}.YXJ0aXN0`;
    const albumProviderId = `${account}.YWxidW0`;
    const artistEntry: LibraryEntity = { ...artist, provider, providerId: artistProviderId, id: `artist:ref:${provider}:${artistProviderId}` };
    const serverAlbum: LibraryEntity = { ...albumVersion(`album:ref:${provider}:${albumProviderId}`, 'Fixture Album', artistEntry.name, provider, '2021'), providerId: albumProviderId, artworkUrl: 'https://img.test/dead.jpg' };
    const otherVersion = albumVersion('album:musicbrainz:fixture', serverAlbum.name, serverAlbum.artist, 'musicbrainz', '2021');
    const track: Track = { ...saved, provider, providerId: `${account}.track`, id: `${provider}:${account}.track`, album: serverAlbum.name, albumArtist: artistEntry.name, provenance: { serverArtistId: 'artist', serverAlbumId: 'album' } };
    const unrelated: Track = { ...track, providerId: `${account}.unrelated`, id: `${provider}:${account}.unrelated`, albumArtist: 'Different album artist' };
    const cover = 'data:image/png;base64,iVBORw0KGgo=';
    const intersects: (() => void)[] = [];
    vi.stubGlobal('IntersectionObserver', class {
      constructor(callback: IntersectionObserverCallback) {
        intersects.push(() => callback([{ isIntersecting: true } as IntersectionObserverEntry], this as unknown as IntersectionObserver));
      }
      observe() {}
      disconnect() {}
    });
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === 'list_library_entities') return { items: [otherVersion, serverAlbum], total: 2 };
      if (command === 'list_library_entity_tracks') return { tracks: args?.id === artistEntry.id ? [unrelated, track] : [track], total: 1 };
      if (command === 'get_subsonic_track_artwork' && args?.trackId === track.id) return cover;
      return null;
    });
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artistEntry }, call });
    await settle();
    expect(target.querySelector('.album-family')).not.toBeNull();
    target.querySelector('.album-family .card-art img')!.dispatchEvent(new Event('error'));
    await settle();
    expect(call.mock.calls.some(([command]) => command === 'list_library_entity_tracks')).toBe(false);
    for (const enter of intersects) enter();
    await vi.waitFor(() => {
      expect(target.querySelector('header .portrait img')?.getAttribute('src')).toBe(cover);
      expect(target.querySelector('.album-family .card-art img')?.getAttribute('src')).toBe(cover);
    });
    expect(call).toHaveBeenCalledWith('list_library_entity_tracks', expect.objectContaining({ id: artistEntry.id, limit: 8 }));
    expect(call).toHaveBeenCalledWith('list_library_entity_tracks', expect.objectContaining({ id: serverAlbum.id, limit: 1 }));
    expect(call).not.toHaveBeenCalledWith('get_subsonic_track_artwork', { trackId: unrelated.id });
  });

  it('sends explicit source, year, and sort filters to the album query', async () => {
    const call = vi.fn(async () => ({ items: [], total: 0 }));
    const { target } = render({ showCatalogProviderFilter: true, browserState: { ...initialLibraryBrowserState(), tab: 'albums', entitySource: '__saved__', entityAddedFrom: 'musicbrainz', entityYear: '1998', entitySort: 'year' }, call }); await settle();
    expect(target.querySelector('[aria-label="Added from"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Filter albums by year"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Sort by"] [data-sort="year"][aria-checked="true"]')).not.toBeNull();
    expect(call).toHaveBeenLastCalledWith('list_library_entities', expect.objectContaining({ source: '__saved__', addedFrom: 'musicbrainz', year: '1998', sort: 'year', descending: false }));
  });

  it('offers only the local library when no media server is configured', async () => {
    const call = vi.fn(async () => ({ items: [], total: 0 }));
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entitySource: 'musicbrainz' }, call });
    await settle();
    expect(target.querySelector('.library-source-inline')?.textContent?.trim()).toBe('Local library');
    expect(target.querySelectorAll('.library-source-inline button[aria-pressed]')).toHaveLength(1);
    expect(call).toHaveBeenCalledWith('list_library_entities', expect.objectContaining({ source: null }));
  });

  it('plays only returned saved tracks and never requests a provider catalog', async () => {
    const call = vi.fn(async (_command: string, _args?: Record<string, unknown>) => ({ tracks: [saved], total: 1 }));
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist, section: 'tracks' }, call });
    await settle();
    target.querySelector<HTMLButtonElement>('.collection-play')!.click();
    await settle();
    expect(props.onPlay).toHaveBeenCalledWith(saved, [saved], 0);
    expect(call.mock.calls.every(([command]) => command === 'list_library_entity_tracks')).toBe(true);
  });

  it('plays all saved tracks from the artist header while its albums are listed', async () => {
    const call = vi.fn(async (command: string) => command === 'list_library_entity_tracks' ? { tracks: [saved], total: 1 } : { items: [], total: 0 });
    const browserState = { ...initialLibraryBrowserState(), tab: 'artists' as const, entity: { ...artist, trackCount: 1 }, section: 'albums' as const, query: 'unrelated album' };
    const { target, props } = render({ browserState, call }); await settle();
    target.querySelector<HTMLButtonElement>('.entity-header .collection-play')!.click();
    await settle();
    expect(props.onPlay).toHaveBeenCalledWith(saved, [saved], 0);
    expect(call).toHaveBeenCalledWith('list_library_entity_tracks', expect.objectContaining({ id: artist.id, query: '' }));
  });

  it('loads every matching page before queueing all saved tracks', async () => {
    const all = Array.from({ length: 401 }, (_, index): Track => ({ ...saved, id: `fixture:saved-${index}`, providerId: `saved-${index}`, title: `Saved song ${index}` }));
    const call = vi.fn(async (_command: string, args?: Record<string, unknown>) => {
      const offset = Number(args?.offset ?? 0);
      return { tracks: all.slice(offset, offset + 200), total: all.length };
    });
    const browserState = { ...initialLibraryBrowserState(), tab: 'artists' as const, entity: artist, section: 'tracks' as const, query: 'rita', sort: 'title', descending: true, availability: 'local', minDuration: '60', maxDuration: '300' };
    const { target, props } = render({ browserState, call }); await settle();
    expect(target.textContent).toContain('200 of 401 saved tracks loaded');
    [...target.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === 'Queue saved tracks')!.click();
    await settle();
    expect(props.onQueue).toHaveBeenCalledWith(all, 'append');
    expect(target.textContent).toContain('200 of 401 saved tracks loaded');
    expect([...target.querySelectorAll<HTMLButtonElement>('button')].some(button => button.textContent === 'Load more')).toBe(true);
    const actionPages = call.mock.calls.filter(([, args]) => args?.query === 'rita').slice(1);
    expect(actionPages.map(([, args]) => args?.offset)).toEqual([0, 200, 400]);
    expect(actionPages.every(([, args]) => args?.sort === 'title' && args?.descending === true && args?.availability === 'local' && args?.minDuration === 60 && args?.maxDuration === 300)).toBe(true);
  });

  it('plays every matching track across the 200-row page boundary', async () => {
    const all = Array.from({ length: 401 }, (_, index): Track => ({ ...saved, id: `fixture:play-${index}`, providerId: `play-${index}`, title: `Saved song ${index}` }));
    const call = vi.fn(async (_command: string, args?: Record<string, unknown>) => {
      const offset = Number(args?.offset ?? 0);
      return { tracks: all.slice(offset, offset + 200), total: all.length };
    });
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist, section: 'tracks' }, call }); await settle();
    target.querySelector<HTMLButtonElement>('.collection-play')!.click(); await settle();
    expect(props.onPlay).toHaveBeenCalledWith(all[0], all, 0);
  });

  it('cancels the action instead of queueing a partial oversized result', async () => {
    const tracks = Array.from({ length: 200 }, (_, index): Track => ({ ...saved, id: `fixture:large-${index}`, providerId: `large-${index}` }));
    const call = vi.fn(async () => ({ tracks, total: 10001 }));
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist, section: 'tracks' }, call }); await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>('button')];
    buttons.find(button => button.textContent === 'Queue saved tracks')!.click(); await settle();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain('up to 10,000 matching tracks');
    expect(props.onQueue).not.toHaveBeenCalled();
  });

  it('cancels an in-flight all-tracks action when the library refreshes', async () => {
    let finishAction!: (page: { tracks: Track[]; total: number }) => void;
    let callCount = 0;
    const call = vi.fn(async () => {
      callCount++;
      if (callCount === 2) return await new Promise<{ tracks: Track[]; total: number }>(resolve => { finishAction = resolve; });
      return { tracks: [saved], total: 1 };
    });
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist, section: 'tracks' }, call }); await settle();
    [...target.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === 'Queue saved tracks')!.click();
    await settle();
    expect(callCount).toBe(2);
    window.dispatchEvent(new Event('library-changed')); await settle();
    finishAction({ tracks: [saved], total: 1 }); await settle();
    expect(props.onQueue).not.toHaveBeenCalled();
  });

  it('uses compact playlist rows for artist-scoped saved tracks without reorder controls', async () => {
    const call = vi.fn(async () => ({ tracks: [saved], total: 1 }));
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist, section: 'tracks' }, call, playingTrack: saved, bufferingTrackId: saved.id, playbackFailed: true });
    await settle();
    expect(target.querySelector('.track-list-viewport.playlist .shared-track-list')).not.toBeNull();
    const row = target.querySelector('.shared-track-list li[data-track-index]')!;
    expect(row.querySelector('.position-slot .track-position')?.textContent).toBe('1');
    expect(row.querySelector('.artwork')).not.toBeNull();
    expect(row.querySelector('.track-title')?.textContent).toContain('Saved song');
    expect(row.querySelector('.row-actions .more-trigger')).not.toBeNull();
    expect(row.classList.contains('failed')).toBe(true);
    expect(target.querySelectorAll('.playlist-reorder-handle, .playlist-move')).toHaveLength(0);
  });

  it('uses the same compact positions and actions for saved album tracklists', async () => {
    const album = { ...artist, id: 'album:ref:spotify:album', kind: 'album' as const, name: 'Album title' };
    const second: Track = { ...saved, id: 'fixture:saved-two', providerId: 'saved-two', title: 'Second song' };
    const call = vi.fn(async () => ({ tracks: [saved, second], total: 2 }));
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: album }, call }); await settle();
    const list = target.querySelector('.track-list-viewport.playlist .shared-track-list')!;
    expect([...list.querySelectorAll('.position-slot .track-position')].map(node => node.textContent)).toEqual(['1', '2']);
    expect(list.querySelectorAll('.artwork')).toHaveLength(2);
    expect(list.querySelectorAll('.track-title')).toHaveLength(2);
    expect(list.querySelectorAll('.row-actions .more-trigger')).toHaveLength(2);
    expect(target.querySelectorAll('.playlist-reorder-handle, .playlist-move')).toHaveLength(0);
  });

  it('keeps a partial saved album detail actionable through the canonical unfiltered saved scope', async () => {
    const album: LibraryEntity = { ...albumVersion('album:ref:spotify:partial', 'Borrowed Light', 'Nora Vale', 'spotify', '2008'), trackCount: 2, totalTracks: 5 };
    const second: Track = { ...saved, id: 'fixture:saved-two', providerId: 'saved-two', title: 'Second saved song' };
    const call = vi.fn(async (_command: string, args?: Record<string, unknown>) => args?.query === 'missing'
      ? { tracks: [] as Track[], total: 0 }
      : { tracks: [saved, second], total: 2 });
    const onDownloadAlbum = vi.fn();
    const browserState = { ...initialLibraryBrowserState(), tab: 'albums' as const, entity: album, query: 'missing', sort: 'title', descending: true, availability: 'local', minDuration: '60', maxDuration: '300' };
    const { target } = render({ browserState, call, onDownloadAlbum }); await settle();

    expect(target.querySelector('.album-detail h1')?.textContent).toBe('Borrowed Light');
    expect(target.querySelector('.album-detail .artists')?.textContent).toBe('Nora Vale');
    expect(target.textContent).toContain('2 of 5 catalog tracks saved');
    expect(target.querySelector('.collection-play')?.getAttribute('title')).toBe('Play saved tracks');
    target.querySelector<HTMLButtonElement>('[aria-label="More album actions for Borrowed Light"]')!.click(); await settle();
    expect(document.querySelector('dialog.album-menu')?.textContent).toContain('Queue saved tracks');
    expect(document.querySelector('dialog.album-menu')?.textContent).not.toContain('Album loudness needs the complete album track list');
    document.querySelector<HTMLButtonElement>('dialog.album-menu [aria-label^="Close"]')?.click(); await settle();
    expect(target.textContent).toContain('No saved tracks match this filter');
    target.querySelector<HTMLElement>('[aria-label="About saved album tracks"]')!.click();
    expect(target.querySelector('.info-popover[open]')?.textContent).toContain('Album loudness needs every track of the album');
    expect([...target.querySelectorAll<HTMLButtonElement>('button')].some(button => button.textContent?.includes('Measure the whole album now') && !button.disabled)).toBe(false);

    target.querySelector<HTMLButtonElement>('[aria-label="More album actions for Borrowed Light"]')!.click(); await settle();
    document.querySelector<HTMLButtonElement>('dialog.album-menu [data-action="download"]')!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledWith([saved, second]);
    const actionRead = call.mock.calls.find(([, args]) => args?.query === '');
    expect(actionRead?.[1]).toMatchObject({ sort: 'sourceOrder', descending: false, availability: 'all', minDuration: null, maxDuration: null });
    expect(call.mock.calls.some(([, args]) => args?.query === 'missing' && args?.sort === 'title')).toBe(true);
  });

  it('omits manual measurement even for a nominally complete album', async () => {
    const album: LibraryEntity = { ...albumVersion('album:ref:spotify:stale-complete', 'False Promise', 'Nora Vale', 'spotify', '2008'), trackCount: 3, totalTracks: 3 };
    const second: Track = { ...saved, id: 'fixture:saved-two', providerId: 'saved-two', title: 'Second saved song' };
    const call = vi.fn(async () => ({ tracks: [saved, second], total: 2 }));
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: album }, call }); await settle();
    expect(target.querySelector('.album-detail')?.textContent).toContain('3 saved tracks');
    expect(target.querySelector('.album-detail')?.textContent).not.toContain('3 of 3 catalog tracks saved');
    target.querySelector<HTMLElement>('[aria-label="More album actions for False Promise"]')!.click(); await settle();
    expect(call).not.toHaveBeenCalledWith('measure_album_loudness', expect.anything());
    expect(document.querySelector('dialog.album-menu [data-action="analyze"]')).toBeNull();
  });

  it('scopes albums to the selected artist and preserves browse as an explicit action', async () => {
    const call = vi.fn(async (_command: string, _args?: Record<string, unknown>) => ({ items: [], total: 0 }));
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist }, call });
    await settle();
    expect(call).toHaveBeenCalledWith('list_library_entities', expect.objectContaining({ kind: 'album', artistId: artist.id }));
    expect(props.onBrowse).not.toHaveBeenCalled();
    [...target.querySelectorAll<HTMLButtonElement>('button')].find(b => b.textContent === 'Browse catalog')!.click();
    expect(props.onBrowse).toHaveBeenCalledWith(artist);
  });

  it('moves the album header links into the ••• menu on a small phone', async () => {
    viewport.phone = viewport.small = true;
    const album = albumVersion('album:ref:local:one', 'Field recordings', 'Field Ensemble', 'fixture', '2020');
    const call = vi.fn(async () => ({ tracks: [saved], total: 1 }));
    const { target, props } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: album }, call }); await settle();
    const rows = () => [...document.querySelectorAll<HTMLButtonElement>('dialog button.sheet-row')];
    expect(target.querySelector('.album-header-links')).toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="More album actions for Field recordings"]')!.click(); await settle();
    expect(rows().some(row => row.textContent === 'Match local files')).toBe(true);
    rows().find(row => row.textContent === 'Browse catalog')!.click(); await settle();
    expect(props.onBrowse).toHaveBeenCalledOnce();
    expect(document.querySelector('dialog button.sheet-row')).toBeNull();
  });

  it('leads a phone’s artist and album menus with Browse catalog', async () => {
    viewport.phone = true;
    const rows = () => [...document.querySelectorAll<HTMLButtonElement>('dialog button.sheet-row')];
    const call = vi.fn(async () => ({ items: [], total: 0 }));
    const header = render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: artist }, call }); await settle();
    expect([...header.target.querySelectorAll('.artist-banner .artist-actions button')].map(button => button.getAttribute('aria-label'))).toEqual(['Play Artist', 'More actions for Artist']);
    header.target.querySelector<HTMLButtonElement>('[aria-label="More actions for Artist"]')!.click(); await settle();
    expect(rows()[0]!.textContent).toBe('Browse catalog');
    clearRendered();
    const album = { ...albumVersion('album:ref:local:one', 'Field recordings', 'Field Ensemble', 'fixture', '2020'), explicitlySaved: false };
    const { target } = render({ browserState: { ...initialLibraryBrowserState(), tab: 'albums', entity: album }, call: vi.fn(async () => ({ tracks: [saved], total: 1 })) }); await settle();
    expect(target.querySelector('.album-track-scope')).toBeNull();
    expect(target.querySelector('.release-meta')?.textContent).toMatch(/\d+ (saved )?tracks?/);
    target.querySelector<HTMLButtonElement>('[aria-label="More album actions for Field recordings"]')!.click(); await settle();
    expect(rows()[0]!.textContent).toBe('Browse catalog');
    expect(document.querySelector('dialog')!.textContent).toContain('Album actions include all saved tracks');
  });

  it('shows a retryable error when loading saved music fails', async () => {
    const call = vi.fn().mockRejectedValueOnce(new Error('Database unavailable')).mockResolvedValue({ items: [artist], total: 1 });
    const { target } = render({ call }); await settle();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain('Database unavailable');
    [...target.querySelectorAll<HTMLButtonElement>('button')].find(b => b.textContent === 'Retry')!.click(); await settle();
    expect(target.querySelector('.entity-card')?.textContent).toContain('Artist');
  });

  it('saves an artist without saving any tracks, then removes only its explicit save', async () => {
    const call = vi.fn(async (_command: string, _args?: Record<string, unknown>) => ({ items: [], total: 0 }));
    const target = document.createElement('div'); document.body.append(target);
    const instance = mount(SaveArtistButton, { target, props: { name: 'Artist', provider: 'spotify', providerId: 'one', call: call as never } });
    destroy = () => unmount(instance); await settle();
    target.querySelector<HTMLButtonElement>('button')!.click(); await settle();
    expect(call).toHaveBeenCalledWith('save_library_artist', expect.objectContaining({ entry: expect.objectContaining({ name: 'Artist', providerId: 'one' }) }));
    expect(target.querySelector('button')?.textContent).toBe('Remove from Library');
    target.querySelector<HTMLButtonElement>('button')!.click(); await settle();
    expect(call).toHaveBeenCalledWith('remove_library_entity_save', { id: artist.id });
    expect(call.mock.calls.some(([command]) => command === 'save_library_tracks')).toBe(false);
  });

  it('never writes a partial or unknown album tracklist', async () => {
    const call = vi.fn();
    const album = { ...artist, kind: 'album' as const };
    await expect(saveCompleteLibraryAlbum(call, album, [saved], 2)).rejects.toThrow('complete album');
    await expect(saveCompleteLibraryAlbum(call, album, [saved], null)).rejects.toThrow('complete album');
    expect(call).not.toHaveBeenCalled();
    await saveCompleteLibraryAlbum(call, album, [saved], 1);
    expect(call).toHaveBeenCalledWith('save_library_album', { entry: { ...album, totalTracks: 1 }, tracks: [saved], expectedCount: 1 });
  });

  it('accepts verified complete releases with no card count and rejects partial release evidence', () => {
    const complete={...saved,provenance:{libraryAlbumSnapshot:{complete:true,total:1}}};
    expect(completeLibraryAlbumTrackCount([complete],null)).toBe(1);
    expect(completeLibraryAlbumTrackCount([complete],12)).toBe(1);
    expect(completeLibraryAlbumTrackCount([{...saved,provenance:{libraryAlbumSnapshot:{complete:false,total:2}}}],1)).toBeNull();
    expect(completeLibraryAlbumTrackCount([complete,saved],2)).toBeNull();
  });

  it('recognizes an artist saved through another provider without relying on its display name', async () => {
    const call=vi.fn(async()=>({ ...artist,id:'artist:ref:musicbrainz:canonical',name:'Different catalog spelling',aliases:[artist.id,'artist:ref:musicbrainz:canonical'] }));
    const target=document.createElement('div');document.body.append(target);
    const instance=mount(SaveArtistButton,{target,props:{name:'Spotify spelling',provider:'spotify',providerId:'one',call:call as never}});
    destroy=()=>unmount(instance);await settle();
    expect(call).toHaveBeenCalledWith('get_library_entity',{id:artist.id});
    expect(target.querySelector('button')?.textContent).toBe('Remove from Library');
  });

  it('does not let an older saved-status lookup overwrite a completed save', async () => {
    let finishLookup!: (value:null)=>void;
    const pending=new Promise<null>(resolve=>{finishLookup=resolve;});
    const call=vi.fn(async(command:string)=>command==='get_library_entity' ? pending : undefined);
    const target=document.createElement('div');document.body.append(target);
    const instance=mount(SaveArtistButton,{target,props:{name:'Artist',provider:'spotify',providerId:'one',call:call as never}});
    destroy=()=>unmount(instance);await settle();
    target.querySelector<HTMLButtonElement>('button')!.click();await settle();
    finishLookup(null);await settle();
    expect(target.querySelector('button')?.textContent).toBe('Remove from Library');
  });
});

describe('library card permissions', () => {
  it.each(['host', 'online', 'offline', 'read', 'control'])('uses the shared artist and album actions and covers for %s', async role => {
    const { webDevice } = await import('./lib/web-device.svelte');
    const paired = role === 'read' || role === 'control';
    const host = role === 'host' || paired, search = role !== 'offline';
    viewport.phone = viewport.small = true;
    const cover = 'https://example.test/cover.jpg';
    const song = { ...saved, artworkUrl: cover };
    const profile = { ...artist, id: host ? artist.id : 'guest-artist:' + role, providerId: host ? artist.providerId : null, artworkUrl: host ? cover : null, explicitlySaved: false };
    const album = { ...albumVersion(host ? 'album:one' : 'guest-album:' + role, 'Test Album', artist.name, 'spotify', '2020'), providerId: null, artworkUrl: host ? cover : null };
    if (paired) {
      const { HttpTransport } = await import('./lib/http-transport');
      const http = new HttpTransport({});
      http.setVisibleTools(['resolve_track_album', 'list_library_entity_tracks', ...(role === 'control' ? ['append_playlist_entries', 'download_on_server'] : [])]);
      webDevice.active = { guest: false, http, player: {} as never };
    } else if (!host) {
      webDevice.active = { guest: true } as never;
      webDevice.me = { kind: 'guest', permissions: { library: { mode: 'all' }, searchOnline: search, browserPlaylists: search, saveToDevice: search, editPlaylists: { mode: 'none' } } } as never;
    }
    try {
      const page = { hostTools: host };
      const call = vi.fn(async (command: string, args: { kind?: string }) => command === 'list_library_entities'
        ? { items: [args.kind === 'artist' ? profile : album], total: 1 } : { tracks: [song], total: 1 });
      const options = { page, call, onOpenAlbumArtist: vi.fn(), onAddAlbumToPlaylist: vi.fn(), onDownloadAlbum: vi.fn() };
      const buttons = () => [...document.querySelectorAll<HTMLButtonElement>('dialog button')];
      const button = (name: string) => buttons().find(b => b.textContent?.trim() === name);
      for (const entity of [null, profile, album]) {
        const { target, props } = render({ ...options, browserState: { ...initialLibraryBrowserState(), tab: 'artists', artistLayout: paired ? 'list' : 'grid', entity } });
        await settle(); await settle();
        if (entity === album) {
          target.querySelector<HTMLButtonElement>('[aria-label="More album actions for Test Album"]')!.click(); await settle();
          const browse = button(host ? 'Browse catalog' : 'Find complete album');
          expect(Boolean(browse)).toBe(search);
          browse?.click(); await settle();
          if (search) expect(props.onBrowse).toHaveBeenCalled();
        } else {
          if (entity) {
            expect(target.querySelector('.artist-banner img')?.getAttribute('src')).toBe(cover);
            if (search) {
              target.querySelector<HTMLButtonElement>('.artist-banner [aria-label="More actions for Artist"]')!.click(); await settle();
              button('Browse catalog')!.click(); await settle();
              expect(props.onBrowse).toHaveBeenCalledWith(profile);
            }
          }
          expect(target.querySelector('.entity-card img')?.getAttribute('src')).toBe(cover);
          target.querySelector<HTMLButtonElement>('.entity-card [aria-haspopup="dialog"]')!.click(); await settle();
          for (const label of ['Play', 'Shuffle', 'Play next', 'Add to queue']) expect(button(label), label).toBeDefined();
          expect(Boolean(button('Browse catalog'))).toBe(search);
          expect(Boolean(button('Add to playlist…'))).toBe(search && role !== 'read');
          expect(buttons().some(b => b.textContent?.includes('Download'))).toBe(search && role !== 'read');
          if (entity) expect(button('Go to artist')).toBeDefined();
          button('Play next')!.click(); await settle();
          expect(props.onQueue).toHaveBeenCalledWith([song], 'next');
        }
        clearRendered();
      }
    } finally { webDevice.active = null; webDevice.me = null; }
  });
});

it("gives a saved MusicBrainz artist a Concerts tab, one row on a phone, and returns to it from a concert", async () => {
  const mbid = '7a1c9d52-2222-4bbb-8bbb-000000000002';
  const saved: LibraryEntity = { ...artist, id: `artist:ref:musicbrainz:${mbid}`, provider: 'musicbrainz', providerId: mbid };
  const concerts = await import('./lib/live-concerts');
  const show = { id: 's', date: '1977-05-08', venue: null, sourceCount: 1, url: 'https://relisten.net/a/1977/05/08' };
  vi.spyOn(concerts, 'liveConcertCall').mockImplementation((async () => ({ provider: 'relisten', shows: [show], years: [], songs: [], venues: [], coverage: 'catalog', truncated: false, nextCursor: null, nextOffset: null })) as never);
  const call = vi.fn(async (command: string) => command === 'search_live_artists'
    ? { artists: [{ id: 'a', name: 'Artist', slug: 'a', musicbrainzId: mbid, url: 'https://relisten.net/a' }] }
    : { items: [], tracks: [], total: 0 });
  const onOpenConcerts = vi.fn();
  viewport.phone = true;
  const open = () => render({ browserState: { ...initialLibraryBrowserState(), tab: 'artists', entity: saved }, call, onOpenConcerts }).target;
  try {
    let target = open();
    const tab = () => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Library artist sections"] button')].find(button => button.textContent?.trim() === 'Concerts');
    await vi.waitFor(() => expect(tab()).toBeDefined());
    tab()!.click();
    await vi.waitFor(() => expect(target.querySelector('.concert-view.embedded .concert-row')).not.toBeNull(), { timeout: 10_000 });
    expect(target.querySelector('.concert-view [role="tablist"]')).toBeNull();
    expect(target.querySelector('.concert-view [data-testid="list-header"] .embedded-page')).not.toBeNull();
    target.querySelector<HTMLButtonElement>('.concert-row button.phone-row-main')!.click();
    expect(onOpenConcerts).toHaveBeenCalledWith(expect.objectContaining({ show: expect.objectContaining({ date: '1977-05-08' }) }));
    clearRendered();
    target = open();
    await vi.waitFor(() => expect(target.querySelector('.concert-view.embedded .concert-row')).not.toBeNull(), { timeout: 10_000 });
  } finally { vi.restoreAllMocks(); }
});
