/** A human default name for this browser or app, from its user agent: "Firefox on Android". */
export function deviceNameFromUserAgent(ua: string = typeof navigator !== "undefined" ? navigator.userAgent : "", platform = ""): string {
  const text = ua || "";
  const os =
    /Android/i.test(text) ? "Android"
    : /iPhone/i.test(text) ? "iPhone"
    : /iPad/i.test(text) ? "iPad"
    : /Windows/i.test(text) ? "Windows"
    : /Mac OS X|Macintosh/i.test(text) ? "Mac"
    : /CrOS/i.test(text) ? "ChromeOS"
    : /Linux|X11/i.test(text) ? "Linux"
    : /iPhone|iPad/i.test(platform) ? "iPhone"
    : /Win/i.test(platform) ? "Windows"
    : /Mac/i.test(platform) ? "Mac"
    : /Linux|arm/i.test(platform) ? "Linux"
    : "";
  // The Burrata app's own web view, before any browser name.
  if (/Burrata/i.test(text) || (/Android/i.test(text) && /; wv\)/.test(text))) return `Burrata on ${os || "Android"}`;
  const browser =
    /Edg(e|A|iOS)?\//.test(text) ? "Edge"
    : /OPR\/|Opera/.test(text) ? "Opera"
    : /SamsungBrowser/.test(text) ? "Samsung Internet"
    : /Firefox\/|FxiOS\//.test(text) ? "Firefox"
    : /Chrome\/|CriOS\//.test(text) ? "Chrome"
    : /Safari\//.test(text) ? "Safari"
    : "Browser";
  return os ? `${browser} on ${os}` : browser;
}

/** `name`, or `name (2)`, `name (3)` ... when another device already has it. */
export function uniqueDeviceName(name: string, taken: Iterable<string>): string {
  const used = new Set([...taken].map((n) => n.trim().toLowerCase()));
  if (!used.has(name.trim().toLowerCase())) return name;
  for (let n = 2; ; n += 1) {
    const candidate = `${name} (${n})`;
    if (!used.has(candidate.toLowerCase())) return candidate;
  }
}

/** Names browsers got before: the platform string and a six-character id ("Linux armv81 f9fa94"). */
const OLD_BROWSER_NAME = /^(Linux [\w_]+|Win32|Win64|MacIntel|MacPPC|iPhone|iPad|Android|Browser|Linux)\s+[0-9a-f]{6}$/;

/** What to show for a paired browser whose stored name is the old pattern: a readable stand-in that keeps the short id apart. */
export function friendlyDeviceName(name: string): string {
  const match = OLD_BROWSER_NAME.exec(name.trim());
  if (!match) return name;
  const id = name.trim().slice(-4);
  const platform = match[1];
  const kind = /^Linux arm|Android/.test(platform) ? "Android browser" : /iPhone/.test(platform) ? "iPhone browser" : /iPad/.test(platform) ? "iPad browser" : /Win/.test(platform) ? "Windows browser" : /Mac/.test(platform) ? "Mac browser" : /Linux/.test(platform) ? "Linux browser" : "Browser";
  return `${kind} (${id})`;
}
