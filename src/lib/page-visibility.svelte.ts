/**
 * Whether the page is hidden (screen off, app in the background, tab not shown), as reactive state. Hidden means no frame
 * loop and no running animation: scripted loops read this, and the `page-hidden` class on the root pauses CSS animations.
 */
const read = () => typeof document !== "undefined" && document.visibilityState === "hidden";

export const pageVisibility = $state({ hidden: read() });

if (typeof document !== "undefined") {
  const update = () => {
    pageVisibility.hidden = read();
    document.documentElement.classList.toggle("page-hidden", pageVisibility.hidden);
  };
  document.addEventListener("visibilitychange", update);
  update();
}
