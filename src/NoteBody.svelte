<script lang="ts">
  import { call } from "./lib/api";
  import { parseNoteMarkdown, type NoteInline } from "./lib/notes";

  let { body }: { body: string } = $props();
  const blocks = $derived(parseNoteMarkdown(body));
  function open(event: MouseEvent, href: string) {
    event.preventDefault();
    void call("open_external_url", { url: href });
  }
</script>

{#snippet inline(parts: NoteInline[])}
  {#each parts as part}
    {#if part.kind === "text"}{part.text}
    {:else if part.kind === "bold"}<strong>{@render inline(part.children)}</strong>
    {:else if part.kind === "italic"}<em>{@render inline(part.children)}</em>
    {:else}<a href={part.href} rel="noopener noreferrer" onclick={(event) => open(event, part.href)}>{part.text}</a>{/if}
  {/each}
{/snippet}

<div class="note-body">
  {#each blocks as block}
    {#if block.kind === "paragraph"}<p>{@render inline(block.children)}</p>
    {:else if block.ordered}<ol>{#each block.items as item}<li>{@render inline(item)}</li>{/each}</ol>
    {:else}<ul>{#each block.items as item}<li>{@render inline(item)}</li>{/each}</ul>{/if}
  {/each}
</div>

<style>
  .note-body{font-size:12px;line-height:1.45;overflow-wrap:anywhere}
  .note-body p{margin:0 0 6px;white-space:pre-line}
  .note-body p:last-child,.note-body :global(ul:last-child),.note-body :global(ol:last-child){margin-bottom:0}
  .note-body ul,.note-body ol{margin:0 0 6px;padding-left:18px}
  .note-body a{color:var(--accent);text-decoration:underline}
</style>
