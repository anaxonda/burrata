<script lang="ts">
  let { title, readTitle = () => title }: { title: string; readTitle?: () => string } = $props();
  let clicks = $state(0);
</script>

<p>{readTitle()}</p>
<button type="button" onclick={() => clicks += 1}>Child clicks: {clicks}</button>
