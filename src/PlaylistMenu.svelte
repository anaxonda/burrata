<script lang="ts">
  import type { Snippet } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { serverLabel } from "./lib/server-downloads";
  import { webDevice } from "./lib/web-device.svelte";
  import { buildActionGroups, type ActionHandlers } from "./lib/track-actions";
  import { stationHandlers, type StationActions } from "./lib/station-menu";
  let { name, subtitle, anchor = null, anchorRect = null, playerHeight = 90, onClose, onOpen, onPlay, onShuffle, onNext, onDelete, onDownload, onDownloadServer, onZip, onQueue, onOpenSource, onRename, onExport, onMoveToFolder, onCopy, onRestoreSongs, onRefresh, onMirrorSettings, onEditUrl, kind = "playlist", onSaveToHost, deleteConfirm, extra, sectionMove, stationActions = {} }: {
    name: string; subtitle?: string; anchor?: { x: number; y: number } | null; anchorRect?: { left: number; top: number; right: number; bottom: number } | null; playerHeight?: number; onClose: () => void;
    onOpen?: () => void; onPlay?: () => void; onShuffle?: () => void; onNext?: () => void; onDelete?: () => void; onRename?: () => void; kind?: "playlist" | "radio station";
    onDownload?: () => void; onDownloadServer?: () => void; onZip?: () => void; onQueue?: () => void; onRestoreSongs?: () => void; onRefresh?: () => void; onExport?: () => void; onMoveToFolder?: () => void; onCopy?: () => void; onOpenSource?: () => void; onMirrorSettings?: () => void; onEditUrl?: () => void;
    /** The whole menu of a radio station (kind="radio station"). */ stationActions?: StationActions;
    /** A web guest's own playlist: copy it to the host, and what deleting it means there. */
    onSaveToHost?: () => void; deleteConfirm?: string;
    /** Rows after the actions (the open playlist's note). */ extra?: Snippet;
    /** A phone's playlist in a section: where it can move. */
    sectionMove?: { current: string | null; sections: { id: string; name: string }[]; onMove: (sectionId: string | null) => void };
  } = $props();
  let fileOpen = $state(false), moveOpen = $state(false);
  const station = $derived(kind === "radio station");
  const handlers = $derived.by<ActionHandlers>(() => station
    ? stationHandlers(name, stationActions)
    : {
      ...(webDevice.party ? {} : { play: onPlay, shuffle: onShuffle, next: onNext, queue: onQueue }), copy: onCopy, rename: onRename, move: onMoveToFolder,
      open: onOpen, source: onOpenSource ? { run: onOpenSource, label: onRefresh ? "Open source" : "Open source to refresh" } : undefined,
      download: onDownload ? { run: onDownload, label: onDownloadServer ? "Download playlist to this device" : "Download playlist" } : undefined,
      downloadServer: onDownloadServer ? { run: onDownloadServer, label: `Download playlist ${serverLabel().replace(/^On/, "on")}` } : undefined,
      zip: onZip,
      // "Playlist file..." is one entry per action here: save and keep-up-to-date are listed directly (no nested step).
      // Two file actions fold under one "Playlist file…" entry; a single one is listed directly.
      file: onExport && onMirrorSettings ? { run: () => { fileOpen = !fileOpen; }, keepOpen: true } : undefined,
      export: onExport && (!onMirrorSettings || fileOpen) ? onExport : undefined,
      mirror: onMirrorSettings && (!onExport || fileOpen) ? onMirrorSettings : undefined,
      restoreSongs: onRestoreSongs, refresh: onRefresh, saveHost: onSaveToHost,
      delete: onDelete && deleteConfirm ? { run: onDelete, confirm: deleteConfirm } : onDelete,
    });
  const groups = $derived(buildActionGroups(station ? "station" : "playlist", handlers, { contexts: ["file", ...(onRestoreSongs ? ["captured"] : []), ...(onRefresh ? ["remote"] : [])], hideDisabled: true }));
</script>
<ActionSheet class={station ? "playlist-menu station-menu" : "playlist-menu"} label={`Actions for ${kind} ${name}`} title={name} {subtitle} closeLabel={station ? "Close station actions" : "Close playlist actions"} {anchor} {anchorRect} {playerHeight} {groups} {onClose} extra={sectionMove ? rows : extra} />
{#snippet rows()}
  {#if sectionMove}
    <button type="button" class="sheet-row" aria-expanded={moveOpen} onclick={() => moveOpen = !moveOpen}><MenuIcon name="folder" /><span>Move to section</span></button>
    {#if moveOpen}
      {#each [{ id: null, name: "Unsorted" }, ...sectionMove.sections] as section (section.id)}
        <button type="button" class="sheet-row section-choice" aria-pressed={section.id === sectionMove.current} onclick={() => { sectionMove.onMove(section.id); onClose(); }}><MenuIcon name={section.id === sectionMove.current ? "check" : "none"} /><span>{section.name}</span></button>
      {/each}
    {/if}
  {/if}
  {@render extra?.()}
{/snippet}
