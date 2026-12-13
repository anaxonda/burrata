/** Owner pairing numbers are eight digits. Typed numbers pair as soon as the last digit is in. */
export const PAIR_CODE_DIGITS = 8;

/** What stays of whatever was typed or pasted: digits only, at most eight. */
export function typedDigits(raw: string): string {
  return raw.replace(/\D/g, "").slice(0, PAIR_CODE_DIGITS);
}

/** The link the app's own pairing path takes (it pins `fingerprint`, then pairs with `code`). */
export function pairLink(address: string, code: string, fingerprint: string): string {
  const query = new URLSearchParams({ address, code });
  if (fingerprint) query.set("fp", fingerprint);
  return `burrata://pair?${query.toString()}`;
}
