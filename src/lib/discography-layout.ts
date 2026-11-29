export type DiscographyLayout = "list" | "grid";

const storageKey = "burrata.artist.discography-layout";

export function readDiscographyLayout(): DiscographyLayout {
  try {
    return localStorage.getItem(storageKey) === "grid" ? "grid" : "list";
  } catch {
    return "list";
  }
}

export function saveDiscographyLayout(layout: DiscographyLayout) {
  try {
    localStorage.setItem(storageKey, layout);
  } catch {
    // Layout preferences are optional when browser storage is unavailable.
  }
}
