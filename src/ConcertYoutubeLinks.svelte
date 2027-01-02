<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { concertYoutubeArgs, concertYoutubeLinks, concertYoutubeReader, type ConcertYoutubeRead, type ConcertYoutubeState } from "./lib/concert-youtube";
  import { liveDuration, MAX_LIVE_QUERY_LENGTH } from "./lib/live-concerts";

  let { artist, date, initialSong = "", trackTitles = [], venue, city, sameDay, playedSwapped, initialState, onStateChange, request = concertYoutubeReader() }: {
    artist: string;
    date: string;
    initialSong?: string;
    trackTitles?: string[];
    venue?: string;
    city?: string;
    sameDay?: number;
    /** For a date that reads two ways: whether the artist also played on the other reading. */
    playedSwapped?: () => Promise<boolean | undefined>;
    initialState?: ConcertYoutubeState;
    onStateChange?: (state: ConcertYoutubeState) => void;
    request?: ConcertYoutubeRead;
  } = $props();

  const inputId = $props.id();
  let resultsState = $state.raw<ConcertYoutubeState>(untrack(() => initialState ?? empty(initialSong)));
  let { song, results, checked } = $derived(resultsState);
  let busy = $state(false);
  let status = $state(untrack(() => initialState?.complete && !initialState.results.length
    ? "No concert videos matched in the available results." : ""));
  let controller: AbortController | null = null;

  function empty(song: string): ConcertYoutubeState {
    return { song, results: [], checked: [], complete: false };
  }

  function save(next: ConcertYoutubeState) {
    resultsState = next;
    onStateChange?.(next);
  }

  function reset(song: string) {
    controller?.abort();
    controller = null;
    busy = false;
    status = "";
    save(empty(song));
  }

  onDestroy(() => controller?.abort());

  async function search(id?: string) {
    const context = { artist, date, song: song.trim(), venue, city, sameDay, swappedListed: undefined as boolean | undefined, setlist: trackTitles };
    if (!context.song || Array.from(context.song).length > MAX_LIVE_QUERY_LENGTH || busy) return;
    if (id && (checked.includes(id) || !results.some(link => link.id === id && !link.marks.length))) return;
    const args = concertYoutubeArgs(context, id);
    if (!args) return;
    if (id === undefined) reset(song);
    const active = controller = new AbortController();
    busy = true;
    status = id ? "Checking the selected video for published timestamps…" : "Searching YouTube…";
    try {
      // Unknown stays unknown: a numeric date then proves nothing.
      context.swappedListed = await playedSwapped?.().catch(() => undefined);
      if (active.signal.aborted) return;
      const response = await request(args, active.signal);
      if (active.signal.aborted) return;
      const links = concertYoutubeLinks(response, context, id);
      const incomplete = typeof response === "object" && response !== null && "warnings" in response &&
        Array.isArray(response.warnings) && response.warnings.length > 0;
      if (incomplete && !links.length) {
        status = "YouTube returned incomplete results. Try again.";
        return;
      }
      if (id) {
        const match = links.find(link => link.id === id && (link.marks.length || link.certain));
        save({
          ...resultsState,
          checked: [...checked, id],
          results: match ? results.map(link => link.id === id ? match : link) : results,
        });
        status = match?.marks.length ? "Published timestamp found." : "No matching timestamp in the available video metadata.";
      } else {
        save({ ...resultsState, results: links, complete: !incomplete });
        status = incomplete ? "Some YouTube results are unavailable." :
          links.length ? "" : "No concert videos matched in the available results.";
      }
    } catch {
      if (!active.signal.aborted) status = "YouTube metadata is unavailable. Try again.";
    } finally {
      if (controller === active) {
        controller = null;
        busy = false;
      }
    }
  }
</script>

<section aria-labelledby={`${inputId}-heading`}>
  <h2 id={`${inputId}-heading`}>Concert song on YouTube</h2>
  <form onsubmit={(event) => { event.preventDefault(); void search(); }}>
    <label>Song title
      <input value={song} list={trackTitles.length ? `${inputId}-songs` : undefined} maxlength={MAX_LIVE_QUERY_LENGTH}
        oninput={(event) => reset(event.currentTarget.value)} />
    </label>
    <button type="submit" disabled={!song.trim() || busy}>Find on YouTube</button>
  </form>
  {#if trackTitles.length}
    <datalist id={`${inputId}-songs`}>
      {#each trackTitles as title}<option value={title}></option>{/each}
    </datalist>
  {/if}
  {#if status}<p role="status">{status}</p>{/if}
  {#if results.length}
    <ul>
      {#each results as result (result.id)}
        <li>
          <strong>{result.title}</strong>
          {#if result.marks.length}
            {#each result.marks as mark (mark.seconds)}
              <a href={`${result.url}&t=${mark.seconds}s`} target="_blank" rel="noopener noreferrer">
                {mark.kind === "chapter" ? "Chapter" : "Published timestamp"} · {liveDuration(mark.seconds)} ↗
              </a>
            {/each}
          {:else}
            <a href={result.url} target="_blank" rel="noopener noreferrer">{result.certain ? "Concert video" : "Possible concert video"} ↗</a>
            <span>No verified timestamp</span>
            {#if !checked.includes(result.id)}
              <button type="button" disabled={busy} onclick={() => void search(result.id)}>Check for a timestamp</button>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  section { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; min-width: 0; border-top: 1px solid var(--line); padding-top: 12px; overflow-wrap: anywhere; }
  h2, p, ul { margin: 0; }
  h2 { font-size: 1rem; }
  p, label, span { color: var(--muted); font-size: .85rem; }
  form { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 8px; width: min(100%, 35rem); }
  label { display: grid; grid-template-columns: minmax(0, 1fr); flex: 1 1 12rem; min-width: 0; gap: 6px; margin: 0; }
  input { width: 100%; min-width: 0; box-sizing: border-box; border: 1px solid var(--line); border-radius: var(--preset-corner, 6px); background: var(--raised); color: var(--text); padding: 7px 10px; font: inherit; font-size: var(--concert-field-size, inherit); }
  button, input { min-height: var(--concert-control-height, 34px); }
  button { max-width: 100%; white-space: normal; }
  ul { list-style: none; padding: 0; }
  li { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; padding: 7px 0; border-top: 1px solid var(--line); }
  strong { flex-basis: 100%; }
  a { display: inline-flex; align-items: center; min-width: 0; max-width: 100%; min-height: var(--concert-control-height, 24px); color: var(--text); text-underline-offset: .18em; }
</style>
