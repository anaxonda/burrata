# Claude spec (binding): playback source acceptance fixes, 2026-12-01

These come from the user's live reports on 2026-11-30, traced from diagnostics:
- Lamomali *Bel ami*, operation `native-be2a5ad4`;
- *Mi Gente*, operation `8bb3a1d7`;
- *De Tu Casa a la Mía*, operation `29273b9c`;
- the *El Diapazón* chapter.

Implement on a dedicated branch `playback-acceptance` with focused fixtures. **Every change keeps the existing rejections for namesakes, live and remix versions, and wrong editions.** Each section lists the fixtures that must accept and must reject.

## S1. Exact YouTube Music album selection is accepted (the user's rule)
The user said: "if it is in the official yt-music album it should be accepted."
- **Scope:** a track the user selects from an official YouTube Music album page (`exact_youtube_music_selection`, with the album browse ID known).
- **Rule:** the selected video ID is accepted whatever the length difference from the catalog. The 2 s gate in `explicit_youtube_metadata_matches` doesn't apply to this scope.
- **Preference order:**
  1. if the album data offers an audio-track counterpart whose length is within 2 s of the catalog, play it;
  2. otherwise play the selected video, and label it in Now Playing and Track Info with its real length ("music video version · 4:34").
- **Diagnostics:** always emit an `exact_selection_length_mismatch` event with the fresh and catalog durations (no silent rejection).
- **Fixtures:**
  - *De Tu Casa a la Mía* (catalog 235 s; video `kCaRsCZSlXQ`, 274 s) → plays, labelled;
  - a matching album track → unchanged;
  - an unpinned search candidate at 274 s against 235 s → still rejected.

## S2. Topic and official uploads with complete credits aren't held at `ParsingIncomplete`
- **Case:** `sgmPxoES4r8` (*Bel ami*), Topic upload; title, primary artist and runtime agree (228 against 228.001 s); 4 extra performers; `parsing_incomplete` → Unresolved → no proof.
- **Rule:** in `recording_match.rs`, for a candidate whose `topic_full` or full extractor metadata (`ytDlpFullInfo`) **and** a channel ID are present, a `parsing_incomplete` that comes *only* from the candidate's multi-artist credit line, or an uncertain request credit source, doesn't block acceptance when **all** of these hold:
  - title agrees;
  - the requested primary performer(s) appear in the candidate's credits, with no missing performers;
  - runtime is within 2 s, or 1% for tracks over 200 s;
  - version doesn't conflict, and there's no identifier conflict;
  - extra performers are allowed only if the candidate's version is plain, with no live, remix, edit, acoustic, cover or karaoke markers.
  
  Record proof kind `topic_credit_superset`.
- Add a diagnostics field naming **which** text was incomplete (request or candidate, and the field).
- **Fixtures:**
  - this exact *Bel ami* trace → accept;
  - the same with a "(Live)" title → reject;
  - a namesake artist with the same title → reject;
  - a missing primary performer → reject.

## S3. An audio-only track with an exact length isn't gated out at search
- **Case:** the *De Tu Casa a la Mía* fallback search had the official 3:55 audio track (album art, correct credits), yet `eligible: 0`. Reproduce it from the recorded candidate rows (`candidate_gate_evidence_rows` in operation `29273b9c`) and fix the gate predicate that excluded it.
- **Fixture:** that row → eligible.

## S4. Try the recorded acquisition source first when the local file is gone
When `reconcile_stale_local_asset` drops a missing asset and the track has `provenance.acquisition`, try that exact source as the **first candidate**. It goes through the normal identity verification (S2 included); it's never accepted blindly.
- **Fixture:** a Lamomali row with acquisition `youtube:2OY1SiTm6Kc` → tried first.

## S5. Duration is present before the first verification pass
- **Backfill:** fill a missing `durationSeconds` from the local asset record's stored duration, even when the file is gone. Do this as a one-time migration, plus on load. Record `durationSource: "asset"`.
- **Before resolve:** if the duration is still missing, run the catalog duration lookup **before** pass 1, bounded at 2 s. Never run a blind pass first.
- **Fixture:** a *Mi Gente* row with no duration and an asset holding 306.9 s → pass 1 verifies the SoundCloud upload.

## S6. A chapter track plays only its range
- A track with `provenance.chapter` (start and end) always gets `playback_range` derived from it, whether the local file is missing or it's played from its source.
- The duration reported is `end − start`.
- If the range can't be applied, fail, or show the **parent's** metadata. Never play the full parent under the chapter's identity.
- **Fixture:** *El Diapazón* (1556–1835 s; asset missing) → streams G2SCdfq4ZvA from 1556 s, stops at 1835 s, reports 279 s.

## S7. Honest terminal messages
- A local file that's gone and has no verified stream → "Your downloaded file is no longer on disk, and no matching online source was found", with Re-download, Locate and Choose a source.
- An exact YouTube Music selection that's still unplayable → name the actual reason (extraction timeout, length mismatch).

## Order and gates
- **Order:** S5 and S6 first (data correctness, no acceptance change), then S4, then S1, then S2 and S3.
- One review request per section. Each section's fixtures must pass in the push-triggered Linux run.
- After all sections, a live check on the installed build with the user's real cases: Lamomali, *Mi Gente*, *De Tu Casa a la Mía*, *El Diapazón* and *Pilentze Pee*.
