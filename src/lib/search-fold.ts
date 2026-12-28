/** Accent-insensitive search folding. Mirrors `burrata_core::text_fold::search_fold`; keep both in step. */
const SPECIAL: Record<string, string> = {
  "ß": "ss", "ẞ": "ss", "æ": "ae", "œ": "oe", "ø": "o", "ł": "l", "đ": "d", "ð": "d", "þ": "th", "ħ": "h", "ı": "i",
  // The same letter at the end of a word.
  "ς": "σ",
};
const MARK = /[̀-ͯ᪰-᫿᷀-᷿⃐-⃿︠-︯]/g;
// Latin, Greek and fullwidth/ligature compatibility forms only: Cyrillic, kana, Hangul and CJK keep their identity.
const DECOMPOSABLE = /[À-ɏͰ-ϿḀ-῿ﬀ-ﬆ！-～]/;

export function searchFold(value: string): string {
  let out = "";
  for (const lower of value.toLowerCase()) {
    if (MARK.test(lower)) { MARK.lastIndex = 0; continue; }
    const special = SPECIAL[lower];
    if (special !== undefined) out += special;
    else if (DECOMPOSABLE.test(lower)) {
      for (const part of lower.normalize("NFKD").replace(MARK, "").toLowerCase()) out += SPECIAL[part] ?? part;
    } else out += lower;
  }
  return out;
}
