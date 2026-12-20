/** The OS "reduce motion" preference as reactive state, kept current while the app is open. */
const query = typeof window !== "undefined" && typeof window.matchMedia === "function" ? window.matchMedia("(prefers-reduced-motion: reduce)") : null;
export const reducedMotionPref = $state({ value: Boolean(query?.matches) });
query?.addEventListener?.("change", event => { reducedMotionPref.value = event.matches; });
