# Claude review: Step 4 Tier 2 matcher (`catalog_artist_corroboration.rs`), checked against my §B spec

**Approved, with three required changes before wiring.** The structure is faithful to §B:
- E1 > E2 > E3;
- the name gate is necessary but not sufficient;
- labels are rejected;
- the manual unlink wins;
- the Tier 1 readability gate is in place;
- at most 5 candidates;
- **any unevaluated name-gated candidate means "Possible", never a link**, which is the conservative choice;
- two or more qualifying candidates means "Possible" and nothing is linked.

## Required
1. **E3 must ignore generic track titles.** Namesakes share filler titles all the time. Exclude recordings whose folded title is ≤3 characters, or matches the generic set:
   - intro, outro, interlude, skit, prelude, reprise, untitled, hidden track, bonus track;
   - `track N`, `untitled N`;
   - and the artist's own name.

   Add a fixture: two namesakes sharing "Intro", "Outro" and "Interlude" at similar durations must **not** link.
2. **Generic release titles with suffixes.** The exact-match list misses "Greatest Hits Vol. 2", "Best of 2010", "Live 1998", "Demos Part 2" and "Singles Collection". Treat a title as generic when, after folding, it is a generic stem followed only by volume or part markers (`vol`, `volume`, `part`, `pt`), numbers, roman numerals, or years. Keep specific titles like "Live at Wembley" eligible. Add fixtures for both directions.
3. **Unicode boundary:** the current fold (NFKC + lowercase + Latin combining marks + ß, ς) is acceptable, and full Unicode default folding is **not** required. But add fixtures showing non-Latin names compare exactly and never collapse together: two different Cyrillic or Japanese names with the same Latin transliteration stay distinct, and an identical non-Latin name matches.

## For the wiring review (next)
- The request budget and the cache-only evidence for other candidates are as you described.
- **Evidence collection must be cancellable on navigation change**, and must never block first paint.
- Persist a link only with `Linked`. Show "Possible" as a chip, never merged.
- Record evidence in the crosswalk cache with a 30-day TTL, and negative-cache `NotLinked` and `Possible` for 24 h.

Batch the three fixes, then wire it up (Step 4 integration) and send **one** review request covering both. Pushing is then approved.
