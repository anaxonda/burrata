/**
 * The one definition of the phone breakpoint, shared by TypeScript (lib/phone.svelte.ts) and CSS.
 * CSS spells it with the tokens PHONE_MAX_WIDTH, PHONE_MIN_DESKTOP_WIDTH and PHONE_SHORT_MAX_HEIGHT inside @media
 * parameters (for example `@media (max-width: PHONE_MAX_WIDTH)`); the postcss plugin in vite.config.ts replaces them
 * with the values below at build time. Never write 699px, 700px or 500px for these in a media query.
 */
export const PHONE_MAX_WIDTH = 699;
/** First desktop width: one pixel above the phone breakpoint, so no width falls between the two layouts. */
export const DESKTOP_MIN_WIDTH = PHONE_MAX_WIDTH + 1;
/** Phones in landscape are wider than the breakpoint but short: touch devices up to 500px tall keep the phone layout. */
export const PHONE_SHORT_MAX_HEIGHT = 500;

export const BREAKPOINT_TOKENS: Record<string, string> = {
  PHONE_MAX_WIDTH: `${PHONE_MAX_WIDTH}px`,
  DESKTOP_MIN_WIDTH: `${DESKTOP_MIN_WIDTH}px`,
  PHONE_SHORT_MAX_HEIGHT: `${PHONE_SHORT_MAX_HEIGHT}px`,
};

/** Replace the breakpoint tokens in a media-query parameter string. */
export function expandBreakpointTokens(params: string): string {
  return params.replace(/\b(PHONE_MAX_WIDTH|DESKTOP_MIN_WIDTH|PHONE_SHORT_MAX_HEIGHT)\b/g, token => BREAKPOINT_TOKENS[token]!);
}
