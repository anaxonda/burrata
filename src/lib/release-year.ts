/**
 * The one place a release year is read out of a stored or provider date.
 * Providers do not all send ISO dates (Bandcamp sends "21 Oct 2022 00:00:00
 * GMT", and libraries saved earlier still hold that text), so never slice the
 * first four characters. Returns "" when the value carries no year.
 */
export function releaseYear(value: string | null | undefined): string {
  const text = value?.trim() ?? "";
  return (/^(?:19|20)\d\d(?=\d{4}$)/.exec(text) ?? /\b(?:1[89]|20)\d\d\b/.exec(text))?.[0] ?? "";
}
