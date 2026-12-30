# Burrata Matching Engine: Structure and Fragility Map

This is a read-only analysis of the current working tree. `recording_match.rs` has uncommitted Flexible-mode edits (`same_release`, `fresh_same_release_evidence`), and the map reflects them. All paths are relative to `/home/loki/projects/burrata/src-tauri/src/` unless noted. Line numbers can shift while the other agent keeps editing. Nothing was compiled or run. Any behaviour described as "derived" comes from tracing the code by hand.

---

## 0. Call graph (production)

```
playback_sources::resolve_serial (4686)
  ├─ per provider: acquisition.prefetch_playback_candidates_* (search; search_plan MAX_SEARCH_QUERIES=2)
  ├─ rescore_candidate_with_verified_aliases (legacy score_candidate) (5582)
  ├─ policy_matching::evaluate_with_[diagnostics_]trace_and_options  [Stage=Search] (5594/5608)
  │     └─ playback_match::assessment_with_trace_and_options (522)
  │          ├─ Spotify numbered-movement projection (Search only, 534-547)
  │          ├─ Discogs barcode / Spotify role-context projection → primary_credit_override
  │          └─ recording_match_context::assess_with_aliases_and_context (1960)
  │               └─ recording_match::prepare → build_comparison → assess_prepared_inner
  ├─ filter path.accepted() (Inspect|Accept), sort by playback_match::priority (5663)
  ├─ extract (≤2 attempts) → verify_with_playback_alias_context_traced (6568)
  │     └─ playback_match::verify_with_discogs_credit_variant_and_options_traced (1092) [Stage=Resolved]
  │          requires action == Accept (1260)
  └─ alias lookahead / Spotify canonical alias re-verify loops (5969-6110)
```

---

## 1. Parsing

### 1.1 `recording_identity::parse_recording_text` (recording_identity.rs:253-337)
- Inputs longer than 2048 bytes are not parsed and get `parsing_incomplete=true` (263).
- It repeatedly peels trailing annotations, up to 16 times (267). Splitters run in this order:
  1. `trailing_promotion_tags`: `" - #tag #tag"`, at least 2 tags, only after an explicit version (339-385).
  2. A balanced `(...)` or `（）` group.
  3. A balanced `[...]`, `［］` or `【】` group (matching.rs:111-157).
  4. `trailing_dash_version` (1234-1307).
  5. `trailing_feature_credit` (1313-1361).
- Each annotation is classified in this order (279-294):
  - **Presentation**: promo tags, or `is_presentation_label` (930-951). This is a fixed multilingual list: "official video", "lyrics", "官方mv", and others.
  - **SemanticVersion**: `parse_title(remaining).version` is Some, or the label is "original vocal/mix", "album version" or "main version".
  - **FeaturedCredit**: `parse_title(...).featured_credit`.
  - **Soundtrack**: `From "Work"` with quotes (794-815).
  - **Unresolved**: everything else.
- **EstablishedLabel** is never produced by the parser. `recording_match::prepare_observations` promotes an Unresolved annotation when its `label_key` equals `track.label` or the candidate's `meta.label` (recording_match.rs:2965-2977).
- 16 annotations with more still peelable sets `parsing_incomplete` (320-327).
- `normalized_title_key` = `normalize_title_ignoring_intraword_apostrophes(base_title)` (334-335).
- `title_without_recognized_annotations` removes every non-Unresolved span. When `parsing_incomplete` is set it returns the original text unchanged (221-232).

### 1.2 `parse_title` (852-908): the version vocabulary
- `explicit_recording_version` (1026-1065) covers:
  - A fixed word list.
  - `is_video_version`.
  - Localized live/acoustic labels (`localized_version_key`, 975-1008).
  - "live at/on/in", year-first live labels, "cover by/de/of".
  - Remaster labels (`remaster_version_key` 1189-1221: at most 4 words, optional 4-digit year).
  - Numbered remixes.
  - **Any label ending in " remix", " mix", " edit", " version", " cover" or " dub"** (1062-1064). "(Single Version)" and "(Spanish Version)" therefore become SemanticVersion.
- `trailing_dash_version` (1234-1307) needs a spaced dash. The label must be explicit, contain no brackets or "/", be ≤160 characters, or appear on a fixed whitelist (salsa/bachata/spanish/english version, and others).
- `trailing_feature_credit` uses markers featuring/feat./feat/ft./ft/w/. A marker needs whitespace before it and whitespace or `:-–—` after it. The earliest position wins (1327). Plain "with" is not a marker.
- `game_level_difficulty` is a special case for "Level N - Work (Hard)" (816-849).

### 1.3 Version categories and keys
| fn | line | purpose |
|---|---|---|
| `canonical_version_key` | 1092 | Normalizes synonyms (extended→extended mix, live version→live, acapella→a cappella, remaster keys) |
| `version_categories` | 1136-1174 | release / performance / mix / cover flags; drive the Flexible options |
| `is_release_version` | 1116 | remaster or "restored edition YY" |
| `recording_match::version_kind` | recording_match.rs:1940-1983 | Single coarse kind: live / remix / cover / radio edit / acoustic / … / edit |
| `recording_match::semantic_version` | 2106-2146 | Removes a repeated title prefix and the feature credit already in the title; maps original/original mix/album version/main version → "" |

### 1.4 Normalization (matching.rs)
- `normalize` (6-48): NFKC, lowercase, keeps alphanumerics and combining marks, maps every other character to a space, then collapses spaces. Accents are kept.
- `normalize_single_artist_name` (54-57): `&` → " and ", keeps symbols, falls back to the literal text when the key is empty.
- `normalize_title_ignoring_intraword_apostrophes` (74-107): drops intraword apostrophes and maps "C# minor" → "c sharp minor".
- `search_fold`, `title_search_fold` and `artist_search_fold` (recording_identity.rs:477-495) strip Latin combining marks (NFD U+0300–036F). The doc comment says they are "never an identity proof", but they are used as artist evidence in §2.4.
- `placeholder_title` (750-755): only "unknown", "data track" and "untitled data track".
- The legacy `score_candidate` (matching.rs:464-577) uses token coverage:
  - Score: title 40%, artist 30%, version 20%, duration 10%, plus 0.02 for official uploads.
  - Duration: tolerance is max(10 s, 3%); a difference over max(30 s, 12%) is a mismatch.
  - Confidence is "low" when title coverage < 0.6 or artist coverage < 0.5.
  - It still feeds `candidate.confidence`, which is used by `source_fallback` and by alias rescoring.

### 1.5 Classical titles (classical_movement_title.rs)
- **Catalogue regex** (124-136) covers Hob, MWV, BuxWV, BWV (Anh), HWV, TWV, SWV, WoO, RV, K/KV, D, L., Op/Opus, with optional sub-number and range.
  - Composer-implying prefixes are listed at 20-120. Op and WoO imply no composer.
  - `D` directly after "in" is skipped because it is a key, not a Deutsch number (231-236).
- **`classical_titles_equivalent`** (1000-1043):
  1. Tries the exact comparison first.
  2. Retries with a parent-work annotation removed, "(From Suite Bergamasque)" (1046-1064).
  3. Retries with vocal-number captions normalized, 'Messiah, Pt. 2: 45. Chorus "Hallelujah"' (1069-1093).
- **`classical_titles_equivalent_exact`** (1155-1207):
  - First checks numbered movements (1161).
  - Then dispatches on which side has a catalogue composer:
    - Both sides catalogued: `CatalogueCaption::compatible` (902-971). Catalogue keys and sub-numbers must match. The head must match, or both sides must use a unique catalogue with the same ordinal, a tail, and agreeing keys. Tail and arrangement must match.
    - Neither side catalogued: `PlainCaption` (738-772).
    - Only one side catalogued: `catalogue_free_caption_matches` (1101-1153).
- **`canonical_tokens`** (552-606):
  - Drops `no nr n nos num and und in`.
  - Maps German notes or modes (`h`→b, `b`→b flat, `-is`/`-es`), but only before dur/moll (522-569).
  - Translates German work types to English.
  - Turns Roman numerals i–xx and digits 1–99 into digits and strips leading zeros.
- **Numbered movements** (1226-1417):
  - A strict regex: `[Composer: ]Work [No. n] [in Key], CAT n: ORD. Tempo`. The work must contain a type from `WORK_TYPES` (1244-1273).
  - The composer may be omitted, or spelled differently when both spellings fit the catalogue composer.
  - `bwv_movement_titles_equivalent` (1421) requires an exact struct match.
- **Composer and credit handling**:
  - `credit_name_matches` (422-441): the surname must be present and every other token must be a credit word or a ≤3-character initial.
  - `KNOWN_COMPOSERS` holds 77 names (446-465).
  - `split_classical_composer_credits` (344-397) treats a requested credit as the composer if:
    - the title's catalogue implies that composer, or
    - the source declares it, or
    - it is the **first credit** and is a known composer or the caption's "Name:" prefix.
  - It returns `None` unless at least one composer and one performer remain.
  - On the observed side, "The X" is matched to the performer "X".

### 1.6 Credit parsing
- **`declared_credit_names`** (recording_identity.rs:11-61):
  - Reads `artistCredits`, then `catalog.artists`, then `remoteCatalog.artistRefs`.
  - Returns `None` if any row has a non-performer role.
  - The names joined with joinPhrase, or with ", ", " & " or " and ", must reproduce `track.artist`.
- **`RecordingIdentity::from_track`** (581-734):
  - ISRCs come from four fields. Disagreement sets `identifier_conflict`. A manual ISRC suppresses the nested ones (583-594).
  - `credits_complete` needs a verified exact source and `catalog.performerCreditsComplete==true` (672-682).
  - An `artistCount` that disagrees with the rows sets uncertainty (657-660).
  - `recordingRelations` add composer, performer and other roles (684-707).
- **Roles** (65-104): primary = artist, artist credit, primary, main, performer. Guest = featured, guest, additional performer. Non-performer = composer, conductor, lyricist, writer, producer, remixer.
- **Splitting**:
  - `split_credits` (recording_match.rs:1448-1476) splits on commas and feature markers.
  - `requested_credit_parts` also splits on " & " and " and ".
  - `split_corroborated_credits` (1484-1506) splits a request credit on `，、،×` or ` x|and|& ` only when every part appears in the observed names.
  - `expanded_credits` (1779-1808) splits a composite observed credit only when every piece is expected. It keeps whole names such as "Earth, Wind & Fire".
- **`structured_primary_credits`** (1727-1769): a manual artist edit wins. Otherwise it uses the primary-role credits. **It contains a hard-coded Traxsource track special case: "NOTHANKYOUU" → "NOTHANKYOU" (1754-1762).**
- **`declared_composer_names`** (1702-1726): `provenance.composers`, plus composer-role rows.

---

## 2. Comparison: `build_comparison` (recording_match.rs:3512-4748)

### 2.1 Inputs
- `chart_playback_identity` rewrites Beatport and Traxsource chart captures before comparison (matching.rs:239-333).
- `prepare_observations` (2948-3252) builds typed text, performer, identifier and duration observations, tagged by authority.
- A verified Soulseek filename replaces the metadata (`meta = Null`; 454-491).
- The candidate title is chosen from (3549-3599): game-level context, request-corroborated orientation, title-first filename, captured chart edition, bound catalog title, or `caption_track_title`, which splits the caption at the first part whose title key equals the request.

### 2.2 Dimensions
| Dimension | Agree | Conflict | Unknown | Lines |
|---|---|---|---|---|
| title | `title_key` equal (`base_title`: drops recognized annotations and feature markers, then normalizes and strips "official audio/video…"); search-fold equality when an orientation is used; scoped title alias; **classical match** | keys differ | empty key or unresolved annotation | 3785-3799, 695-745 |
| artists | `artist_match` (1809-1939), computed at three levels (Exact, Balanced, Flexible) | complete closed-world mismatch | missing guest or partial coverage | 4239-4268 |
| guests | requested guests found in caption features or names | named guest absent with other evidence | no requested guests (forced Unknown, 4199-4201) | 4140-4201 |
| version | request and candidate observation sets equal | conflicting observations on either side, or both non-empty and different | both empty, or candidate empty | 4271-4281 |
| runtime | `close`: \|a−b\| ≤ max(2 s, 2%·min) (258-260) | both known and not close | either missing | 4282-4289 |
| isrc | normalized ISRCs equal | different, or the request itself conflicts | either missing | 4295-4305 |
| work | workId linked | conflicting soundtrack "From X" (unless the recording is proven by binding or authoritative+ISRC) | — | 4486-4510 |

**How `artist_match` decides (1809-1939):**
1. Expected = primary + guests, after applying verified aliases.
2. Conflict if `request_credits_complete` and the candidate has an extra credit, or if the candidate is complete and a requested credit is missing.
3. A missing guest plus an extra credit is a Conflict; a missing guest alone is Unknown.
4. Agree on full coverage, when there are no extras, or the level is not Exact, or the recording is bound, or the request is open.
5. Exact level with extras gives Unknown.
6. Partial overlap gives Unknown; no overlap gives Conflict.

**Completeness:**
- `credits_complete` (4210-4213) is true when one of these holds:
  - Explicit `performerCreditsComplete` on a Monochrome or yt-dlp YouTube source (376-401).
  - Verified MusicBrainz credits (403-421).
  - A fresh release caption.
  - A fresh caption whose credits exactly equal the parsed names.
  - A bound catalog row plus a matching caption.
- `request_credits_complete` (4214-4218).

**Proof strength (4560-4567):**
- `RecordingIdentifier` when `verified_recording_binding` (MusicBrainz verified recordingId, or Bandcamp `strongBound`; 423-443) or ISRC Agree, with no request or catalog-id conflict.
- Otherwise `MetadataOnly`.
- `AudioFingerprint` is never produced here.

### 2.3 Flags that cause hard rejections
- `preview_too_short`: candidate ≤30 s while the request is >30 s, or `isPreview` (4292-4294).
- `full_album_content` (4527-4543).
- `catalog_id_conflict`: Monochrome `trackId` mismatch (4555-4559).
- `restricted`.
- `unverified_credit_hint`: "(by X)" (2098-2105).

### 2.4 Overrides that force artists to Agree after `artist_match`
Each override needs title Agree, runtime Agree and version not Conflict, plus its own conditions.

| Flag | Lines | Sets | Extra conditions |
|---|---|---|---|
| `isrc_bound_accent_performer_match` | 4311-4316 | Balanced, Flexible | ISRC Agree, open request, accent-folded one-to-one cover |
| `request_corroborated_caption_artist_match` | 4321-4326 | **all three levels, including Exact (4453-4457)** | "Title - Artist" orientation plus uploader match |
| `collaboration_caption_artist_match` | 4327-4335 | Balanced, Flexible | — |
| `verified_channel_accent_match` | 4339-4364 | Balanced, Flexible | verified YouTube channel |
| `album_accent_match` | 4375-4386 | Balanced, Flexible | — |
| `catalog_collaboration_accent_match` | 4403-4424 | also Exact if bound or ISRC Agree | **Traxsource requests only** |
| same-release performer superset | 4458-4485 | Flexible | **in-flight edit**; release evidence from `fresh_same_release_evidence` (3459-3510) |

- **Topic channel**: a `"<X> - Topic"` uploader adds X to `names` whenever X equals a requested credit (4114-4137).
- The uploader-match rule `uploader_matches_request_artist` (2561-2585) compares the accent-folded uploader, also after stripping " official", " oficial" or " topic".

---

## 3. Policy: `assess_prepared_inner` (4785-5570)

### 3.1 Modes
`MatchLevel::policy` (108-131):

| Policy flag | Exact | Balanced | Flexible |
|---|---|---|---|
| `require_structured_credits` | true | false | false |
| `allow_missing_guest_evidence` | false | false | true |
| `allow_identified_alternatives` | false | false | true |
| `allow_catalog_runtime_exception` | false | true | true |

`require_structured_credits` is misnamed. It actually:
- forces Unresolved when runtime is Unknown with no ISRC or binding, or when a requested version is Unknown (5390-5395);
- adds Inspect gates (5423-5439).

`FlexibleMatchingOptions` (59-88):
- Defaults: `allow_other_releases=true`, every other `allow_*` false, shorter and longer limits 30 s.
- A `version` other than 1 falls back to the defaults (4791-4796).
- The options only matter at Flexible level, through `alternative`, `flexible_runtime_close` and `configured_length_conflict`.

### 3.2 Runtime tolerances
| Name | Formula | Lines |
|---|---|---|
| `close` (dimension) | ≤ max(2, 2%·min) | 258 |
| `timing_near` (Balanced variance) | ≤ max(2, min(3%·a, 8)) | 4966 |
| `flexible_runtime_close` | ≤ max(15, min(15%·a, 45)), **and** within the configured bounds if `allow_different_lengths` | 4955-4959 |
| `configured_length_alternative` | shorter ≤ `max_shorter`, longer ≤ `max_longer` | 4937-4954 |
| `runtime_only_extended_label` | printed vs request ≤1 s, request vs candidate ≤2 s (Traxsource only) | 4425-4435 |
| generated remix / omitted remixers | ≤1.5 s | 3912-3914, 3962-3964 |
| Spotify movement / Discogs barcode | ≤1.5 s | spotify_catalog_identity.rs:148, playback_match.rs:279 |
| MusicBrainz→Apple disc | ≤ min(1%, 3 s) | playback_match.rs:453-458 |
| Legacy Topic / provisional | 2 s / 7 s | playback_sources.rs:6993-6996 |

### 3.3 Exceptions and alternatives
- `balanced_runtime_variance` (4973-4977): runtime Conflict but `timing_near`, (authoritative and complete) or `topic_full`, and title, artist, guest and version agree.
- `balanced_search_variance` (4978-4983): the same, at Search stage only, for `playbackMusicCatalogCandidate`.
- Flexible-only, Resolved-only substitutes:
  - `unknown_version_substitute` (5028-5047)
  - `broad_unversioned_alternative`: needs all three of releases, performances and mixes allowed (5054-5079)
  - `known_release_alternative`: remaster vs remaster (5084-5109)
- Search-only: `known_release_search_inspection` (5112-5134).
- `same_release_one_sided_version`, Flexible (4912-4933): a version present on only one side becomes Unknown if it is not a mix or cover.
- `alternative` (5145-5172):
  - Needs a Flexible policy and an identified difference.
  - Each changed version component must belong to an allowed category (`category_allowed` 4994-5001, `changed_versions` 5012-5022).
  - Title must Agree.
  - Artists must Agree, or `allow_other_artists` must be on and credits complete.
  - Needs evidence: linked, explicit_alt, authoritative, bound, or complete.
  - Needs runtime eligibility.

### 3.4 Relationship ladder (5341-5373), first match wins
1. `hard_conflict` → **Unresolved** (5245-5265). Triggers:
   - catalog-id conflict, full album, restricted, preview, configured length conflict;
   - title Conflict or work Conflict;
   - artist, guest, ISRC or version Conflict that is not an alternative;
   - runtime Conflict that is not excused.
2. `alternative` → **Alternative**.
3. runtime-only extension, not identity-exact → **Probable**.
4. Filename caption match, not Exact level → **Probable**.
5. `enough && identity_exact`, no gloss, no unbound extra credits, guests OK → **Exact**.
   - `enough` = title-identity and artists Agree and guests OK (5266-5270).
   - `identity_exact` = (bound, ISRC Agree or runtime Agree) and the requested version Agrees and no filename source (5305-5310).
6. `enough && identity_exact` → **Probable**.
7. `balanced_open_credit_match` → **Probable** (5326-5340). Its `captured_distributor_collaboration` branch is Balanced-only.
8. `enough` plus (variance, catalog_ok, missing_runtime_ok, version Agree, or authoritative) → **Probable**.
9. `flexible_evidence` → **Probable** (5280-5293).
10. Otherwise → **Unresolved**.

After the ladder:
- Exact level demotes a multi-performer Exact result to Unresolved without completeness or an identifier (5379-5389).
- Any `uncertainty` forces Unresolved: parsing incomplete, an unresolved annotation without a gloss, an empty key, or conflicting versions (5485-5513).

### 3.5 Action ladder (5396-5478)
- Hard conflict → Reject.
- **Search stage: Inspect if title Agree and (artists ≠ Conflict or alternative); otherwise Reject.** Search never yields Accept.
- Resolved stage:
  - Candidate has a version kind the request lacks → Reject.
  - Requested version but candidate has none → Enrich.
  - Exact-only Inspect gates.
  - Then by relationship:
    - Exact → Accept.
    - Probable → Accept only under catalog_ok, missing_runtime_ok, variance, runtime-only, open-credit, gloss, filename, or Flexible evidence; otherwise Enrich.
    - Alternative → Accept.
- `requires_fresh_credit_evidence` downgrades to Enrich (5479-5484).
- `alternative_kind` (5517-5550) and `alternative_rank` (5597-5653) order alternatives Release < Performance < Remix < OtherArtist.

---

## 4. Source-specific paths

### 4.1 playback_match.rs
- **Search gate** `candidate_gate_result` (718-744): only Inspect or Accept passes.
- **Priority tuple** `priority` (779-835):
  - Starts with source preference: alternative, then identifier, then album locator, then recording locator.
  - Then relationship, action, alternative category, proof.
  - Then |Δduration|, Flexible only.
  - Then the presenter hint, ambiguity count, path, and Topic.
- **`assessment_with_trace_and_options`** (522-581):
  - At Search, a Spotify numbered-movement caption is projected onto the Spotify title **with no roster check** (534-547).
  - Otherwise it tries a Discogs barcode projection (245-351), then a Spotify role-context projection (223-243). Either supplies a `primary_credit_override`.
- **`verify_…_and_options_traced`** (1092-1303):
  - The fresh extractor's ID and title must match.
  - Pinned non-Bandcamp sources skip identity checks (`required=false` → `ExplicitSource`, 1176-1181; requirement at playback_sources.rs:5857).
  - `catalog_context_matches_request` (youtube_recording_metadata.rs:181-194).
  - MusicBrainz→Apple classical disc proof (444-520), else Discogs barcode, else the Spotify numbered movement (Resolved needs `youtubeGeneratedAlbum`, `artistCount` and an exact generated-credit set equal to the fingerprint, 374-416), else role context.
  - **Requires `action == Accept`** (1260).
- **Duplicate:** `verify_with_discogs_credit_variant` (900-1061) is a near-copy that ignores options and every projection. Production calls only the traced variant; the copy is used by tests.

### 4.2 Spotify
- `spotify_artist_credit_fingerprint` (spotify_catalog_identity.rs:25-137) needs an unmodified exact Spotify track, matching remote and catalog sidecars, an artist join equal to `track.artist`, and consistent ISRCs.
- `is_numbered_movement` (173-185) is narrow:
  - only symphony, concerto, sonata, quartet, suite;
  - only op, bwv, hwv, rv, k, kv;
  - only ordinals I–VI.
- `spotify_role_context::performer_names` (211-260) returns empty unless every billed artist has a role row. Catalogue-implied or first-billed known composers are exempt.
- `project_candidate_artists` (266-366) tags candidate rows with performer or non-performer roles, using unique exact-name matches.

### 4.3 Alias context: `recording_match_context::assess_with_aliases_and_context_impl` (1987-2570)
- A known ISRC is injected into the request (2001-2004).
- A candidate ISRC that belongs to a verified MusicBrainz runtime variant is copied into the request (2006-2024).
- Soulseek folder-artist fast path (2044-2056).
- **Best-of-N:** each alias variant is assessed with verified, lexical or plain credits, and the lowest `priority` wins (2059-2103).
- MusicBrainz credit variants (2104-2151), runtime-variant release credits (2152-2189), scoped name aliases and scoped occurrence title aliases follow.
- At the pipeline level, `verify_with_playback_alias_context_traced` (playback_sources.rs:6568-6598) adds an exact direct Bandcamp check and a Discogs credit variant derived from the fresh caption's flat artist.

### 4.4 Post-extraction checks (playback_sources.rs)
- Pinned YouTube and SoundCloud need `fresh_candidate_audio_identity_matches` (5947).
- On failure there are up to three re-verify loops:
  - catalog alias lookahead (5969-6035);
  - Spotify alias wait or canonical lookup (6036-6110).
- A final rejection queues `plausible_artist_alias_block` for the alias retry pass (6133-6146).

---

## 5. Pipeline: playback_sources.rs

- **Budget:**
  - `PLAYBACK_RESOLUTION_DEADLINE` 20 s (301); next-track discovery 45 s (304).
  - Each provider's slice is "remaining minus a 4 s rescue reserve per later provider" (`provider_opportunity_budget` 238-242).
  - At most 2 extraction attempts (310; `validate_candidate_attempt_limit` 1141-1148).
- **Order:** local asset, radio, then the preferred provider (default youtube) plus `source_fallback::provider_order` (4814-4836).
  - Bandcamp is dropped when ineligible.
  - Monochrome's lossless resolver runs first when it is preferred (4974-5038).
- **Per provider:**
  1. Search (5414-5559).
  2. Legacy alias rescore (5582).
  3. Policy Search gate (5594-5620).
  4. Remember alias-retry candidates (5634-5639).
  5. Competing-version guard (5643-5659).
  6. Sort by priority (5663).
  7. Alias-lookahead trigger (5666-5720).
  8. Extract and verify loop (5834-6180).
- **Alias retry pass:** re-evaluates collected candidates with the newly learned aliases (5060-5114). It may also run one spare search under an alternate artist name (5115-5200).
- **Where Probable is accepted:** only in `assess_prepared_inner`'s action ladder, which differs by mode (§3.5). The pipeline accepts nothing that is not `Accept` at Resolved.
- **Other assessment callers with different policies:**
  - `download_verification.rs:190` downgrades Flexible to Balanced for verification.
  - `crates/burrata-providers/src/monochrome_resolver.rs:362` calls `recording_match::assess` with default options and **no alias context**.

---

## 6. Tests and the release gate

- `scripts/check_playback_matching.py` runs:
  - contracts;
  - the stage-5 python tests;
  - matrix validation;
  - `cargo fmt`;
  - the `matching-audit` tests and the `stage5-matrix` binary (`src-tauri/tests/fixtures/recording-match-stage5-matrix-v1.json`: 20 cases plus metamorphic tests);
  - the `heldout-matching` run over `docs/fixtures/recording-match-stage5-heldout-catalog-v4.json`.
- `scripts/heldout-matching/src/main.rs` (1-231):
  - Compiles only `matching`, `recording_identity`, `classical_movement_title`, `recording_match`, `youtube_recording_metadata`, `search_plan` and the Spotify modules.
  - Calls `recording_match::assess[_with_options | _with_scoped_artist_name_alias]` for every stage × mode cell and compares relationship, action and proof.
- The v4 fixture holds **5 held-out cases plus 3 policy probes** (48 cells). All use a synthetic `provider:"fixture"` carrier with MusicBrainz-style `sourceMetadata`. Cases:
  - Crazy in Love with the same ISRC via a spelling alias;
  - Metallica "One" vs U2 "One";
  - the no-rap edit missing the guest;
  - a live alternative;
  - a U2 radio edit;
  - probes for a missing duration and for a live performance with and without explicit options.
- **The gate does not exercise:**
  - `recording_match_context` (aliases);
  - `playback_match` projections;
  - the pipeline's ordering and budgets;
  - YouTube, Topic, Soulseek or Traxsource paths.
- Unit test counts (`#[test]`):

| File | Tests |
|---|---|
| recording_match.rs | 96 |
| recording_match_parser_regressions.rs | 38 |
| recording_identity.rs | 33 |
| playback_match.rs | 29 |
| recording_match_pattern_tests.rs | 25 |
| classical_movement_title.rs | 12 |
| recording_match_classical_tests.rs | 10 |
| recording_match_context.rs | 10 |
| recording_match_same_release_tests.rs (new, untracked) | 8 |
| recording_match_corpus.rs (JSON corpus) | 2 |

---

## 7. Fragility hotspots

**Decisions resting on one string rule**
- `PlainCaption` makes title Agree for **any** caption, not only classical ones, once a requested credit or a known composer is stripped as the "Name - " prefix. It compares `canonical_tokens`, which drop in/no/and/n and map numerals. Title Agree also suppresses `UnresolvedAnnotation` (3763-3765, 3787).
- The suffix catch-all ` version`/` mix`/` edit` (recording_identity.rs:1062) turns any "(X Version)" into a SemanticVersion. That produces a VersionConflict, or a Reject when the request has no version (5409-5415).
- `conflicting_semantic_observations` returns true for any two distinct non-mastering values, including two whose facet is unknown (976-1008).
- `"<X> - Topic"` suffix and uploader-name matches count as performer evidence (4114-4137, 2561-2585).

**Asymmetric rules**
- The candidate's own `meta.label` can promote its own Unresolved annotation to EstablishedLabel (2965-2976, 1034-1037).
- `fresh_same_release_evidence` passes vacuously when the candidate has no release date (3504-3509).
- In Flexible, a missing *request* runtime is accepted without `allow_unknown_length` (5292-5293). A missing *candidate* runtime needs it (5271-5279).

**Search-stage and resolved-stage divergence**
- Search admits on title plus "artists not Conflict" (5404-5408). The Spotify movement and Discogs projections skip roster checks at Search. Several paths exist only at Resolved or only at Search (§3.3).

**Rules for one provider only**
- Traxsource: `catalog_collaboration_accent_match`, `runtime_only_extended_label`, the Sambei hard-code (1754-1762).
- `bwv_movement_titles_equivalent` runs only for `track.provider=="musicbrainz"` (3689).
- `captured_distributor_collaboration` applies at Balanced only (5330).
- Monochrome `catalog_id_conflict`.

**Inconsistencies between modes**
- §8 items 3–5.

---

## 8. Top 10 fragility risks (ranked)

1. **The general-purpose classical title path loosens pop titles.**
   - `classical_catalogue_match` is not limited to classical requests: classical_movement_title.rs:738-772 and 552-606; recording_match.rs:3749-3762 and 3787.
   - When every caption is "Artist - X" and "Artist" is a requested credit, `PlainCaption` sets title Agree using tokens that drop in/no/and/n and equate numerals.
   - Derived example: request "In My Life" vs caption "<Artist> - My Life".
   - It also clears the unresolved-annotation guard.

2. **The Search gate is title-only and the extraction budget is 2.**
   - Search action is Inspect whenever title Agree and artists are not Conflict (recording_match.rs:5404-5408). The gate passes Inspect (playback_match.rs:723-735).
   - Only 2 attempts exist (playback_sources.rs:310, 1141).
   - Wrong-but-plausible candidates can use up the budget. Ranking (playback_match.rs:779-835) is the only defence.

3. **Flexible unknown-length acceptance ignores `allow_unknown_length`.**
   - `flexible_evidence` accepts `target_runtime.is_none() && candidate>30s` with no completeness requirement (recording_match.rs:5289-5293).
   - The option gates only the candidate-missing case (5271-5279).
   - Balanced's analogous path requires `credits_complete` (5297-5304).

4. **`allow_different_lengths` is non-monotonic.**
   - Turning it on makes `flexible_runtime_close` require `configured_length_alternative` (4955-4959).
   - Anything outside the bounds becomes a **hard** `configured_length_conflict` (4962-4965, 5249).
   - With tight bounds this rejects candidates that the same mode accepts with the option off (15 s/15% tolerance).

5. **The competing-version guard is effectively dead.**
   - `AlternativeVersionHistory::observe` only considers `Alternative` relationships (playback_sources.rs:6862-6865).
   - Those exist only in Flexible (recording_match.rs:5145), but the guard is skipped when the level is Flexible (playback_sources.rs:5083-5086, 5643-5646).
   - Flexible can therefore extract an arbitrary member of a set of distinct editions, which the guard's comment (6847-6849) says it must not do.

6. **Alias best-of-N selection.**
   - Each verified or lexical alias variant is re-assessed and the best `priority` wins (recording_match_context.rs:2059-2103, 2186).
   - Runtime-variant credits can replace the result even when priority is not better (2180-2186).
   - More aliases mean more chances to hit Accept. None of this is gate-tested.

7. **Uploader display names count as artist proof.**
   - The request-corroborated orientation sets `artists_exact = Agree` even in Exact mode (recording_match.rs:4453-4457), based on an accent-folded uploader or channel name (2561-2585).
   - A Topic-channel name is added to `names` (4114-4137).
   - Channel names are self-declared.

8. **Provider and level special cases, and Monochrome ignoring options.**
   - The hard-coded Sambei credit fix (1754-1762).
   - Traxsource-only accent and extended-label rules (4403-4435).
   - Balanced-only distributor collaboration (5330).
   - MusicBrainz-only BWV equality (3689).
   - `crates/burrata-providers/src/monochrome_resolver.rs:362` assesses with default options and no alias context. Flexible settings and aliases do not apply to the lossless path.

9. **Fragile version and annotation vocabulary.**
   - The suffix catch-all (recording_identity.rs:1062-1064).
   - `version_kind` takes the first match ("live" wins over "remix", recording_match.rs:1940-1983).
   - Candidate-supplied `label` legitimizes unresolved annotations (2965-2976).
   - The `_ => true` conflict rule (976-1008) pushes unknown edition text into ConflictingCandidateVersions or VersionConflict, depending on which field it arrived in.

10. **Duplicated matchers and narrow gate coverage.**
    - The legacy `score_candidate` token-coverage confidence (matching.rs:464-577) and `source_fallback` predicates still decide alias rescoring and alias-retry eligibility (playback_sources.rs:6639-6655, 6680-6725) and the Topic tie-breaker (playback_match.rs:801).
    - `verify` is duplicated (playback_match.rs:900-1061 vs 1092-1303).
    - The Spotify movement projection runs at Search without roster proof (534-547 vs 374-416).
    - The held-out gate is 8 synthetic MusicBrainz-shaped cases against `recording_match` alone (scripts/heldout-matching/src/main.rs:1-25, 90-195).

---

## 9. Evidence added after the matching corpus (playback reliability)

- **Search query operators** (`search_plan::neutralize_search_operators`): a word starting with `-` is sent without the hyphen ("-M-" → "M-"), because YouTube treats it as an exclusion. Credits with ≥4 declared performers spend the second query on lead performer + title. Identity fields are unchanged.
- **ISRC crosswalk** (`isrc_crosswalk.rs`): `api.deezer.com/track/isrc:<ISRC>`, cached 30 days (7 days for not-found). MusicBrainz requests wait ≤1.5 s; other requests use the cache and refresh it in the background. Used only when the Deezer runtime agrees (≤ max(3 s, 2 %)), as one extra last YouTube query, and as album/position input for the album check below. Never identity proof.
- **YouTube Music album position** (`playback_sources::confirm_youtube_music_album_position`): when a candidate came from a YouTube Music album row (`albumBrowseId`, `catalogAlbum`) equal to the requested album and a position is known (request track number on disc 1, or the crosswalk), the existing bounded `youtube_music::album_tracks` page must list the same video exactly once at that slot with runtime ±2 s. Only then the fresh metadata gets `youtubeMusicAlbumPosition`, which `fresh_same_release_evidence` reads like `topicAlbum`.
- **AcoustID fingerprint** (`acoustid_verification.rs`): only when the Resolved verdict has metadata-only blockers (`metadata_only_blockers`: title and runtime agree, no conflict reason). ≤3 s, ≥4 s playback reserve kept, global limiter ≤2 req/s with doubling backoff on 429/5xx, one fingerprint at a time, verdicts cached permanently per (source id, MBID or request fingerprint). Confirms on the requested MBID, or a recording whose title, artist and runtime agree; upgrades to `ProofStrength::AudioFingerprint` + Accept. Warm replays consult the cache only.
- **Play anyway**: after a `recording_identity_mismatch` (or a deadline), `lastSourceFailure.playAnyway` offers the first extracted candidate with metadata-only blockers; without one, the first search-stage near-miss (`SourceTrace::remember_search_near_miss`: title and runtime agree, no conflict, artists may be unknown) that was never extracted. An extracted candidate's Resolved verdict or extraction failure always supersedes its search verdict, and hard conflicts are never offered. A retry that never reaches the offered candidate keeps the offer; success, another failure category or a hard conflict on that candidate withdraws it. Choosing it stores `playback.user-chosen-source.v1/<track id>` (`userChosen:true, verified:false`); later resolutions play that exact video as an explicit source. YouTube only. MCP: `choose_play_anyway_source {trackId, candidateId}` and `clear_user_chosen_playback_source {trackId}` (Manage).
- **Search-result pre-resolution reuse** (`search_result_preparation`): a successful background resolution keeps its `ResolvedSource` in memory for 20 minutes, keyed by track ID, recording identity fingerprint and matching level. The next foreground request for that exact track (no explicit selection, no excluded failed sources, not a preload) starts from it once (`search_result_prepared_source` event); replays use the ordinary caches. Background resolutions use operation IDs `preparation:search-result:<uuid>` and `preparation:radio-source:<uuid>`; diagnostics events carry `preparationKind` (`searchResult`, `radioSource`, `queueNext`, `webviewNext`).
- **Title rules**: a spaced `&` equals "and" in title keys; K-pop/J-pop/C-pop/Latin lyrics and MV labels (가사, 歌詞, 歌词, letra, paroles, MV, M/V) are presentation labels.
- **Album playlist or full-album video** (`album_fallback.rs`, `burrata_core::album_alignment`, `album_in_video`): the last step, only after every other one, the AI included, refused the song or found nothing. The album's track list is compared once with up to three YouTube playlists and, for songs those do not have, up to three full-album videos; the result is stored beside the album crosswalk for 30 days. A run of videos counts by itself, whatever else the playlist holds: at least 4 songs in order, 15 bits, and the artist named. A video needs chapters or a time list that agree with the track list. What plays from here is marked `albumSongSource` and `playbackOnly`, never saved as a verified source, and never used for downloads. It starts at once the next time; at most once a day the ordinary search (with the AI, if it is on) then runs again beside it, and a source it verifies plays from the next time on. A choice or "Not the right song" (the same `reject_ai_match` as for an AI match) is kept per album in the preference `albumSourceDecisions.v1`, which backups include. `playback_purpose::Purpose` says what a lookup is for: only listening uses unverified sources, foreground guest playback can ask under the server's permissions.

---

## 10. "Use AI to help find songs" (`playback_sources/ai_match`)

Off by default. The rules above always search first and a match they verify always wins until playback starts.

- **When:** by default as soon as the first checked search results hold nothing the rules could accept (`NothingFits`), beside the normal search, after 10 s when something fitted but nothing plays yet (1 of 108 played songs took longer), and in any case when the rules refuse everything. "Start AI matching" also offers fixed times (1 to 25 s, less with a shorter start timeout) or only after the normal search has failed. In the cold run of 25 November 2026 none of the 97 played songs that reached a results check would have caused a request; 25 of 34 refused songs would, at a median of 3.9 s instead of after the final refusal.
- **Empty searches:** a confirmed empty first page can trigger a request while ordinary search continues. The service must answer zero for an empty list and may give other search words. A timer alone still waits for results. The second search needs at least half a second plus four seconds left for opening and playback. It runs for at most five seconds.
- **What the answer does:** a numbered choice always plays marked, only after the ordinary search gives up or the configured wait expires. Separate search results found with other spellings can still pass the ordinary rules against the original request. Those rules have not changed.
- **What is sent:** title, artist, album, year, track number, version, length, catalog aliases and up to four neighbouring tracks. Each numbered upload gives its source, title, channel or artist, album if available and length. Where available, Burrata includes artist, album artist, release year, version, disc and track numbers, up to five SoundCloud genres or tags (40 characters each), and short descriptions for the first 20 results (160 characters each, without links or email addresses). Search descriptions stay in memory. These details can rule a choice out but cannot establish a match. Tags and descriptions are dropped before uploads. A Topic suffix is identified as such. Up to 60 uploads fit within 24,576 bytes including the prompt and JSON escaping. Artist evidence and close lengths come first, with near-duplicates and implausible lengths last. An unknown spelling alone does not exclude an upload. Answer numbers refer only to the actual transmitted list.
- **Sources:** the preferred streaming service and enabled playback fallbacks can supply YouTube, SoundCloud, Monochrome catalog tracks and eligible public Bandcamp tracks with page metadata. Monochrome verification and session checks still apply. With “Prefer my library copy”, visible Jellyfin and Subsonic catalogs can also supply tracks when the quality setting allows unknown formats. Only matching metadata leaves the device for these copies. Server references stay local. Playback checks the current account, fresh item and stream through the ordinary server lease.
- **Other spellings:** up to three title and artist pairs in either direction, including romanisations, both Chinese scripts and translated titles. Catalog spellings precede successful local search words and model suggestions. Searches overlap. Bandcamp gets one discovery pass, YouTube one query or two if it is the only streaming source. A successful wording is remembered locally per track, with just the artist spelling reusable under the same catalog artist ID. Listener rejection removes it. These words never enter verified aliases, tags, library metadata or sync.
- **Identity checks** run before opening and on fresh metadata. A matching base title, independent performer credit and lengths within two seconds allow missing or different radio edit, album, original, single, remaster, official video, audio or lyrics labels. A generated name proves nothing. Conflicting recording codes, performers, named mixes, live versus studio, covers, instrumentals, karaoke and listener rejections still veto a choice.
- **Ties** between interchangeable uploads from the same source and credit go to the closest length after checking each contender. A closer length cannot substitute a live performance for a studio pick, even if the album permits either.
- **Radio songs** reuse the recognition clock’s length. For older songs, Burrata looks up the recording by ISRC on Deezer or song ID on Apple alongside radio catalog discovery. Unknown lengths still exclude AI.
- **Failures** on Monochrome sign-in leave other sources and AI available. A remembered album plays immediately. After refusal, new album discovery gets up to half a second and continues caching in the background without starting playback. Diagnostics record album wait and AI outcomes, times, counts and fixed refusal codes.
- **AI service errors.** Missing or invalid credentials, exhausted credit or key limits and unknown models pause new matching requests for ten minutes. Changing the AI connection or matching settings clears the pause. For HTTP 429, Burrata waits for Retry-After (one minute if absent). Search continues without waiting for AI. Service errors do not count as a song with no match. If a guest request loses its reply, gets an unreadable reply or encounters a server error, all guests wait one day before paying for the same recording again. A key, credit, model or rate-limit refusal releases the reservation. The owner sees the reason in playback and both settings hints. Guests see only that AI matching is unavailable.
- **Limits:** Owner playback has no daily matching cap. Service limits apply. Only one request runs at a time per song. Burrata remembers “nothing fits” for 7 days (1 day when the rules were still searching). Guests use the server's timing, model and checks when matching is on. “Use AI to find songs” defaults on for existing and new guests and parties. The host can turn it off per guest or party. “Most AI requests a day” is shared by guests and parties, defaults to “No limit” and resets at midnight UTC. Guest streams keep their own choices and failed uploads on the server. Public links never ask. Automatic downloads use the separate Soulseek policy below. Browser preloading can reuse a remembered choice without asking AI. During native playback, Burrata can ask once about the immediate next song in the last 30 seconds if there is no clear match. This may cost money. A guest-queued song can ask on the host only at playback, with the requesting session still authorized. The server keeps queue attribution for 30 days or as long as the song stands in the saved queue. Anonymous older entries cannot spend. A scheduled debit remains once only per song and service. After a failure or empty answer and its cooldown, one paid foreground retry is available for that recording. A prompt update expires old refusals while preserving cooldowns and spent retries. Changes to title, artist, length or album invalidate a refusal. Scheduled markers, cooldowns, guest attribution and listener rejections survive restart and same-device restore.
- **Afterwards:** marked `aiMatched` and `playbackOnly`; never a verified source, never synced, never used for downloads or tags: a download looks for a verified source of its own and refuses anything marked `playbackOnly`. "Not the right song" (`reject_ai_match`) leaves that upload out for this song for good, for the rules too, and searches again; every owner device that may control playback can say so, also without remote manage. The links a browser gets name the kind of source (`src`): when another source took its place the server answers 409 and the page asks for a new link, so the mark always belongs to what is heard.
- **Cost and models before the missing-label change** (40 refused or hard songs, December 2026, each asked with and without catalog facts; about 45 answers per model where a right upload was there, 37 where none was; the answers were checked by this code): GPT-6.2 Sol 37 right, 8 missed (about $0.0018 a request); Claude Sonnet 5.6 35 right, 8 missed ($0.0036); GPT-6 Luna 30 right, 13 missed ($0.00008). One wrong upload got through, an official video of another version, once with Sol and Luna and twice with Sonnet; the video check was widened after that. No different song got through. The checks were tuned on these same songs, so expect some errors.

### Soulseek download suggestions

With “Use AI to help find songs” on, the owner's open chooser can ask for help after the ordinary Soulseek results appear. Only the manual follow-up to `search_audio_sources` sets `soulseekHelp`. It reads the completed search from cache and skips the AI if the saved download rules accept a file. Guests and read-only callers cannot spend.

The same song matching service receives the requested artist, title, version and length. For up to 60 files in relevance order it receives the file name, last folder name, length, format and, when known, bitrate and lossless status. The names are untrusted data. Only a position in that list can become an “AI suggestion”. The chooser moves the row to the top without selecting it. Closing or replacing the search discards late answers. You still choose the file and press Download.

If there are no files, one request can supply up to three alternate spellings to search in order until a search finds files. These words never become aliases or tags. Only then can there be a second request to suggest a file. Requests may cost money. Soulseek has no daily cap. Burrata reserves each question before sending it. It remembers the outcome for seven days, or one day after a server error or an interrupted or unreadable response. Reordering the same files does not change the question. The saved choice identifies a specific file locally. An admitted download keeps its authorization for the life of that job.

Automatic source selection, watches and fallback can use the choice only after the ordinary rules find no acceptable file. Existing permissions, lossless requirements, transfer limits and file size checks still apply. AI choices cannot replace library files or perform upgrades. Burrata checks the measured length and embedded tags before writing tags and runs staged recognition when enabled and available. Contradictory files are refused for that song. An unconfirmed file has its own Soulseek identity and the label “Matched by AI, not verified”. It supplies no verified recording fingerprint, automatic merge or reusable source proof.
