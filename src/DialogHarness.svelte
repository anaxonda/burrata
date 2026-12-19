<script lang="ts">
  import Dialog from "./Dialog.svelte";
  let { onClose }: { onClose: () => void } = $props();
</script>
<Dialog title="Test dialog" {onClose}><p>Body</p></Dialog>
