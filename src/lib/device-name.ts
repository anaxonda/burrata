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

/** Whether a stored name is one an older version gave a browser. */
export const isOldBrowserName = (name: string): boolean => OLD_BROWSER_NAME.test(name.trim());

/**
 * A browser paired with an older version carries a name like "Linux armv81 f9fa94". Once, when it
 * connects, it renames itself (its own token only) to a readable one, numbered if that name is taken.
 * Returns the new name, or null when nothing was changed.
 */
export async function renameOldBrowser(
  rename: (name: string) => Promise<unknown>,
  currentName: string,
  ua: string,
  platform = "",
): Promise<string | null> {
  if (!isOldBrowserName(currentName)) return null;
  const base = deviceNameFromUserAgent(ua, platform);
  for (let n = 1; n <= 6; n += 1) {
    const candidate = n === 1 ? base : `${base} (${n})`;
    try {
      await rename(candidate);
      return candidate;
    } catch {
      // The name is taken: try the next number. Any other failure also ends here after a few tries.
    }
  }
  return null;
}

const nameKey = "burrata.guest.deviceName";
export function readName() { try { return localStorage.getItem(nameKey) ?? ""; } catch { return ""; } }
export function saveName(name: string) { try { localStorage.setItem(nameKey, name.trim()); } catch { /* storage unavailable */ } }
