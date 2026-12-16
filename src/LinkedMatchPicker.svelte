<script lang="ts">
  import type { Candidate, Track } from "./lib/types";
  import { randomUuid } from "./lib/uuid";
  import { DOWNLOAD_SOURCES, linkCall, type DownloadSourceChoice } from "./lib/download-link.svelte";
  import DownloadSourceChooser from "./DownloadSourceChooser.svelte";

  // "Choose a match..." for a download on the linked server: the candidates come
  // from that server (so the pick is fetchable there) and a pick travels back as
  // the server's own key, never as a URL.
  let {
    track, source, serverName, onPick,
  }: { track: Pick<Track, "artist" | "title" | "album" | "durationSeconds" | "isrc" | "version">; source: DownloadSourceChoice; serverName: string; onPick: (candidate: (Candidate & { key: string }) | null) => void } = $props();

  type Offered = Candidate & { key: string };
  let candidates = $state<Offered[]>([]);
  let selected = $state<Offered | null>(null);
  let loading = $state(false);
  let failure = $state("");
  let token = 0;

  const providers = $derived(source === "best" ? DOWNLOAD_SOURCES.filter(item => item.id !== "best").map(item => item.id) : [source]);

  async function search() {
    const mine = ++token;
    loading = true; failure = ""; candidates = []; selected = null; onPick(null);
    const found: Offered[] = [];
    const failures: string[] = [];
    await Promise.all(providers.map(async providerId => {
      try {
        const { items } = await linkCall<{ items: Offered[] }>("candidates", { track, providerId, requestId: randomUuid() });
        if (mine === token) { found.push(...items); candidates = [...found]; }
      } catch (reason) { failures.push(typeof reason === "string" ? reason : "Could not search this source"); }
    }));
    if (mine !== token) return;
    loading = false;
    if (!found.length && failures.length) failure = failures[0];
  }
  function pick(candidate: Candidate) { selected = candidate as Offered; onPick(selected); }
  $effect(() => { void source; void search(); return () => { token++; }; });
</script>

<section class="linked-match" aria-label={`Matches on ${serverName}`}>
  <p class="where">Matches found by {serverName}{source === "best" ? " across its sources" : ""}.</p>
  {#if failure}<p class="banner error" role="alert">{failure}</p>{/if}
  <DownloadSourceChooser {candidates} {selected} {loading} onSelect={pick} foldAfter={5} />
  {#if selected}<p class="chosen" role="status">Chosen: {selected.title || selected.source?.filename}. <button type="button" onclick={() => { selected = null; onPick(null); }}>Let the server choose</button></p>{/if}
</section>

<style>
  .linked-match{display:grid;gap:8px;max-height:40vh;overflow:auto;margin:8px 0}.where,.chosen{margin:0;color:var(--muted);font-size:11px}
</style>
