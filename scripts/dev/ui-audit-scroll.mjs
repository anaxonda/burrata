// Serialized into the page by ui-audit. Keep the DOM references across the dock's
// snippet replacement, including the first sibling whose position must not jump.
export function prepareScroll(selector) {
  const visible = el => el.getClientRects().length && el.getBoundingClientRect().width > 0;
  const target = [...document.querySelectorAll(selector)].find(visible);
  if (!target) return "missing";
  const scrollable = el => /auto|scroll|overlay/.test(getComputedStyle(el).overflowY);
  const field = target.matches(".list-header") ? target : target.querySelector(".list-header:not(.compact)");
  const rail = target.querySelector(".settings-side");
  let root = field || rail || target, bar;
  while (root && !scrollable(root)) {
    if (getComputedStyle(root).position === "sticky") bar = root;
    root = root.parentElement;
  }
  // Fixed filters (phone tracks, desktop queue and folders) live above a sibling scroller.
  if (!root || !bar) {
    const sibling = [target, ...target.querySelectorAll("*")].find(el => visible(el) && scrollable(el) && el.scrollHeight > el.clientHeight);
    if (sibling) {
      root = sibling;
      if (!root.contains(bar)) bar = null;
    } else if (!root && document.documentElement.classList.contains("page-scroll")) root = document.scrollingElement;
  }
  if (!root) return "no scroller";
  const rect = el => el.getBoundingClientRect();
  const edge = () => root === document.scrollingElement ? 0 : rect(root).top + root.clientTop;
  const offset = bar ? parseFloat(getComputedStyle(bar).top) || 0 : 0;
  const stop = Math.max(0, offset + (parseFloat(getComputedStyle(root).paddingTop) || 0));
  const fixedTop = !bar && field ? rect(root).top : null;
  const start = bar ? Math.max(0, rect(bar).top - edge() - stop + root.scrollTop) : 0;
  const parent = field?.parentElement;
  let next = bar?.nextElementSibling;
  if (next && !visible(next)) next = [...next.children].find(visible);
  const origin = next && rect(next).top + root.scrollTop;
  const pinned = Math.ceil(start) + 2;
  const deep = pinned + Math.round(root.clientHeight * .6);
  // Short fixtures can exercise pinning too. Keep the top photo untouched and
  // leave real rows in place for hit testing. Never pad the station regression.
  if (field && bar && root.scrollHeight - root.clientHeight < pinned + 80 && !bar.matches(".station-history-toolbar")) {
    const tail = document.createElement("div");
    tail.inert = true;
    tail.style.cssText = "flex:none;height:110vh;grid-column:1/-1";
    bar.parentElement.append(tail);
  }
  if (root.scrollHeight - root.clientHeight < pinned) return "too short";
  window.auditScroll = phase => {
    root.scrollTop = phase === "back" ? 0 : phase === "pinned" ? pinned : deep;
  };
  window.auditMeasure = phase => {
    const errors = [];
    const dock = document.querySelector(".header-search-slot .list-header");
    const header = document.querySelector(".app-shell > main > header");
    const current = parent?.querySelector(":scope > .list-header") || dock;
    if (current && target.matches(".playback-queue-panel") && getComputedStyle(current).backgroundColor !== getComputedStyle(target).backgroundColor) errors.push("queue colour");
    if (fixedTop !== null && Math.abs(rect(root).top - fixedTop) > 2) errors.push("list moved");
    if (root.scrollTop === 0 && phase !== "back") errors.push("did not scroll");
    if (next?.isConnected && Math.abs(rect(next).top + root.scrollTop - origin) > 2) errors.push("row jumped");
    if (phase === "back") {
      if (field && (!current || current === dock)) errors.push("did not undock");
    } else if (rail && bar) {
      if (Math.abs(rect(rail).top - edge()) > 1) errors.push("settings rail gap");
    } else if (field && bar) {
      if (bar.matches(".station-history-toolbar") && !current?.contains(document.activeElement)
          && !document.querySelector(".app-shell.phone") && root.closest("main").clientWidth > 600 && !dock) errors.push("station did not dock");
      if (!current) errors.push("lost filter");
      else if (current === dock) {
        if (!header || rect(current).bottom < rect(header).top || rect(current).top > rect(header).bottom || rect(current).bottom < 0) errors.push("dock outside header");
      } else {
        const input = current.querySelector(".list-header-filter") || current;
        // Measure against the visible header, independently of the bar's CSS offset.
        let top = edge();
        if (bar.matches(".station-history-toolbar") && header?.offsetHeight) top = rect(header).bottom;
        if (bar.matches(".results-text-filter")) top = rect(root.querySelector(".search-form")).bottom;
        const tabs = root.closest(".phone-player-tabs")?.querySelector('[role="tablist"]');
        if (tabs) top = rect(tabs).bottom;
        const gap = rect(input).top - top;
        if (gap > 12 || gap < -2) errors.push("field gap " + gap);
        const box = rect(bar);
        // Stay inside rounded panel corners and outside native scrollbars.
        const left = Math.max(box.left, rect(root).left) + 12;
        const right = Math.min(box.right, rect(root).left + root.clientWidth) - 12;
        for (const x of [left, (left + right) / 2, right]) {
          const hit = document.elementFromPoint(x, top + 1);
          if (!bar.contains(hit)) errors.push("exposed " + (hit?.className || hit?.tagName));
        }
        for (const x of [box.left - 1, box.right + 1]) {
          if (x < rect(root).left || x >= rect(root).right) continue;
          const hit = document.elementFromPoint(x, top + box.height / 2);
          if (hit?.closest("li, tr, [role=row], .phone-row, .entity-card")) errors.push("row beside filter");
        }
        if (bar.matches(".station-history-toolbar")) {
          const card = getComputedStyle(bar.parentElement).backgroundColor;
          if ([bar, current].some(el => getComputedStyle(el).backgroundColor !== card)) errors.push("station colour");
        }
      }
    }
    return errors;
  };
  return "ready";
}
