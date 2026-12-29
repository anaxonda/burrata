import { writable } from "svelte/store";

const key = "burrata.lyrics-text-size.v1";
export const sizes = [70, 80, 90, 100, 115, 130, 150, 175, 200];

function readSize() {
  try {
    const saved = localStorage.getItem(key);
    return sizes.find(size => String(size) === saved) ?? 100;
  } catch { return 100; }
}

export const lyricsSize = writable(100, set => {
  set(readSize());
  const refresh = (event: StorageEvent) => {
    if (event.key === key || event.key === null) set(readSize());
  };
  window.addEventListener("storage", refresh);
  return () => window.removeEventListener("storage", refresh);
});

export function resizeLyrics(step: -1 | 0 | 1) {
  lyricsSize.update(current => {
    const next = step === 0 ? 100 : sizes[sizes.indexOf(current) + step] ?? current;
    try { localStorage.setItem(key, String(next)); } catch { /* Keep the choice in memory. */ }
    return next;
  });
}
