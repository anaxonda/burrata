<script lang="ts">
  let { checked, onchange }: { checked: boolean; onchange: (value: boolean) => void } = $props();
</script>

<label><span>Use AI to find songs</span>
  <input type="checkbox" {checked} onchange={(e) => onchange(e.currentTarget.checked)} />
</label>
<p class="settings-group-hint">Only when AI matching is on. Song details go to your AI service. Requests may cost money.</p>
