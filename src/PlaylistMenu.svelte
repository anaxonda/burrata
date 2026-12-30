<script lang="ts">
  import type { Snippet } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { serverLabel } from "./lib/server-downloads";
  import { webDevice } from "./lib/web-device.svelte";
  import { buildActionGroups, type ActionHandlers } from "./lib/track-actions";
  let { name, subtitle, anchor = null, anchorRect = null, playerHeight = 90, onClose, onOpen, onPlay, onShuffle, onNext, onDelete, onDownload, onDownloadServer, onZip, onQueue, onOpenSource, onRename, onExport, onMoveToFolder, onCopy, onRestoreSongs, onRefresh, onMirrorSettings, onEditUrl, kind = "playlist", onSaveToHost, deleteConfirm, extra }: {
    name: string; subtitle?: string; anchor?: { x: number; y: number } | null; anchorRect?: { left: number; top: number; right: number; bottom: number } | null; playerHeight?: number; onClose: () => void;
    onOpen?: () => void; onPlay?: () => void; onShuffle?: () => void; onNext?: () => void; onDelete?: () => void; onRename?: () => void; kind?: "playlist" | "radio station";
    onDownload?: () => void; onDownloadServer?: () => void; onZip?: () => void; onQueue?: () => void; onRestoreSongs?: () => void; onRefresh?: () => void; onExport?: () => void; onMoveToFolder?: () => void; onCopy?: () => void; onOpenSource?: () => void; onMirrorSettings?: () => void; onEditUrl?: () => void;
    /** A web guest's own playlist: copy it to the host, and what deleting it means there. */
    onSaveToHost?: () => void; deleteConfirm?: string;
    /** Rows after the actions (the open playlist's note). */ extra?: Snippet;
  } = $props();
  let fileOpen = $state(false);
  const station = $derived(kind === "radio station");
  const handlers = $derived.by<ActionHandlers>(() => station
    // The station row menu and the station detail menu are the same list; "open" is the Play entry.
    ? { play: onPlay ? onPlay : onOpen ? { run: onOpen, label: "Open radio station" } : undefined, queue: onQueue, rename: onRename, source: onOpenSource, editUrl: onEditUrl, remove: onDelete }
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
<ActionSheet class={station ? "playlist-menu station-menu" : "playlist-menu"} label={`Actions for ${kind} ${name}`} title={name} {subtitle} closeLabel={station ? "Close station actions" : "Close playlist actions"} {anchor} {anchorRect} {playerHeight} {groups} {onClose} {extra} />
