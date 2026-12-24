import { editing, pageScrollOn } from "./page-scroll";

/** Where the app is one screen (only inner areas scroll; not in page-scroll mode, see lib/page-scroll.ts), iOS Safari can still leave the document itself scrolled after a
    rotation or when its bars change size, which puts the top of the app out of reach. Put it back, except while a text
    field is being edited (the keyboard moves the page on purpose). Returns the remover. */
export function keepDocumentAtTop(win: Window = window): () => void {
  let timer: number | undefined;
  const reset = () => {
    win.clearTimeout(timer);
    timer = win.setTimeout(() => { if (!pageScrollOn() && (win.scrollX || win.scrollY) && !editing(win)) win.scrollTo(0, 0); }, 150);
  };
  const targets: [EventTarget | null | undefined, string][] = [
    [win, "resize"], [win, "orientationchange"], [win, "scroll"], [win.visualViewport, "resize"],
  ];
  for (const [target, type] of targets) target?.addEventListener(type, reset);
  return () => {
    win.clearTimeout(timer);
    for (const [target, type] of targets) target?.removeEventListener(type, reset);
  };
}
