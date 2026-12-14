<script lang="ts">
  import { PAIR_CODE_DIGITS, typedDigits } from "./lib/pairing-code";

  /**
   * The one place a pairing number is typed: digits only, and the eighth digit
   * pairs (nothing else to press). `onComplete` does the pairing and may throw
   * or return; the field empties afterwards so the next try starts clean.
   */
  let { label = "Pairing number", hint = "", busy = false, onComplete, onLink }: {
    label?: string;
    hint?: string;
    busy?: boolean;
    onComplete: (code: string) => unknown | Promise<unknown>;
    /** A pairing link pasted here instead of the number (its digits are not a number). */
    onLink?: (link: string) => unknown | Promise<unknown>;
  } = $props();

  let value = $state("");
  let working = $state(false);

  async function type(input: HTMLInputElement): Promise<void> {
    if (input.value.includes("://")) {
      const link = input.value;
      value = "";
      input.value = "";
      if (onLink && !working && !busy) {
        working = true;
        try { await onLink(link); } catch { /* the caller shows its own error */ } finally { working = false; }
      }
      return;
    }
    const digits = typedDigits(input.value);
    value = digits;
    input.value = digits;
    if (digits.length !== PAIR_CODE_DIGITS || working || busy) return;
    working = true;
    try {
      await onComplete(digits);
    } catch {
      /* the caller shows its own error */
    } finally {
      value = "";
      input.value = "";
      working = false;
    }
  }
</script>

<label class="pair-code-field">
  <span>{label}</span>
  <input
    {value}
    oninput={(event) => void type(event.currentTarget)}
    aria-label={label}
    inputmode="numeric"
    pattern="[0-9]*"
    autocomplete="one-time-code"
    autocapitalize="off"
    spellcheck="false"
    maxlength="2000"
    placeholder="12345678"
    disabled={busy || working}
    data-testid="pair-number"
  />
  {#if hint}<small>{hint}</small>{/if}
</label>

<style>
  .pair-code-field { display: grid; gap: 4px; font-size: 13px; max-width: 18rem; }
  .pair-code-field input { font-size: 1.4rem; letter-spacing: 0.15em; font-variant-numeric: tabular-nums; width: 100%; box-sizing: border-box; }
  .pair-code-field small { opacity: 0.7; }
</style>
