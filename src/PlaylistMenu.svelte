<script lang="ts">
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  let { name, anchor, playerHeight, onClose, onOpen, onDelete, onDownload, onDownloadServer, onQueue, onOpenSource, onRename, onExport, onMoveToFolder, onCopy, onRefresh, onMirrorSettings, onPin, onUnpin, kind="playlist" }: { name: string; anchor: { x: number; y: number }; playerHeight: number; onClose: () => void; onOpen?: () => void; onDelete?: () => void; onRename?:()=>void;kind?:"playlist"|"radio station"; onDownload?: () => void; onDownloadServer?: () => void; onQueue?: () => void; onRefresh?: () => void; onExport?: () => void; onMoveToFolder?: () => void; onCopy?: () => void; onOpenSource?: () => void; onMirrorSettings?: () => void; onPin?: () => void; onUnpin?: () => void } = $props();
  function action(callback: () => void) { callback(); onClose(); }
</script>
<ActionMenu class="playlist-menu" label={`Actions for ${kind} ${name}`} title={name} closeLabel={kind === "radio station" ? "Close station actions" : "Close playlist actions"} {anchor} {playerHeight} {onClose}>
  {#if onOpen}<button class="primary-action" onclick={() => action(onOpen!)}><MenuIcon name={kind === "radio station" ? "info" : "play"}/><span>Open {kind}</span></button>{/if}
  {#if onQueue}<button onclick={() => action(onQueue!)}><MenuIcon name="queue"/><span>Add to queue</span></button>{/if}
  {#if onPin}<button onclick={() => action(onPin!)}><MenuIcon name="info"/><span>Pin to tab bar</span></button>{/if}
  {#if onUnpin}<button onclick={() => action(onUnpin!)}><MenuIcon name="remove"/><span>Unpin from tab bar</span></button>{/if}
  {#if onRename}<button onclick={()=>action(onRename!)}><MenuIcon name="edit"/><span>Rename</span></button>{/if}
  {#if onRefresh}<button onclick={() => action(onRefresh!)}><MenuIcon name="refresh"/><span>Refresh playlist</span></button>{/if}
  {#if onOpenSource}<button class="menu-section" title={kind === "radio station" ? "Open the station website" : onRefresh ? "Open the original playlist in your browser" : "Opens the original source. Refresh it, then use the browser extension to capture an updated import."} onclick={() => action(onOpenSource!)}><MenuIcon name="external"/><span>{kind === "radio station" ? "Open station website" : onRefresh ? "Open source" : "Open source to refresh"}</span></button>{/if}
  {#if onDownload}<button onclick={() => action(onDownload!)}><MenuIcon name="download"/><span>{onDownloadServer ? "Download playlist to this device" : "Download playlist"}</span></button>{/if}
  {#if onDownloadServer}<button class="download-on-server" onclick={() => action(onDownloadServer!)}><MenuIcon name="download"/><span>Download playlist on the server</span></button>{/if}
  {#if onCopy}<button onclick={() => action(onCopy!)}><MenuIcon name="copy"/><span>Make editable copy</span></button>{/if}
  {#if onMirrorSettings}<button onclick={() => action(onMirrorSettings!)}><MenuIcon name="folder"/><span>Local playlist copies…</span></button>{/if}
  {#if onExport}<button onclick={() => action(onExport!)}><MenuIcon name="export"/><span>Export playlist</span></button>{/if}
  {#if onMoveToFolder}<button onclick={() => action(onMoveToFolder!)}><MenuIcon name="folder"/><span>Move to folder…</span></button>{/if}
  {#if onDelete}<button class="menu-section destructive" onclick={() => action(onDelete!)}><MenuIcon name="remove"/><span>{kind === "radio station" ? "Remove station" : "Delete playlist"}</span></button>{/if}
</ActionMenu>
