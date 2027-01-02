import { inAndroidApp } from "./android-app";
export type SettingsCategory = "general" | "playback" | "library" | "downloads" | "connections" | "advanced";

/** Order matters: Connections sits below the everyday categories, Troubleshooting last. */
export const settingsCategories = [
  { id: "general", label: "General", icon: "sliders", blurb: "Appearance and layout" },
  { id: "playback", label: "Playback", icon: "play", blurb: "Sources, matching, crossfade, volume" },
  { id: "library", label: "Library", icon: "library", blurb: "Playlists, Liked Songs, backup" },
  { id: "downloads", label: "Downloads", icon: "download", blurb: "Folder, layout, sources" },
  { id: "connections", label: "Connections", icon: "link", blurb: "Devices & Sharing, accounts, services, assistants" },
  // The id stays "advanced" because automation navigation targets use it.
  { id: "advanced", label: "Troubleshooting", icon: "wrench", blurb: "Tools, diagnostics, support" },
] as const satisfies readonly { id: SettingsCategory; label: string; icon: string; blurb: string }[];

type SearchCategory = typeof settingsCategories[number]["id"];

type Setting = {
  category: SearchCategory;
  label: string;
  /** Element id the result focuses; collapsed sections around it are opened. */
  target: string;
  keywords?: string;
  desktopOnly?: boolean;
  /** This local preference is searchable inside the app only. */
  uiOnly?: boolean;
  /** The control is not drawn in the phone layout, so search must not offer it there. */
  wideOnly?: boolean;
  /** Only drawn where the native engine plays (not for guests or the browser player). */
  nativeOnly?: boolean;
  /** Needs the playback engine: not for a browser that plays by itself. */
  engineOnly?: boolean;
  /** Only drawn in the desktop app itself: a server cannot do it for a browser or the phone app. */
  appOnly?: boolean;
  /** About the desktop window, which the Android app has none of. */
  desktopWindow?: boolean;
};

const settings: Setting[] = [
  { category: "general", label: "Theme", target: "appearance-theme", keywords: "appearance dark light system mode colors rave yellow music preset okabe ito monochrome grayscale greyscale color blind colour vision contrast" },
  { category: "general", label: "Interface font", target: "appearance-font", keywords: "appearance typeface text serif condensed monospace system font typography", uiOnly: true },
  { category: "general", label: "Print theme", target: "appearance-print-theme", keywords: "appearance high contrast paper ink colors colours palette button corners" },
  { category: "general", label: "Hide sidebar", target: "appearance-hide-sidebar", keywords: "appearance desktop navigation panel show reveal layout", wideOnly: true, uiOnly: true },
  { category: "general", label: "Animations", target: "animations-setting", keywords: "appearance animation reduce motion movement transitions effects sliding" },
  { category: "general", label: "Show play and view counts", target: "provider-counts-setting", keywords: "appearance spotify plays youtube views provider counts popularity" },
  { category: "general", label: "Compact playback bar", target: "compact-playback-setting", keywords: "appearance mini player layout size", wideOnly: true },
  { category: "general", label: "Tint player with cover colors", target: "np-cover-tint-setting", keywords: "now playing display cover color colour accent tint glass queue playback bar full screen theme" },
  { category: "general", label: "Artwork background", target: "np-background-setting", keywords: "now playing display ambient blur black cover screen" },
  { category: "general", label: "Background movement", target: "np-movement-setting", keywords: "now playing display ambient drift blurred cover animation motion still" },
  { category: "general", label: "Hide controls in artwork view", target: "np-hide-controls-setting", keywords: "now playing display fade playback controls idle" },
  { category: "general", label: "Keep a slim seek bar when controls hide", target: "np-slim-keep-setting", keywords: "now playing display seek line bookmarks" },
  { category: "general", label: "Artwork and lyrics side by side", target: "np-side-lyrics-setting", keywords: "now playing display wide window synced lyrics", wideOnly: true },
  { category: "playback", label: "Keep playing when the window is closed", target: "keep-playing-closed-setting", keywords: "close quit background minimize memory music listening", desktopOnly: true, appOnly: true, desktopWindow: true },
  { category: "playback", label: "Use Shazam for lyrics", target: "radio-lyrics-timing-setting", keywords: "Sync radio lyrics with Shazam identify song missing Time lyrics on radio synced lyrics radio station follow song shazam recognition karaoke", engineOnly: true },
  { category: "playback", label: "Look up words in lyrics", target: "lyrics-lookup-setting", keywords: "Translate with AI Allow AI for selected lyrics Translate selected lyrics with AI Explain with AI now playing display dictionary dictionaries wiktionary word meaning translate phrase conjugation download language ai selected" },
  { category: "general", label: "Online artist suggestions", target: "search-suggestions-setting", keywords: "Search suggestions artist autocomplete typeahead completion" },
  { category: "playback", label: "Play from", target: "preferred-streaming-source", keywords: "primary preferred streaming source fallback order priority alternatives audio provider youtube soundcloud bandcamp monochrome" },
  { category: "playback", label: "Audio quality", target: "audio-quality-settings-title", keywords: "streaming quality best lossless high data saver hi-res bitrate mobile data fallback" },
  { category: "playback", label: "Streaming quality", target: "streaming-quality-setting", keywords: "hi-res best lossless cd quality high data saver 24-bit" },
  { category: "playback", label: "Recording matching", target: "recording-matching", keywords: "match identity strict exact balanced flexible remix live cover version alternatives" },
  { category: "playback", label: "If the exact recording isn't found", target: "other-version", keywords: "play another version same artist live year take re-recording offer play anyway" },
  { category: "playback", label: "Use AI to help find songs", target: "ai-matching-setting", keywords: "Ask AI when a song isn't found start ai matching play an unconfirmed ai match after seconds fallback refused source soulseek file names download suggestion original title translate openai openrouter" },
  { category: "playback", label: "Crossfade songs", target: "crossfade-settings", keywords: "transitions fade length duration blend gapless" },
  { category: "playback", label: "Fade when skipping", target: "soft-next-setting", keywords: "transitions soft next skip track" },
  { category: "playback", label: "Fade when picking a song", target: "soft-track-selection-setting", keywords: "transitions soft track selection crossfade" },
  { category: "playback", label: "Fade when pausing", target: "fade-on-pause-setting", keywords: "pause fade out length seconds gentle stop" },
  { category: "playback", label: "Even out volume", target: "loudness-title", keywords: "loudness normalization normalize gain volume level ReplayGain album" },
  { category: "playback", label: "Measure online songs", target: "loudness-online-setting", keywords: "album loudness volume ahead Wi-Fi data" },
  { category: "playback", label: "Output delay", target: "output-delay", keywords: "airplay bluetooth lyrics sync delay latency measure microphone visual beat waveform speaker offset timing fine adjustment test sound music tapping clicks tap to the beat this song's beat remove correction detect again measure exactly measure with the music fix a late speaker slider" },
  { category: "playback", label: "Output buffer", target: "output-buffer", keywords: "latency airplay network sink stutter choppy dropouts underrun buffer size audio device" },
  { category: "playback", label: "Play on arrow-key selection", target: "auto-preview-setting", keywords: "auto preview keyboard arrow keys selected songs" },
  { category: "playback", label: "Recognize songs on radio", target: "radio-recognition-setting", keywords: "Enable radio track recognition radio recognition identify track song shazam" },
  { category: "playback", label: "Check for a new song", target: "radio-check-seconds-setting", keywords: "radio recognition faster interval seconds shazam how often identify" },
  { category: "playback", label: "Pause after Shazam refuses", target: "recognition-pause-setting", keywords: "radio recognition too many requests busy limit wait minutes 429" },
  { category: "playback", label: "Play radio stations on click", target: "radio-on-click-setting", keywords: "autoplay" },
  { category: "playback", label: "Include radio songs in playback history", target: "radio-history-setting", keywords: "listening history save" },
  { category: "playback", label: "Playback startup timeout", target: "playback-startup-timeout", keywords: "advanced playback startup time delay seconds slow start" },
  { category: "playback", label: "Prefer matched sources over playlist links", target: "playlist-source-preference-setting", keywords: "advanced override playlist track urls search for matches audio source" },
  { category: "playback", label: "Link albums to YouTube Music for faster, exact playback", target: "album-youtube-music-linking-setting", keywords: "advanced album crosswalk youtube music exact fast matching" },
  { category: "playback", label: "Song length difference for album playlists", target: "album-playlist-lengths", keywords: "advanced youtube album playlist length difference strict normal loose matching vinyl" },
  { category: "playback", label: "Prepare saved radio songs", target: "radio-source-preparation-setting", keywords: "advanced cache background playback" },
  { category: "playback", label: "Analyze loudness only while paused", target: "loudness-idle-setting", keywords: "advanced idle analysis cpu" },
  { category: "playback", label: "Opening a song’s source", target: "open-song-source-settings", keywords: "advanced pause source current position timestamp youtube soundcloud" },
  { category: "playback", label: "Audio analysis", target: "audio-analysis-settings", keywords: "advanced live bpm tempo musical key beat detection waveform spectrum" },
  { category: "playback", label: "Show live BPM", target: "live-bpm-setting", keywords: "advanced audio analysis tempo estimate" },
  { category: "playback", label: "Beat pulse", target: "np-pulse", keywords: "beats cover" },
  { category: "playback", label: "Beat ring", target: "np-ring", keywords: "beats bars" },
  { category: "playback", label: "Beat grid instead of the playback bar", target: "np-grid", keywords: "beats waveform" },
  { category: "playback", label: "Show half or double tempo too", target: "dual-tempo-setting", keywords: "advanced audio analysis live bpm beats" },
  { category: "playback", label: "Show live key", target: "live-key-setting", keywords: "advanced audio analysis musical key estimate" },
  { category: "playback", label: "Beat detection", target: "beat-detection-setting", keywords: "advanced audio analysis pulse ring beat grid effects light balanced accurate off cpu processing" },
  { category: "playback", label: "Radio delay for beat matching", target: "radio-beat-delay-setting", keywords: "advanced audio analysis radio beat detection pulse sync later 5 10 seconds", desktopOnly: true, nativeOnly: true },
  { category: "playback", label: "Analyze streams ahead of playback", target: "np-analyze-ahead-setting", keywords: "advanced audio analysis now playing waveform beat grid look-ahead stream analysis memory ram preview" },
  { category: "library", label: "Liked Songs playlist", target: "playlist-settings-title", keywords: "liked songs heart playlist default" },
  { category: "library", label: "Keep playlist files (M3U) in sync", target: "playlist-mirroring-setting", keywords: "m3u8 mirror sync local copies files playlist" },
  { category: "library", label: "Keep older copies of playlist files", target: "playlist-snapshot-history-setting", keywords: "playlist history snapshots undo older copies database size" },
  { category: "library", label: "Search links in exported playlists", target: "playlist-export-settings", keywords: "playlist exports search links yt-dlp" },
  { category: "library", label: "Group editions when a source doesn't specify the release type", target: "group-unspecified-release-types-setting", keywords: "discography album ep single unknown unspecified merge editions grouping" },
  { category: "library", label: "Show catalog provider filter", target: "library-catalog-filter-setting", keywords: "advanced artists albums catalog source spotify musicbrainz discogs" },
  { category: "library", label: "Mark songs whose downloaded file is gone", target: "mark-missing-downloads-setting", keywords: "missing files streams online sources downloads" },
  { category: "library", label: "Playlist shortcuts", target: "playlist-shortcuts-settings", keywords: "advanced keyboard keys slots" },
  { category: "library", label: "DJ XML options", target: "dj-xml-settings", keywords: "advanced itunes rekordbox music folder exports", appOnly: true },
  { category: "library", label: "Listening history copy", target: "history-mirror-settings-title", keywords: "advanced listening history mirror playlist export copies", desktopOnly: true },
  { category: "library", label: "Enrich playlist tracks", target: "playlist-enrichment-setting", keywords: "advanced playlist enrichment missing details metadata catalog matches fill", desktopOnly: true, appOnly: true },
  { category: "library", label: "Playlist folders", target: "playlist-folders-title", keywords: "advanced local files m3u path directory" },
  { category: "library", label: "Backup & restore", target: "backup-settings", keywords: "Daily copies Weekly copies Daily weekly backups to keep Replace library history and settings playlistHierarchy.v1 automatic schedule archive import export reset factory settings recovery", desktopOnly: true },
  { category: "downloads", label: "Music folder", target: "music-directory-setting", keywords: "download destination path location directory save" },
  { category: "downloads", label: "Download folder layout", target: "download-layout-setting", keywords: "flat artist album playlist organize files" },
  { category: "playback", label: "Download from", target: "preferred-download-source", keywords: "primary preferred download source fallback order alternatives youtube soundcloud soulseek monochrome bandcamp" },
  { category: "playback", label: "Quality from other sources", target: "allow-lossy-setting", keywords: "fallback lossless lossy downloads format quality" },
  { category: "downloads", label: "Embed lyrics in downloaded files", target: "embed-lyrics-setting", keywords: "offline files tags" },
  { category: "downloads", label: "Tag new downloads", target: "autotag-title", keywords: "automatic tagging metadata fingerprint acoustid" },
  { category: "downloads", label: "Also try Shazam", target: "autotag-shazam-setting", keywords: "fallback advanced tagging fingerprint" },
  { category: "downloads", label: "Soulseek download policy", target: "soulseek-policy-settings", keywords: "advanced wait unavailable upgrade lossless" },
  { category: "connections", label: "Your radio stations", target: "guest-radio-stations", keywords: "guest radio selected stations" },
  { category: "connections", label: "Remove songs", target: "guest-remove-songs", keywords: "guest edit playlists" },
  { category: "connections", label: "Use your connected services for better matching", target: "guest-connected-services", keywords: "guest Spotify Discogs Last.fm metadata" },
  { category: "connections", label: "Songs converted at once for guests", target: "guest-conversions", keywords: "server conversion processor transcoding" },
  { category: "connections", label: "Artist and album pages", target: "party-catalog-pages", keywords: "party guests" },
  { category: "connections", label: "Lyrics", target: "party-lyrics", keywords: "party guests" },
  { category: "connections", label: "Beats and visualizations", target: "party-beats", keywords: "party guests" },
  { category: "connections", label: "Use AI to find songs", target: "guest-permissions", keywords: "guest party permissions Most AI requests a day matching limit" },
  { category: "connections", label: "Keep guest access open after restart", target: "guest-resume", keywords: "guest site page link qr always start launch startup automatically persistent same address code reboot" },
  { category: "connections", label: "Guests & parties", target: "guests-parties-title", keywords: "party guests invitation qr link sharing permissions defaults" },
  { category: "connections", label: "Devices & Sharing", target: "devices-sharing-title", keywords: "Listen only Trusted friend Downloads playlists and parties Sync library and connections Sync my library and sign-ins Sync saved sign-ins and keys Sync library history and settings Full access Allow all except deletion Delete things Allow deleting files and library items lan server start stop local network visible tailscale guest qr code party pairing sync" },
  { category: "connections", label: "Sync AI and setlist.fm keys", target: "sync-ai-key", keywords: "devices sharing sign-ins service address models translation OpenAI OpenRouter setlistfm concerts Sync AI key" },
  { category: "connections", label: "Spotify and YouTube accounts", target: "remote-account-title", keywords: "music accounts libraries sign in login playlist sync write access sidebar playlists show hide" },
  { category: "connections", label: "Subsonic", target: "subsonic-settings", keywords: "Use as fallback source Try other sources if this server fails navidrome strawberry server music library sign in login refresh fallback" },
  { category: "connections", label: "Jellyfin", target: "jellyfin-settings", keywords: "Use this server's Jellyfin key Connect with the server’s key Use as fallback source Try other sources if this server fails server music library sign in login show visibility refresh catalog fallback" },
  { category: "connections", label: "AI summaries & translation", target: "ai-connection", keywords: "services api key endpoint model openai openrouter" },
  { category: "connections", label: "Models for other tasks", target: "ai-task-models", keywords: "ai model lyrics translation word explanations song matching artist information" },
  { category: "connections", label: "Write missing artist information with AI", target: "ai-artist-texts", keywords: "biography about the artist unknown automatic" },
  { category: "connections", label: "Lyrics translation", target: "lyrics-translation-connection", keywords: "Translation service Google Translate free first AI fallback shared connection may cost money If that fails use Nothing language translate google ai" },
  { category: "connections", label: "Soulseek / slskd", target: "soulseek-connection", keywords: "Nothing is shared Burrata sharing is off Other shared folders may still be public server api key shared folder slots downloads" },
  { category: "connections", label: "Discogs", target: "discogs-connection", keywords: "personal token api key catalog onetagger metadata" },
  { category: "connections", label: "Last.fm", target: "lastfm-connection", keywords: "api key artist top tracks popularity" },
  { category: "connections", label: "AcoustID", target: "acoustid-connection", keywords: "api application key fingerprint recognition" },
  { category: "connections", label: "Keep new keys for this session only", target: "credential-session-setting", keywords: "credentials secure store keyring session" },
  { category: "connections", label: "Other connection options", target: "connections-advanced", keywords: "advanced pairing spotify durations repair diagnostics" },
  { category: "connections", label: "Browser companion", target: "browser-companion-title", keywords: "extension firefox chrome chromium import charts", appOnly: true },
  { category: "connections", label: "AI assistants (MCP)", target: "assistant-settings-title", keywords: "mcp assistant command automation", appOnly: true },
  { category: "connections", label: "Assistant permissions", target: "assistant-permissions-settings", keywords: "Allow downloads and audio analysis Allow playback and playlist changes Allow playback and library changes Allow library and settings management mcp assistant automation playback downloads allow", appOnly: true },
  { category: "advanced", label: "Check for new Burrata versions", target: "burrata-update-setting", keywords: "about updates GitHub releases check now" },
  { category: "advanced", label: "YouTube playback (yt-dlp)", target: "release-setup-title", keywords: "youtube support unavailable denied audio playback diagnostics 403 update nightly" },
  { category: "advanced", label: "Playback reports", target: "playback-diagnostics-settings", keywords: "diagnostics debug export log errors trace" },
  { category: "advanced", label: "Bundled audio tools", target: "tool-setup-title", keywords: "included tools ffmpeg ffprobe yt-dlp ytdlp javascript runtime deno node dependency custom path" },
];

function words(value: string): string[] {
  return value.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? [];
}

// Browser-only targets never enter the desktop automation catalog.
export function browserSettings(page: import("./page-capabilities").AppCapabilities, phone: boolean, fullscreen: boolean, touch: boolean): Setting[] | undefined {
  if (page.hostTools) return undefined;
  const rows = settings.filter(({ target }) => ["appearance-theme", "appearance-print-theme", "appearance-font", "animations-setting"].includes(target)
    || (target === "appearance-hide-sidebar" && !phone)
    || (page.beats && ["dual-tempo-setting", "np-pulse", "np-ring", "np-grid"].includes(target))
    || (target === "np-side-lyrics-setting" && page.lyrics && !phone))
    .map(row => row.target === "np-side-lyrics-setting" ? { ...row, category: "playback" as const } : row);
  rows.push({ category: "general", label: "This device's name", target: "guest-device-name", keywords: "browser device name" });
  if (phone || touch) rows.push({ category: "general", label: "Double tap on artwork", target: "artwork-gestures-title", keywords: "gestures sides skip" });
  if (phone) rows.push({ category: "general", label: "Rows", target: "row-gestures-title", keywords: "gestures swipe long press" });
  if (fullscreen) rows.push({ category: "general", label: "Full screen", target: "web-fullscreen", keywords: "fullscreen" });
  if (page.wordLookup) rows.push({ category: "playback", label: "Look up words in lyrics", target: "lyrics-lookup-setting", keywords: "dictionary meaning click tap" });
  return rows;
}

export function allowsSetting(rows: readonly Setting[] | undefined, category: SettingsCategory, target?: string) {
  return !rows || rows.some(row => row.category === category && (target === undefined || row.target === target));
}

export function findSettings(query: string, desktop: boolean, phone = false, native = true, app = true, engine = true, rows: readonly Setting[] = settings): Setting[] {
  const terms = words(query);
  if (!terms.length) return [];

  const matches = [];
  for (const setting of rows) {
    if (setting.desktopOnly && !desktop) continue;
    if (setting.wideOnly && phone) continue;
    if (setting.nativeOnly && !native) continue;
    if (setting.appOnly && !app) continue;
    if (setting.desktopWindow && inAndroidApp()) continue;
    if (setting.engineOnly && !engine) continue;
    const label = words(setting.label);
    const searchable = [...label, ...words(setting.keywords ?? "")];
    const matchesTerms = (tokens: string[]) => terms.every(term => tokens.some(token => token.startsWith(term)));
    if (matchesTerms(searchable)) {
      const relevance = label.join(" ") === terms.join(" ") ? 2 : Number(matchesTerms(label));
      matches.push({ setting, relevance });
    }
  }
  return matches.sort((a, b) => b.relevance - a.relevance).map(({ setting }) => setting);
}

/** Settings targets exposed to automation, in their settings-search order. */
export const settingsSearchTargets: readonly { target: string; category: SettingsCategory; desktopOnly: boolean }[] =
  settings.filter(({ uiOnly }) => !uiOnly).map(({ target, category, desktopOnly }) => ({ target, category, desktopOnly: desktopOnly === true }));

/** The settings-search entry for one target id, if it is available here. */
export function settingForTarget(target: string, desktop: boolean): { target: string; category: SettingsCategory } | null {
  const setting = settings.find(entry => !entry.uiOnly && entry.target === target);
  return setting && (!setting.desktopOnly || desktop) ? { target: setting.target, category: setting.category } : null;
}

/** Keep public navigation targets stable when their rendered controls change. */
export function settingsControlId(target: string): string {
  if (target === "appearance-print-theme") return "appearance-theme";
  if (target === "music-directory-setting") return "music-folder-setting";
  return target;
}
