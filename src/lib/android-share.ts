/**
 * "Share to Burrata" (Android): the app's activity hands shared text to the page by calling
 * `window.__burrataShare(text)`. It is preview-only: the text is sanitised, shown in the Search
 * box and searched. Nothing is played, imported or saved without a further user action.
 */
const MAX_LENGTH = 500;

/** The first http(s) URL in the shared text, else the text itself; control characters dropped. */
export function sanitizeSharedText(raw: unknown): string {
  if (typeof raw !== "string") return "";
  // eslint-disable-next-line no-control-regex
  const text = raw.replace(/[\u0000-\u001f\u007f]+/g, " ").trim().slice(0, 4000);
  const url = text.match(/https?:\/\/[^\s<>"']+/i);
  return (url ? url[0] : text).slice(0, MAX_LENGTH).trim();
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function findSearchInput(): Promise<HTMLInputElement | null> {
  const find = () => document.querySelector<HTMLInputElement>('input[placeholder^="Track, artist"]');
  let input = find();
  if (input) return input;
  document.querySelector<HTMLButtonElement>('nav[aria-label="Main tabs"] button[aria-label="Search"]')?.click();
  for (let i = 0; i < 15 && !input; i += 1) {
    await wait(200);
    input = find();
  }
  return input;
}

export async function runSharedSearch(raw: unknown): Promise<boolean> {
  const text = sanitizeSharedText(raw);
  if (!text) return false;
  const input = await findSearchInput();
  if (!input) return false;
  // Set through the native setter so Svelte's input handlers see the change.
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  setter?.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  const form = input.closest("form");
  const submit = form?.querySelector<HTMLButtonElement>('button[type="submit"]') ?? input.parentElement?.querySelector<HTMLButtonElement>("button");
  submit?.click();
  return true;
}

/** True once the page can take a share (the Android activity retries until it does). */
export function installAndroidShare(): void {
  (window as unknown as { __burrataShare?: (text: string) => boolean }).__burrataShare = (text: string) => {
    void runSharedSearch(text);
    return true;
  };
}
