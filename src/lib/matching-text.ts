export type MatchingTextAgreement = "canonical" | "accent-folded" | "conflict" | "unknown";

export function canonicalMatchingText(value: string | null | undefined): string {
  return (value ?? "").trim().replace(/\s+/gu, " ").toLowerCase().normalize("NFC");
}

/** Strip diacritics from Latin letters while preserving other scripts and symbols. */
export function accentFoldMatchingText(canonical: string): string {
  return canonical.normalize("NFD").replace(/(\p{Script=Latin})(\p{Mark}+)/gu, (_, letter: string, marks: string) =>
    letter + marks.replace(/\p{Diacritic}/gu, ""),
  ).normalize("NFC");
}

/** Fold common alternate spellings for search relevance and candidate nomination. */
export function searchFoldMatchingText(value: string): string {
  return accentFoldMatchingText(canonicalMatchingText(value))
    .normalize("NFD")
    .replace(/(\p{Script=Greek})(\p{Mark}+)/gu, (_, letter: string, marks: string) =>
      letter + marks.replace(/[\u0301\u0308]/gu, ""),
    )
    .replace(/([еі])\u0308/gu, "$1")
    .normalize("NFC")
    .replace(/ς/gu, "σ");
}

function compareText(a: string | null | undefined, b: string | null | undefined): MatchingTextAgreement {
  const left = canonicalMatchingText(a);
  const right = canonicalMatchingText(b);
  if (!left || !right) return "unknown";
  if (left === right) return "canonical";
  return accentFoldMatchingText(left) === accentFoldMatchingText(right) ? "accent-folded" : "conflict";
}

export function compareArtistNames(a: string | null | undefined, b: string | null | undefined): MatchingTextAgreement {
  return compareText(a, b);
}

export function compareRecordingTitles(a: string | null | undefined, b: string | null | undefined): MatchingTextAgreement {
  return compareText(a, b);
}
