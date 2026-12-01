# Claude spec (binding): S8, accepted-candidate ordering and fallback within a provider

## Evidence (live check on installed main 0a049bb, 2026-12-01, resolution `3be23630…`, Lamomali "Bel ami", catalog 228 s)
- **The YouTube gate accepted two candidates:**
  - **ordinal 3**, `sgmPxoES4r8`, "Bel ami", 229 s: the Topic upload, gate `policy_probable`, `topicCanonicalMatch` true, artists, title and runtime all agree;
  - **ordinal 4**, `HjU4nGa-qnU`, "Bel ami (Live 2025)", 238 s: gate `policy_inspect`, runtime conflict.
- **Extraction ran on ordinal 4 first** (`extract_and_validate_start`, attempt 1), and the full identity check returned `proofKind:none`.
- **Ordinal 3 was never extracted.** The resolver moved on to SoundCloud (timeout) and Bandcamp (no match), then reported `recording_identity_mismatch` and offered "Play anyway". It used about 3.1 s of the 9.9 s budget.
- **S2 can't help here** because the right candidate was never examined. `incompleteParsingSources` on the extracted candidate was `["candidate:sourceMetadata.identityMetadata"]`, which S2 allows.

## Required behaviour
1. **Order the accepted candidates within a provider by evidence strength before extracting:**
   1. gate class: `policy_probable` / exact before `policy_inspect` before anything weaker;
   2. Topic, official or verified-artist before other uploaders;
   3. runtime agreement before runtime conflict;
   4. no version marker before a version marker (Live, Remix, Edit, Acoustic, Cover, Karaoke, "Live 2025" and so on) **when the request has no version**;
   5. then the original ordinal.
   
   The ordering must be stable and deterministic.
2. **A version marker on the candidate that's absent from the request is a version conflict:** reject, or at least never class it above `inspect`. Re-check why "(Live 2025)" with a 10 s runtime conflict was admitted as `policy_inspect` at all (title parsing of "(Live 2025)" with a year). Fix that classification in the shared policy, with a fixture.
3. **Try the next accepted candidate after a failed identity check, within the same provider,** while the budget allows. The per-candidate cap is the existing per-attempt limit. Stop at the first proof. Only cross to other providers once the provider's accepted candidates are exhausted or the budget reserve is reached (keep the S3 reserve rules).
4. **Diagnostics:**
   - log the chosen order: the ordinals plus a short reason code per candidate;
   - one `extract_and_validate_*` event per attempt;
   - a terminal summary of the candidates tried versus skipped, with the reason (budget, exhausted).

## Fixtures (required)
- **Bel ami:** the exact candidate set above (ordinals 3 and 4 accepted) → ordinal 3 is extracted first and earns `topic_credit_superset` or another accepted proof. Assert it's playable.
- **Fallback:** the first accepted candidate fails its identity check → the second is tried within budget.
- **Budget:** when the remaining budget is below the reserve, it stops and reports `budget` in the summary.
- **Regression:** existing accepted orders don't change when only one candidate is accepted.

## Gate
- Local `burrata-dev check`, focused `test_filter` CI on `recording_match`/`playback_sources`/`playback_match`, then one Linux gate.
- **Then a live re-check of Bel ami on the installed app** (Claude arranges it).
