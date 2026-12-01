# Claude spec (binding): automatic artist linking, a silent merge, and a clean header (design A). User-approved direction, 2026-12-01

The user wants fast merges and no distracting UI. Possible matches for an obviously same artist (Javier Ruibal: YouTube Music, Bandcamp and Discogs all "Possible match") are unacceptable.

## 1. Evidence rule (replaces the length-based tiers for *artist* identity)
Link a provider artist to the anchor (MusicBrainz or the already-linked identity) when the **normalized artist name matches** (diacritics and case folded, "&"/"and", "The") **and any one** of these holds:
- **X:** a direct cross-reference:
  - a MusicBrainz URL relation;
  - the provider page linking to an official site or another linked provider;
  - Discogs URLs on the profile;
  - a YouTube "- Topic" or official channel whose releases satisfy T2 below.
- **I:** a shared ISRC on any recording.
- **T2:** **two distinctive release titles** in common between the candidate's release list and the anchor's known releases (any linked provider). No year or length is required.
- **T3:** **three distinctive track titles** in common. No length is required.

**Distinctive** means a normalized title with ≥ 2 words or ≥ 6 letters, **not** on a generic list:
- Intro, Outro, Interlude, Live, Remix, Remixes;
- Greatest Hits, Best Of, Grandes Éxitos, Lo Mejor, Collection;
- Untitled, Demo, Single, EP, Album;
- Track N, Bonus, Instrumental;
- self-titled releases, where the title equals the artist name.

Bracketed suffixes ("(Remastered 2020)", "(Deluxe)", "(grabado en directo)") are stripped for the comparison only.

**Conflict guard.** Never auto-link when:
- two different candidate artists on the same provider both satisfy the rule (that stays ambiguous and unlinked); or
- the candidate is already linked to a different anchor.

**Never** link on the artist name alone.

## 2. Speed and behaviour
- **When an artist page opens:** verification runs **in the background, incrementally, per provider**. The page never waits for it.
  - Each candidate provider is verified **as soon as its release list arrives**, using the lists the page already fetches plus **at most one cached request per candidate provider**.
  - **There's no global cutoff.** A provider that arrives late (say at 8 s) is still verified and merged when it arrives.
  - **Limits:** a timeout per request (10 s) and concurrency 4.
  - A provider that times out or errors is retried quietly **in the background**: once after about 60 s while the page is open, otherwise on the next visit.
  - **Merges appear in place without disrupting the view:** new releases are inserted into the sorted discography with scroll position and focus kept, and no spinner or banner. At most a subtle count change ("50 → 63 albums").
- **On success:**
  - persist the link (the existing manual-link storage, with an evidence kind of X, I, T2 or T3 and the matched titles);
  - **merge that provider's releases silently into the shared discography**, using the existing edition grouping, **deduplicated by normalized title plus year** (or the track list) across MusicBrainz, Discogs, Spotify, YouTube Music and Bandcamp.
  - **This fixes the current duplicates:** *Sueño*, *Ruibal*, *Padre Coraje* and others each appear twice, from MusicBrainz and Discogs.
- **Cached:** later visits read the stored links instantly and re-verify in the background at most once every 7 days.
- **Discogs bug:** when the MusicBrainz record already references a Discogs artist (Javier Ruibal → 643508), that's an X link and must show as linked. Today the chip says "Possible match".
- **Unlink and "Not this artist"** stay available, and a user decision is never overridden by auto-linking.

## 3. UI (design A)
- **Remove the chip row above the header**, the "Find" buttons, the "MusicBrainz identity" label, and the raw provider error banners (the Last.fm 403 becomes an omitted section or a quiet one-line "unavailable" with a retry, with the detail kept in diagnostics only; investigate the 403).
- **The header shows small icons for linked providers only**, on one line with no wrapping. Clicking one opens that provider; the tooltip gives the evidence kind.
- **Unconfirmed candidates are never shown on the page.** They appear only under **⋯ → Sources**, along with Find on provider, link and unlink.

## 4. Fixtures
- **Javier Ruibal:**
  - YouTube Music and Bandcamp candidate release lists sharing ≥2 distinctive titles → linked;
  - the Discogs cross-reference → linked;
  - one merged discography with no duplicate albums.
- **A namesake:** "Javi Ruibal" with no shared distinctive titles → not linked.
- **Generic-only overlap:** only "Grandes Éxitos" and "Live" in common → not linked.
- **Ambiguous:** two candidates both pass → neither is linked.
- **Timing:**
  - the page renders before verification finishes;
  - a provider that arrives late (simulate 8 s) is still verified and merged;
  - a timed-out provider is retried in the background and merged on success;
  - scroll position is kept during a merge.
- **A user unlink** is respected on re-verify.
- **The UI:** no chip row, icons only for linked providers, no raw HTTP text.

**Gate:** a review request, then `burrata-dev check` and the matching preflight, then one gate. After that, Claude live-checks Javier Ruibal on the installed app.

## 5. REVISION (user-approved, 2026-12-01): relaxed rules, made configurable and testable
**The default rule set ("Balanced"):** link when the normalized artist name matches **and any one** of these holds:
- **X:** a cross-reference;
- **I:** a shared ISRC;
- **R1:** **≥1 distinctive release title** in common;
- **T2:** **≥2 distinctive track titles** in common;
- **U: unique name.** The exact normalized name matches; it's the **only** artist with that name in the provider's search results **and** in a MusicBrainz name search; and the name is non-generic (≥2 words or ≥8 letters, and not on a common-word list).

**Safety net for U links:**
- **Auto-unlink** when, after both catalogs load, there are zero shared titles **and** a clear mismatch signal: release years more than 15 years apart with no overlap, a different country or script where both are known, or a strongly disjoint genre or tag where both are known.
- A user's "Not this artist" decision is permanent.
- U never applies when ≥2 candidates share the name.

**Settings** (Settings → Library → Artist linking):
- **A preset:** **Strict** (X/I/R2/T3, the original rules), **Balanced** (the default, above), or **Relaxed** (Balanced plus U for names of 6+ letters, plus R1 without the distinctive-title length rule, keeping the generic list).
- **Advanced (collapsed):**
  - minimum shared releases (0–3);
  - minimum shared tracks (0–5);
  - allow unique-name links (yes or no);
  - distinctive-title minimum (word and letter counts);
  - auto-unlink on contradiction (yes or no).
- **Changing a setting re-verifies in the background.** User link or unlink decisions are never overridden.

**Testability (so we can tune empirically):**
- A **read-only automation tool `preview_artist_links(artist, settings?)`** returns every candidate per provider, with its evidence (matched titles, ISRCs, cross-refs, uniqueness, contradiction signals), and **what each preset would decide**. It **never writes links.**
- **Codex follow-up, after this lands:** `scripts/artist-link-eval`. It takes a list of artists (by default, a sample of the user's saved library artists via the read-only token), calls `preview_artist_links`, and writes a table of decisions per preset to `.cache/`. Claude then reviews it for false merges and misses, and picks the default. No writes.

**Fixtures added:**
- R1 and T2 each link;
- U links Javier Ruibal even with zero overlap;
- U is refused for "Mono" (generic) and when there are two same-name candidates;
- auto-unlink on contradiction;
- presets change the decisions;
- the preview tool performs no writes.
