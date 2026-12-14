// Measure stacked toolbars again when their content or available width changes.
export function observeHeight(element: HTMLElement, onHeight: (height: number) => void) {
  const measure = () => onHeight(element.getBoundingClientRect().height);
  measure();
  if (typeof ResizeObserver === "undefined") return;

  const observer = new ResizeObserver(measure);
  observer.observe(element, { box: "border-box" });
  return { destroy: () => observer.disconnect() };
}
