//! Exact-ID-scoped MusicBrainz artist alias context for playback search/matching.
//!
//! This module deliberately fails closed: caller-supplied Track provenance is
//! accepted only after its exact occurrence and full artist credits match raw
//! cached MusicBrainz recording/release data and exact provider-ID relations.
use crate::spotify_catalog_identity::valid_spotify_id;
pub use crate::spotify_catalog_identity::{
    spotify_artist_credit_fingerprint, SpotifyArtistCreditFingerprint, SpotifyArtistCreditRef,
};
use crate::{models::Track, Store};
use serde_json::Value;
use sha2::Digest;

const RELEASE_CACHE: &str = "artists.release-tracks.musicbrainz";
const ARTIST_PROFILE_CACHE: &str = "artists.profile.musicbrainz";
const SPOTIFY_RECORDING_CREDIT_CACHE: &str = "artists.spotify-recording-credit-crosswalk.v1";
const SPOTIFY_RECORDING_CREDIT_RAW_CACHE: &str =
    "artists.spotify-recording-credit-crosswalk.musicbrainz-recording";
const SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE: &str =
    "artists.spotify-recording-credit-crosswalk.musicbrainz-artist";
const MAX_CREDIT_ARTISTS: usize = 16;
// Keep the existing production-module paths as exact reexports while allowing
// pure matching modules to depend only on this small, Store-free module.
pub use crate::legacy_discogs_credit::{
    is_legacy_discogs_roleless_primary_credit, legacy_discogs_roleless_primary_performer_names,
    recovered_discogs_performer_artist,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotifyArtistCreditCrosswalkStatus {
    pub status: String,
    pub spotify_track_id: String,
    pub musicbrainz_recording_id: String,
    pub source_isrc: String,
    pub artist_credit_count: usize,
    pub album_link_verified: bool,
}

pub fn spotify_recording_credit_raw_cache_namespace() -> &'static str {
    SPOTIFY_RECORDING_CREDIT_RAW_CACHE
}

pub fn spotify_recording_credit_profile_cache_namespace() -> &'static str {
    SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE
}

pub fn valid_musicbrainz_recording_id(value: &str) -> bool {
    valid_mbid(value)
}

/// MusicBrainz omits the empty join phrase on a final artist-credit element.
/// Missing/null is accepted only in that position; malformed non-string joins
/// and missing joins between credits remain incomplete evidence.
pub fn verified_musicbrainz_joinphrase(credit: &Value, is_final: bool) -> Option<&str> {
    match credit.get("joinphrase") {
        Some(Value::String(join)) => Some(join),
        None | Some(Value::Null) if is_final => Some(""),
        _ => None,
    }
}

/// Shared cache-only alias context for ordinary resolution and same-source recovery.
pub fn cached_verified_playback_artist_alias_tracks(store: &Store, track: &Track) -> Vec<Track> {
    cached_verified_playback_artist_aliases(store, track).tracks
}

#[derive(Debug, Clone, Default)]
pub struct VerifiedPlaybackArtistAliases {
    tracks: Vec<Track>,
    /// Exact aliases whose only identity-field addition is an independently
    /// verified recording ISRC. This subset is generated from the private
    /// crosswalk cache and is never populated from caller-supplied tracks.
    isrc_enriched: Vec<Track>,
    verified_recording_isrc: Option<String>,
    credit_sets: Vec<VerifiedCreditSet>,
    /// Release-scoped spelling choices only; never recording/credit-set proof.
    lexical_credit_sets: Vec<VerifiedCreditSet>,
    discogs_credit_sets: Vec<VerifiedDiscogsCreditSet>,
    musicbrainz_credit_sets: Vec<VerifiedMusicBrainzCreditSet>,
    release_runtime_variants: Vec<crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant>,
    source: Option<Track>,
}

#[derive(Debug, Clone)]
struct VerifiedCreditSet {
    names: Vec<Vec<String>>,
    join_phrases: Vec<String>,
    isrc: Option<String>,
}

#[derive(Debug, Clone)]
struct VerifiedDiscogsCreditSet {
    release_id: String,
    artist_ids: Vec<String>,
    credit_set: VerifiedCreditSet,
}

#[derive(Debug, Clone)]
struct VerifiedMusicBrainzCreditSet {
    release_id: String,
    artist_ids: Vec<String>,
    credit_set: VerifiedCreditSet,
}

impl VerifiedMusicBrainzCreditSet {
    fn matching_names(&self, candidate: &str) -> Option<Vec<String>> {
        if self.artist_ids.len() != self.credit_set.names.len()
            || self.artist_ids.is_empty()
            || self.artist_ids.len() > MAX_CREDIT_ARTISTS
            || self.artist_ids.iter().any(|id| !valid_mbid(id))
            || self
                .artist_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.artist_ids.len()
        {
            return None;
        }
        // Exact profile IDs authorize lexical spelling matches only. Flat
        // credits may be reordered only when one full one-to-one mapping exists.
        if self.credit_set.names.len() > 1
            && self.credit_set.join_phrases.iter().all(|join| {
                matches!(
                    join.trim().to_ascii_lowercase().as_str(),
                    "" | "," | "&" | "and"
                )
            })
        {
            self.credit_set.matching_flat_names_unordered(candidate)
        } else {
            self.credit_set.matching_names(candidate)
        }
    }
}

pub use crate::recording_identity::VerifiedArtistCreditSetVariant;

impl VerifiedCreditSet {
    fn matches(&self, candidate: &str) -> bool {
        self.matching_names(candidate).is_some()
    }

    fn matching_names(&self, candidate: &str) -> Option<Vec<String>> {
        // Dynamic programming over candidate offsets keeps every retained alias
        // reachable without materializing a Cartesian product. Every credit and
        // its role-bearing join phrase must consume its part of the string.
        let joined_candidate = crate::source_fallback::normalize_artist_credit(candidate);
        let candidate = crate::matching::normalize(candidate);
        if candidate.is_empty() || self.names.is_empty() {
            return None;
        }
        for mode in 0..3 {
            // Conjunction normalization is safe for a flat catalog performer
            // list. Keep role-bearing joins (e.g. MusicBrainz `feat.`) exact:
            // replacing their semantics with `and` is not alias evidence.
            if mode == 2
                && self.join_phrases.iter().any(|join| {
                    !matches!(
                        join.trim().to_ascii_lowercase().as_str(),
                        "" | "," | "&" | "and"
                    )
                })
            {
                continue;
            }
            let candidate = if mode == 2 {
                joined_candidate.clone()
            } else {
                candidate.clone()
            };
            let mut states = vec![(0usize, Vec::<String>::new())];
            for (index, names) in self.names.iter().enumerate() {
                let mut next = Vec::new();
                for (offset, selected) in states {
                    for name in names {
                        let join = if mode == 2 {
                            if index + 1 == self.names.len() {
                                ""
                            } else {
                                " and "
                            }
                        } else if mode == 1 {
                            if index + 1 == self.names.len() {
                                ""
                            } else {
                                ", "
                            }
                        } else {
                            self.join_phrases[index].as_str()
                        };
                        let fragment = if mode == 2 {
                            crate::source_fallback::normalize_artist_credit(&format!(
                                "{name}{join}"
                            ))
                        } else {
                            crate::matching::normalize(&format!("{name}{join}"))
                        };
                        if fragment.is_empty() {
                            continue;
                        }
                        let Some(tail) = candidate[offset..].strip_prefix(&fragment) else {
                            continue;
                        };
                        let next_offset = if tail.is_empty() {
                            candidate.len()
                        } else if let Some(tail) = tail.strip_prefix(' ') {
                            candidate.len() - tail.len()
                        } else {
                            continue;
                        };
                        let mut next_selected = selected.clone();
                        next_selected.push(name.clone());
                        next.push((next_offset, next_selected));
                        if next.len() >= 512 {
                            break;
                        }
                    }
                    if next.len() >= 512 {
                        break;
                    }
                }
                states = next;
                if states.is_empty() {
                    break;
                }
            }
            if let Some((_, selected)) = states
                .into_iter()
                .find(|(offset, _)| *offset == candidate.len())
            {
                return Some(selected);
            }
        }
        None
    }

    fn matching_flat_names_unordered(&self, candidate: &str) -> Option<Vec<String>> {
        const MAX_STATES: usize = 8192;
        let count = self.names.len();
        if count < 2
            || count > MAX_CREDIT_ARTISTS
            || self.join_phrases.len() != count
            || self.join_phrases.iter().any(|join| {
                !matches!(
                    join.trim().to_ascii_lowercase().as_str(),
                    "" | "," | "&" | "and"
                )
            })
        {
            return None;
        }
        let normalize_flat = |value: &str| {
            crate::matching::normalize(
                &value
                    .to_lowercase()
                    .replace('&', " and ")
                    .replace(',', " and "),
            )
        };
        let candidate = normalize_flat(candidate);
        if candidate.is_empty() || candidate.len() > 4096 {
            return None;
        }

        fn search(
            names: &[Vec<String>],
            candidate: &str,
            offset: usize,
            used: u16,
            selected: &mut [Option<String>],
            order: &mut Vec<usize>,
            solutions: &mut Vec<(Vec<usize>, Vec<String>)>,
            states: &mut usize,
        ) {
            if solutions.len() > 1 || *states >= 8192 {
                return;
            }
            *states += 1;
            if used.count_ones() as usize == names.len() {
                if offset == candidate.len() {
                    if let Some(solution) = selected.iter().cloned().collect::<Option<Vec<_>>>() {
                        if !solutions.iter().any(|(mapping, _)| mapping == order) {
                            solutions.push((order.clone(), solution));
                        }
                    }
                }
                return;
            }
            for index in 0..names.len() {
                let bit = 1u16 << index;
                if used & bit != 0 {
                    continue;
                }
                for name in &names[index] {
                    let fragment = crate::matching::normalize(
                        &name
                            .to_lowercase()
                            .replace('&', " and ")
                            .replace(',', " and "),
                    );
                    if fragment.is_empty() {
                        continue;
                    }
                    let Some(tail) = candidate
                        .get(offset..)
                        .and_then(|tail| tail.strip_prefix(&fragment))
                    else {
                        continue;
                    };
                    selected[index] = Some(name.clone());
                    order.push(index);
                    if used.count_ones() as usize + 1 == names.len() {
                        if tail.is_empty() {
                            search(
                                names,
                                candidate,
                                candidate.len(),
                                used | bit,
                                selected,
                                order,
                                solutions,
                                states,
                            );
                        }
                    } else if let Some(next) = tail.strip_prefix(" and ") {
                        let next_offset = candidate.len() - next.len();
                        search(
                            names,
                            candidate,
                            next_offset,
                            used | bit,
                            selected,
                            order,
                            solutions,
                            states,
                        );
                    }
                    order.pop();
                    selected[index] = None;
                    if solutions.len() > 1 || *states >= 8192 {
                        return;
                    }
                }
            }
        }

        let mut solutions = Vec::new();
        let mut selected = vec![None; count];
        let mut order = Vec::with_capacity(count);
        let mut states = 0;
        search(
            &self.names,
            &candidate,
            0,
            0,
            &mut selected,
            &mut order,
            &mut solutions,
            &mut states,
        );
        if states >= MAX_STATES || solutions.len() != 1 {
            return None;
        }
        solutions.pop().map(|(_, selected)| selected)
    }
}

impl VerifiedPlaybackArtistAliases {
    /// These variants come only from the private, account-fenced catalog
    /// verification result, never from a saved provenance sidecar or uploader.
    pub fn from_catalog_recording_variants(source: &Track, artists: &[String]) -> Self {
        let mut result = Self {
            source: Some(source.clone()),
            ..Default::default()
        };
        for artist in artists
            .iter()
            .filter(|s| !s.is_empty() && s.len() <= 512)
            .take(30)
        {
            let mut track = source.clone();
            track.artist = artist.clone();
            result.tracks.push(track);
            result.credit_sets.push(VerifiedCreditSet {
                names: vec![vec![artist.clone()]],
                join_phrases: vec![String::new()],
                isrc: None,
            });
        }
        result
    }
    pub fn has_verified_credit_sets(&self) -> bool {
        !self.credit_sets.is_empty() || !self.musicbrainz_credit_sets.is_empty()
    }

    /// Complete search renderings, excluding the unchanged source spelling.
    /// Per-credit canonical choices precede the compatibility variant list.
    pub fn search_artist_candidates(&self) -> Vec<String> {
        let Some(source) = self.source.as_ref() else {
            return Vec::new();
        };
        let mut candidates = Vec::new();
        for credits in &self.credit_sets {
            for rank in [1usize, 0] {
                candidates.push(
                    credits
                        .names
                        .iter()
                        .zip(&credits.join_phrases)
                        .map(|(names, join)| {
                            format!(
                                "{}{}",
                                names
                                    .get(rank)
                                    .or_else(|| names.first())
                                    .map(String::as_str)
                                    .unwrap_or_default(),
                                join
                            )
                        })
                        .collect::<String>(),
                );
            }
        }
        candidates.extend(self.tracks.iter().map(|variant| variant.artist.clone()));
        let mut seen =
            std::collections::HashSet::from([crate::matching::normalize(&source.artist)]);
        candidates.retain(|artist| {
            !artist.trim().is_empty() && seen.insert(crate::matching::normalize(artist))
        });
        candidates
    }

    pub fn include_candidate_artist(&mut self, source: &Track, artist: &str) -> bool {
        let Some(variant) = self.matching_track(source, artist) else {
            return false;
        };
        if variant.isrc != source.isrc && !self.isrc_enriched.contains(&variant) {
            self.isrc_enriched.push(variant.clone());
        }
        if !self.tracks.contains(&variant) {
            self.tracks.push(variant);
        }
        true
    }

    /// Materialize only the complete artist rendering actually being assessed.
    pub fn matching_track(&self, source: &Track, candidate_artist: &str) -> Option<Track> {
        if self.source.as_ref() != Some(source) {
            return None;
        }
        let credits = if !self.musicbrainz_credit_sets.is_empty() {
            self.musicbrainz_credit_sets
                .iter()
                .find(|verified| verified.matching_names(candidate_artist).is_some())
                .map(|verified| &verified.credit_set)
        } else {
            self.credit_sets
                .iter()
                .find(|credits| credits.matches(candidate_artist))
                .or_else(|| {
                    self.lexical_credit_sets
                        .iter()
                        .find(|credits| credits.matches(candidate_artist))
                })
        }?;
        let mut variant = source.clone();
        variant.artist = candidate_artist.to_owned();
        if let Some(isrc) = &credits.isrc {
            variant.isrc = Some(isrc.clone());
        }
        Some(variant)
    }

    pub fn matching_credit_names(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<Vec<String>> {
        self.matching_verified_credit_names(source, candidate_artist)
            .or_else(|| self.matching_lexical_credit_names(source, candidate_artist))
    }

    /// Retain the existing verified-credit assessment route independently of
    /// the release-scoped spelling-only route below.
    pub fn matching_verified_credit_names(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<Vec<String>> {
        if self.source.as_ref() != Some(source) {
            return None;
        }
        if !self.musicbrainz_credit_sets.is_empty() {
            self.musicbrainz_credit_sets
                .iter()
                .find_map(|verified| verified.matching_names(candidate_artist))
        } else {
            self.credit_sets
                .iter()
                .find_map(|credits| credits.matching_names(candidate_artist))
        }
    }

    /// These names authorize lexical equivalence only. Callers must keep
    /// caption-derived performer completeness open-world for this route.
    pub fn matching_lexical_credit_names(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<Vec<String>> {
        if self.source.as_ref() != Some(source) {
            return None;
        }
        self.lexical_credit_sets
            .iter()
            .find_map(|credits| credits.matching_names(candidate_artist))
    }

    pub fn discogs_credit_variant(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<VerifiedArtistCreditSetVariant> {
        if self.source.as_ref() != Some(source) {
            return None;
        }
        self.discogs_credit_sets.iter().find_map(|verified| {
            let candidate_credits = verified.credit_set.matching_names(candidate_artist)?;
            let requested_credits = verified
                .credit_set
                .names
                .iter()
                .map(|choices| choices.first().cloned())
                .collect::<Option<Vec<_>>>()?;
            (requested_credits.len() == candidate_credits.len()
                && candidate_credits.len() == verified.artist_ids.len())
            .then(|| VerifiedArtistCreditSetVariant {
                provider: "discogs".into(),
                evidence_scope: "exactDiscogsReleaseArtistNameVariationsOnly".into(),
                release_id: verified.release_id.clone(),
                artist_ids: verified.artist_ids.clone(),
                requested_credits,
                candidate_credits,
            })
        })
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn isrc_enriched(&self) -> &[Track] {
        &self.isrc_enriched
    }

    pub fn verified_recording_isrc(&self) -> Option<&str> {
        self.verified_recording_isrc.as_deref()
    }

    pub fn release_runtime_variants(
        &self,
    ) -> &[crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant] {
        &self.release_runtime_variants
    }

    pub fn musicbrainz_credit_variant(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<VerifiedArtistCreditSetVariant> {
        if self.source.as_ref() != Some(source) {
            return None;
        }
        self.musicbrainz_credit_sets.iter().find_map(|verified| {
            let candidate_credits = verified.matching_names(candidate_artist)?;
            let requested_credits = verified
                .credit_set
                .names
                .iter()
                .map(|choices| choices.first().cloned())
                .collect::<Option<Vec<_>>>()?;
            (requested_credits.len() == candidate_credits.len()
                && candidate_credits.len() == verified.artist_ids.len())
            .then(|| VerifiedArtistCreditSetVariant {
                provider: "musicbrainz".into(),
                evidence_scope: "musicBrainzArtistProfileNameEquivalenceOnly".into(),
                release_id: verified.release_id.clone(),
                artist_ids: verified.artist_ids.clone(),
                requested_credits,
                candidate_credits,
            })
        })
    }

    /// Whether a single fresh artist name belongs unambiguously to exactly one
    /// requested MusicBrainz credit, using only the validated credit-set names.
    /// Search hints have already been excluded while those names are built.
    pub fn musicbrainz_credit_name_member(&self, source: &Track, candidate_artist: &str) -> bool {
        if self.source.as_ref() != Some(source) {
            return false;
        }
        let candidate = crate::matching::normalize_single_artist_name(candidate_artist);
        if candidate.is_empty() {
            return false;
        }
        self.musicbrainz_credit_sets.iter().any(|verified| {
            if verified.artist_ids.len() != verified.credit_set.names.len()
                || verified.artist_ids.is_empty()
                || verified.artist_ids.len() > MAX_CREDIT_ARTISTS
                || verified.artist_ids.iter().any(|id| !valid_mbid(id))
                || verified
                    .artist_ids
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != verified.artist_ids.len()
            {
                return false;
            }
            let matching_credits = verified
                .credit_set
                .names
                .iter()
                .filter(|choices| {
                    choices.iter().any(|name| {
                        crate::matching::normalize_single_artist_name(name) == candidate
                    })
                })
                .count();
            matching_credits == 1
        })
    }
}

pub fn cached_verified_playback_artist_aliases(
    store: &Store,
    track: &Track,
) -> VerifiedPlaybackArtistAliases {
    cached_verified_playback_artist_aliases_with_fresh_exact_track(store, track, None)
}

/// Build the same fail-closed alias context, allowing only a successful,
/// request-scoped exact provider read to stand in for a missing library row.
/// `fresh_exact` is supplied by SourceTrace after exact-ID/account validation.
pub fn cached_verified_playback_artist_aliases_with_fresh_exact_track(
    store: &Store,
    track: &Track,
    fresh_exact: Option<&Track>,
) -> VerifiedPlaybackArtistAliases {
    let original = track;
    let fresh_exact =
        fresh_exact.filter(|fresh| exact_spotify_request_matches_hydrated_credits(original, fresh));
    let hydrated = crate::remote_playlists::read_alias_hydrated_track(store, original);
    let track = fresh_exact.or(hydrated.as_ref()).unwrap_or(original);
    let mut credit_sets = Vec::new();
    let mut aliases =
        cached_verified_artist_alias_tracks_with_context(store, track, &mut credit_sets);
    let mut isrc_enriched = Vec::new();
    let mut verified_recording_isrc = None;
    let mut release_runtime_variants = Vec::new();
    let mut musicbrainz_credit_sets = Vec::new();
    let mut lexical_credit_sets = Vec::new();
    if track.provider == "spotify" {
        // A unique MusicBrainz profile that owns the request spelling can add
        // scoped lexical aliases. It does not create a recording credit set or
        // a Spotify↔MusicBrainz identity binding.
        for artist in crate::artist_alias_discovery::cached_scoped_name_aliases(store, track) {
            let mut variant = original.clone();
            variant.artist = artist;
            aliases.push(variant);
        }
        if let Some(lexical) =
            crate::discogs_release_lexical_aliases::cached_lexical_credits(store, original)
        {
            if lexical.names.len() == lexical.join_phrases.len()
                && lexical.names.len()
                    == crate::discogs_release_lexical_aliases::spotify_request(original)
                        .map_or(0, |request| request.credits.len())
            {
                let canonical = lexical
                    .names
                    .iter()
                    .zip(&lexical.join_phrases)
                    .map(|(names, join)| {
                        format!(
                            "{}{}",
                            names
                                .get(1)
                                .or_else(|| names.first())
                                .map(String::as_str)
                                .unwrap_or_default(),
                            join
                        )
                    })
                    .collect::<String>();
                if !canonical.trim().is_empty() && canonical != original.artist {
                    let mut variant = original.clone();
                    variant.artist = canonical;
                    aliases.push(variant);
                }
                lexical_credit_sets.push(VerifiedCreditSet {
                    names: lexical.names,
                    join_phrases: lexical.join_phrases,
                    isrc: None,
                });
            }
        }
        aliases.extend(cached_verified_spotify_recording_alias_tracks_with_context(
            store,
            track,
            &mut credit_sets,
        ));
        let recording_aliases =
            cached_verified_spotify_recording_artist_id_alias_tracks_with_context(
                store,
                track,
                &mut credit_sets,
            );
        verified_recording_isrc = recording_aliases
            .iter()
            .find_map(|alias| alias.isrc.clone());
        isrc_enriched.extend(
            recording_aliases
                .iter()
                .filter(|alias| alias.isrc != original.isrc)
                .cloned(),
        );
        aliases.extend(recording_aliases);
        if let Some(credits) = cached_verified_provider_artist_credit_set_with_fresh_exact(
            store,
            original,
            fresh_exact,
        ) {
            // Search fanout stays bounded while matching keeps every alias.
            let canonical = credits
                .names
                .iter()
                .filter_map(|names| names.get(1).or_else(|| names.first()))
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if !canonical.is_empty() && canonical != original.artist {
                let mut variant = original.clone();
                variant.artist = canonical;
                aliases.push(variant);
            }
            credit_sets.push(credits);
        }
        aliases.extend(
            crate::artist_alias_discovery::cached_isrc_authority_alias_tracks(store, original),
        );
        release_runtime_variants.extend(
            crate::artist_alias_discovery::cached_isrc_authority_runtime_variants(store, original),
        );
        if let Some(choices) =
            crate::artist_alias_discovery::cached_isrc_authority_credit_choices(store, original)
        {
            if verified_recording_isrc.is_none() {
                verified_recording_isrc =
                    spotify_artist_credit_fingerprint(track).and_then(|source| source.isrc);
            }
            credit_sets.push(VerifiedCreditSet {
                names: choices.iter().map(|(names, _)| names.clone()).collect(),
                join_phrases: choices.into_iter().map(|(_, join)| join).collect(),
                isrc: None,
            });
        }
    }
    if track.provider == "catalog" && track.provenance["catalogProvider"] == "musicbrainz" {
        if let Some(credits) = cached_musicbrainz_credit_set(store, track) {
            credit_sets.push(credits.credit_set.clone());
            musicbrainz_credit_sets.push(credits);
        }
        release_runtime_variants.extend(
            crate::artist_alias_discovery::cached_musicbrainz_occurrence_runtime_variants(
                store, original,
            ),
        );
    }
    if let Some(choices) =
        crate::artist_alias_discovery::cached_generic_isrc_authority_credit_choices(store, original)
    {
        if verified_recording_isrc.is_none() {
            verified_recording_isrc =
                crate::recording_identity::RecordingIdentity::from_track(original).isrc;
        }
        credit_sets.push(VerifiedCreditSet {
            names: choices.iter().map(|(names, _)| names.clone()).collect(),
            join_phrases: choices.into_iter().map(|(_, join)| join).collect(),
            isrc: None,
        });
    }
    let mut discogs_credit_sets = Vec::new();
    if let Some(verified_credits) = cached_discogs_credit_set(store, original) {
        let canonical = verified_credits
            .credit_set
            .names
            .iter()
            .filter_map(|names| names.get(1).or_else(|| names.first()))
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if !canonical.is_empty() && canonical != original.artist {
            let mut variant = original.clone();
            variant.artist = canonical;
            aliases.push(variant);
        }
        credit_sets.push(verified_credits.credit_set.clone());
        discogs_credit_sets.push(verified_credits);
    }
    for runtime in &release_runtime_variants {
        if runtime.release_artist_credit != original.artist {
            let mut variant = original.clone();
            variant.artist = runtime.release_artist_credit.clone();
            aliases.push(variant);
        }
    }
    aliases.sort_by(|left, right| {
        left.artist
            .cmp(&right.artist)
            .then_with(|| left.isrc.cmp(&right.isrc))
    });
    aliases.dedup_by(|left, right| left.artist == right.artist && left.isrc == right.isrc);
    isrc_enriched.retain(|variant| aliases.contains(variant));
    // Hydration is proof context only: candidate variants retain every saved field.
    for variant in aliases.iter_mut().chain(isrc_enriched.iter_mut()) {
        let artist = variant.artist.clone();
        let isrc = variant.isrc.clone();
        *variant = original.clone();
        variant.artist = artist;
        variant.isrc = isrc;
    }
    VerifiedPlaybackArtistAliases {
        tracks: aliases,
        isrc_enriched,
        verified_recording_isrc,
        credit_sets,
        discogs_credit_sets,
        musicbrainz_credit_sets,
        lexical_credit_sets,
        release_runtime_variants,
        source: Some(original.clone()),
    }
}

pub const DISCOGS_ALIAS_RELEASE_CACHE: &str = "artists.alias-discovery.discogs-release.v1";
pub const DISCOGS_ALIAS_PROFILE_CACHE: &str = "artists.alias-discovery.discogs-artist.v1";

/// Bind every artist ID to the exact provider occurrence by reparsing public raw
/// release metadata. Caller provenance alone cannot authorize alias expansion.
pub fn verified_discogs_credit_refs(store: &Store, track: &Track) -> Option<Vec<(String, String)>> {
    if track.provider != "catalog"
        || track.provenance["catalogProvider"] != "discogs"
        || track.version.is_some()
        || track.playback_range.is_some()
        || track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
    {
        return None;
    }
    let id = track.provenance["releaseId"].as_str()?;
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let raw = store
        .get_provider_cache(DISCOGS_ALIAS_RELEASE_CACHE, id)
        .ok()
        .flatten()
        .or_else(|| {
            store
                .get_provider_cache("artists.release-tracks.discogs-release", id)
                .ok()
                .flatten()
        })?;
    if raw["id"].as_u64().map(|value| value.to_string()).as_deref() != Some(id) {
        return None;
    }
    let requested = track.provenance["requestedReleaseSourceUrl"].as_str()?;
    let expected = crate::artists::parse_discogs_release_tracks(
        &raw,
        id,
        requested,
        track.provenance["representativeEdition"]
            .as_bool()
            .unwrap_or(false),
        None,
    )
    .into_iter()
    .find(|row| row.id == track.id)?;
    if expected.provider_id != track.provider_id
        || expected.source_url != track.source_url
        || expected.title != track.title
        || expected.artist != track.artist
        || expected.album != track.album
        || expected.duration_seconds != track.duration_seconds
        // The saved row adds app-owned overlays such as `manualFields: {}`.
        // Bind provider occurrence/credits explicitly, as in the MB verifier,
        // instead of requiring all incidental app provenance to be identical.
        || ["sourceKind", "catalogProvider", "sourceUrl", "releaseId",
            "mediumPosition", "trackPosition", "occurrence", "trackId",
            "parentTitle", "artistCredits"].iter().any(|key| {
                expected.provenance[*key] != track.provenance[*key]
            })
    {
        return None;
    }
    let credits = expected.provenance["artistCredits"].as_array()?;
    let mut refs = Vec::new();
    for credit in credits {
        let role = credit["role"].as_str().unwrap_or_default();
        if !["artist", "main artist", "main"]
            .iter()
            .any(|value| role.eq_ignore_ascii_case(value))
        {
            continue;
        }
        if credit["artist"]["provider"] != "discogs" {
            return None;
        }
        let id = credit["artist"]["id"].as_str()?;
        if id.is_empty() || id.len() > 20 || !id.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        if id == "0" {
            // Discogs uses zero as a placeholder on contributor credits. It
            // is not an artist identity and must not enter an alias proof.
            continue;
        }
        refs.push((id.to_owned(), credit["name"].as_str()?.to_owned()));
    }
    (!refs.is_empty() && refs.len() <= MAX_CREDIT_ARTISTS).then_some(refs)
}

fn cached_discogs_credit_set(store: &Store, track: &Track) -> Option<VerifiedDiscogsCreditSet> {
    let refs = verified_discogs_credit_refs(store, track)?;
    let mut artist_ids = Vec::with_capacity(refs.len());
    let mut names = Vec::new();
    for (id, name) in refs {
        let raw = store
            .get_provider_cache(DISCOGS_ALIAS_PROFILE_CACHE, &id)
            .ok()
            .flatten()?;
        if raw["id"].as_u64().map(|value| value.to_string()).as_deref() != Some(&id)
            || raw["name"].as_str() != Some(&name)
        {
            return None;
        }
        artist_ids.push(id);
        let mut choices = vec![name];
        for alias in raw["namevariations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !alias.trim().is_empty()
                && alias.len() <= 200
                && !choices.iter().any(|name| name == alias)
            {
                choices.push(alias.to_owned());
            }
        }
        names.push(choices);
    }
    let count = names.len();
    Some(VerifiedDiscogsCreditSet {
        release_id: track.provenance["releaseId"].as_str()?.to_owned(),
        artist_ids,
        credit_set: VerifiedCreditSet {
            names,
            join_phrases: (0..count)
                .map(|index| if index + 1 == count { "" } else { ", " }.to_owned())
                .collect(),
            isrc: None,
        },
    })
}

/// Use an exact MB artist ID and its cached profile as lexical performer
/// evidence. This does not assert that a candidate is the same recording or
/// release; it only permits names owned by each requested artist ID.
fn cached_musicbrainz_credit_set(
    store: &Store,
    track: &Track,
) -> Option<VerifiedMusicBrainzCreditSet> {
    if track.provider != "catalog"
        || track.provenance["sourceKind"] != "catalog"
        || track.provenance["catalogProvider"] != "musicbrainz"
        || track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
        || track.version.is_some()
        || track.playback_range.is_some()
    {
        return None;
    }
    let release_id = track.provenance["releaseId"].as_str()?;
    if !valid_mbid(release_id)
        || track.source_url != format!("https://musicbrainz.org/release/{release_id}")
        || track.provenance["sourceUrl"].as_str() != Some(track.source_url.as_str())
    {
        return None;
    }
    let credits = track.provenance["artistCredits"].as_array()?;
    if credits.is_empty() || credits.len() > MAX_CREDIT_ARTISTS {
        return None;
    }
    let mut artist_ids = Vec::with_capacity(credits.len());
    let mut names = Vec::with_capacity(credits.len());
    let mut join_phrases = Vec::with_capacity(credits.len());
    for (index, credit) in credits.iter().enumerate() {
        let role = credit["role"].as_str().unwrap_or_default();
        if ![
            "artist",
            "artist credit",
            "performer",
            "main artist",
            "main",
        ]
        .iter()
        .any(|candidate| role.eq_ignore_ascii_case(candidate))
        {
            return None;
        }
        if credit["artist"]["provider"] != "musicbrainz" {
            return None;
        }
        let artist_id = credit["artist"]["id"].as_str()?;
        if !valid_mbid(artist_id) {
            return None;
        }
        let request_name = credit["name"].as_str()?.trim();
        if request_name.is_empty()
            || request_name.len() > 256
            || credit["sourceUrl"].as_str() != Some(track.source_url.as_str())
        {
            return None;
        }
        let profile = store
            .get_provider_cache(ARTIST_PROFILE_CACHE, artist_id)
            .ok()
            .flatten()?;
        if profile["id"].as_str() != Some(artist_id) {
            return None;
        }
        let mut choices = vec![request_name.to_owned()];
        if let Some(canonical) = profile["name"].as_str() {
            if !canonical.trim().is_empty() && canonical.len() <= 256 {
                choices.push(canonical.to_owned());
            }
        }
        choices.extend(
            profile["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .take(64)
                .filter(|alias| {
                    !alias["type"]
                        .as_str()
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("Search hint"))
                })
                .filter_map(|alias| alias["name"].as_str())
                .filter(|name| !name.trim().is_empty() && name.len() <= 256)
                .map(str::to_owned),
        );
        let mut seen = std::collections::HashSet::new();
        choices.retain(|name| seen.insert(crate::matching::normalize(name)));
        artist_ids.push(artist_id.to_owned());
        names.push(choices);
        join_phrases.push(
            credit["joinPhrase"]
                .as_str()
                .or_else(|| credit["joinphrase"].as_str())
                .unwrap_or(if index + 1 == credits.len() { "" } else { ", " })
                .to_owned(),
        );
    }
    if names.is_empty() || names.len() != artist_ids.len() {
        return None;
    }
    Some(VerifiedMusicBrainzCreditSet {
        release_id: release_id.to_owned(),
        artist_ids,
        credit_set: VerifiedCreditSet {
            names,
            join_phrases,
            isrc: None,
        },
    })
}

/// Read the exact saved Spotify row and its normalized provider catalog fields.
/// Caller-supplied provenance alone is never enough to create an artist alias.
/// Bind a merged exact Spotify catalog response to the unsaved source request.
/// The request's own structured credits must match provider IDs and display
/// names in order; the merged side must independently pass the full catalog
/// fingerprint validation above.
pub fn exact_spotify_request_matches_hydrated_credits(request: &Track, hydrated: &Track) -> bool {
    if request.provider != "spotify"
        || hydrated.provider != "spotify"
        || request.id != hydrated.id
        || request.provider_id != hydrated.provider_id
        || request.source_url != hydrated.source_url
        || request.title != hydrated.title
        || request.artist != hydrated.artist
        || request.duration_seconds != hydrated.duration_seconds
        || request.version.is_some()
        || request.playback_range.is_some()
        || request.provenance["manualFields"]["artist"] == true
        || request.provenance["manualFields"]["artistCredits"] == true
    {
        return false;
    }
    let Some(fresh) = spotify_artist_credit_fingerprint(hydrated) else {
        return false;
    };
    if request.isrc.as_deref().is_some_and(|isrc| {
        fresh
            .isrc
            .as_deref()
            .is_none_or(|known| !crate::recording_identity::same_isrc(isrc, known))
    }) {
        return false;
    }
    if let Some(request_fingerprint) = spotify_artist_credit_fingerprint(request) {
        if request_fingerprint != fresh {
            return false;
        }
        if has_spotify_request_credit_claim(request) {
            return verified_spotify_request_credit_refs(request).is_some_and(|credits| {
                credits.len() == fresh.artists.len()
                    && credits
                        .iter()
                        .zip(fresh.artists.iter())
                        .all(|(request, fresh)| {
                            request.id == fresh.id && request.name == fresh.name
                        })
            });
        }
        true
    } else {
        let Some(request_credits) = verified_spotify_request_credit_refs(request) else {
            return false;
        };
        request_credits.len() == fresh.artists.len()
            && request_credits
                .iter()
                .zip(fresh.artists.iter())
                .all(|(request, fresh)| request.id == fresh.id && request.name == fresh.name)
    }
}

pub fn has_verified_spotify_request_credits(track: &Track) -> bool {
    if let Some(fingerprint) = spotify_artist_credit_fingerprint(track) {
        if !has_spotify_request_credit_claim(track) {
            return true;
        }
        return verified_spotify_request_credit_refs(track).is_some_and(|credits| {
            credits.len() == fingerprint.artists.len()
                && credits
                    .iter()
                    .zip(fingerprint.artists.iter())
                    .all(|(request, fresh)| request.id == fresh.id && request.name == fresh.name)
        });
    }
    verified_spotify_request_credit_refs(track).is_some()
}

/// Null and empty arrays carry no credit assertion. A nonempty malformed value
/// is still a claim and must fail validation for fingerprinted requests.
fn has_spotify_request_credit_claim(track: &Track) -> bool {
    match track.provenance.get("artistCredits") {
        None | Some(Value::Null) => false,
        Some(Value::Array(values)) if values.is_empty() => false,
        Some(_) => true,
    }
}

pub fn verified_spotify_request_credit_refs(track: &Track) -> Option<Vec<SpotifyArtistCreditRef>> {
    if track.provider != "spotify"
        || track.version.is_some()
        || track.playback_range.is_some()
        || track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
    {
        return None;
    }
    let credits = track.provenance["artistCredits"].as_array()?;
    if credits.is_empty() || credits.len() > MAX_CREDIT_ARTISTS {
        return None;
    }
    let mut result = Vec::with_capacity(credits.len());
    let mut seen = std::collections::HashSet::new();
    for credit in credits {
        let id = credit["providerId"].as_str()?;
        let name = credit["name"].as_str()?.trim();
        let role_is_performer = match credit.get("role") {
            None | Some(Value::Null) => true,
            Some(Value::String(role)) => crate::recording_identity::is_performer_credit_role(role),
            Some(_) => false,
        };
        if credit["provenance"].as_str() != Some("remoteProviderStructuredCredits")
            || !valid_spotify_id(id)
            || name.is_empty()
            || name.len() > 256
            || !role_is_performer
            || !seen.insert(id)
        {
            return None;
        }
        result.push(SpotifyArtistCreditRef {
            id: id.to_owned(),
            name: name.to_owned(),
        });
    }
    if result
        .iter()
        .map(|credit| credit.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
        != track.artist
    {
        return None;
    }
    Some(result)
}

/// Validate that a raw MusicBrainz recording and every artist profile link the
/// exact saved Spotify credits in order. This is used by both prewarming and
/// playback-time cache reads so a stale/forged sidecar cannot authorize aliases.
pub fn verify_spotify_artist_credit_recording<R: crate::storage::CachedProviderRead + ?Sized>(
    store: &R,
    track: &Track,
    recording_id: &str,
) -> Option<(SpotifyArtistCreditFingerprint, String, usize)> {
    verify_spotify_recording_credit_binding(store, track, recording_id, false)
}

pub(crate) fn verify_spotify_recording_credit_binding<
    R: crate::storage::CachedProviderRead + ?Sized,
>(
    store: &R,
    track: &Track,
    recording_id: &str,
    allow_explicit_title_alias: bool,
) -> Option<(SpotifyArtistCreditFingerprint, String, usize)> {
    if !valid_mbid(recording_id) {
        return None;
    }
    let fingerprint = spotify_artist_credit_fingerprint(track)?;
    let recording =
        store.cached_provider_value(SPOTIFY_RECORDING_CREDIT_RAW_CACHE, recording_id)?;
    if recording.get("id").and_then(Value::as_str) != Some(recording_id) {
        return None;
    }
    let duration_ms = recording.get("length").and_then(Value::as_u64)?;
    if duration_ms == 0 || duration_ms.abs_diff(fingerprint.duration_ms) > 5_000 {
        return None;
    }
    let credits = recording.get("artist-credit").and_then(Value::as_array)?;
    if credits.len() != fingerprint.artists.len() || credits.len() > MAX_CREDIT_ARTISTS {
        return None;
    }
    let isrcs = recording.get("isrcs").and_then(Value::as_array)?;
    let mut normalized_isrcs = isrcs
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .map(|isrc| {
            (isrc.len() == 12 && isrc.bytes().all(|byte| byte.is_ascii_alphanumeric()))
                .then(|| isrc.to_ascii_uppercase())
        })
        .collect::<Option<Vec<_>>>()?;
    normalized_isrcs.sort();
    normalized_isrcs.dedup();
    if normalized_isrcs.is_empty()
        || normalized_isrcs
            .iter()
            .any(|isrc| isrc.len() != 12 || !isrc.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        || fingerprint
            .isrc
            .as_deref()
            .is_some_and(|isrc| !normalized_isrcs.iter().any(|known| known == isrc))
    {
        return None;
    }
    for (index, (credit, spotify_artist)) in credits.iter().zip(&fingerprint.artists).enumerate() {
        let artist = credit.get("artist")?;
        let mbid = artist.get("id").and_then(Value::as_str)?;
        let credit_name = credit.get("name").and_then(Value::as_str)?.trim();
        let canonical_name = artist.get("name").and_then(Value::as_str)?.trim();
        let join_phrase = verified_musicbrainz_joinphrase(credit, index + 1 == credits.len())?;
        if !valid_mbid(mbid)
            || credit_name.is_empty()
            || canonical_name.is_empty()
            || credit_name.len() > 256
            || join_phrase.len() > 32
        {
            return None;
        }
        let profile = store.cached_provider_value(SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE, mbid)?;
        if profile.get("id").and_then(Value::as_str) != Some(mbid)
            || profile.get("name").and_then(Value::as_str) != Some(canonical_name)
            || !profile_has_exact_spotify_artist_url(&profile, &spotify_artist.id)
        {
            return None;
        }
    }
    // Never promote a different ISRC from the same recording. If the source
    // lacks one, retain this crosswalk only when the recording has one
    // unambiguous identifier to report.
    let verified_isrc = match fingerprint.isrc.as_deref() {
        Some(requested) => requested.to_owned(),
        None if normalized_isrcs.len() == 1 => normalized_isrcs.remove(0),
        None => return None,
    };
    let canonical_title = recording.get("title").and_then(Value::as_str)?;
    let exact = crate::matching::normalize(canonical_title)
        == crate::matching::normalize(&fingerprint.title);
    if !exact
        && !(allow_explicit_title_alias
            && track.provenance["manualFields"]["title"] != true
            && track.provenance["manualFields"]["isrc"] != true
            && fingerprint.isrc.is_some()
            && crate::lyrics_aliases::safe_playback_title(canonical_title)
            && crate::lyrics_aliases::contains_playback_title(
                &crate::lyrics_aliases::explicit_playback_titles(&recording),
                &fingerprint.title,
            ))
    {
        return None;
    }
    Some((fingerprint, verified_isrc, credits.len()))
}

/// Revalidate the existing cached Spotify↔MusicBrainz recording-credit
/// crosswalk on an already-locked connection and return only source-scoped
/// performer spelling variants. No provider requests or global aliases.
pub fn cached_local_playback_artist_aliases(
    conn: &rusqlite::Connection,
    track: &Track,
) -> VerifiedPlaybackArtistAliases {
    if track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
    {
        return VerifiedPlaybackArtistAliases::default();
    }
    let mut credit_sets = Vec::new();
    let tracks = cached_verified_spotify_recording_artist_id_alias_tracks_with_context(
        conn,
        track,
        &mut credit_sets,
    );
    VerifiedPlaybackArtistAliases {
        tracks,
        credit_sets,
        source: Some(track.clone()),
        ..Default::default()
    }
}

pub fn invalidate_spotify_artist_credit_recording(
    store: &Store,
    provider_id: &str,
) -> Result<(), String> {
    store.set_retained_provider_cache(
        SPOTIFY_RECORDING_CREDIT_CACHE,
        provider_id,
        &serde_json::json!({"version":1,"status":"ambiguous"}),
    )
}

pub fn write_verified_spotify_artist_credit_recording(
    store: &Store,
    track: &Track,
    recording_id: &str,
) -> Result<SpotifyArtistCreditCrosswalkStatus, String> {
    let (fingerprint, source_isrc, artist_credit_count) =
        verify_spotify_artist_credit_recording(store, track, recording_id).ok_or(
            "Spotify and MusicBrainz artist credits do not have a complete verified ID match",
        )?;
    let saved = store
        .get_library_track(&track.id)?
        .ok_or("Saved Spotify source is missing")?;
    let hydrated_saved = crate::remote_playlists::read_alias_hydrated_track(store, &saved);
    if spotify_artist_credit_fingerprint(hydrated_saved.as_ref().unwrap_or(&saved)).as_ref()
        != Some(&fingerprint)
    {
        return Err("Saved Spotify source no longer matches verified provider evidence".into());
    }
    let payload = serde_json::json!({
        "version": 1,
        "spotifyTrackId": fingerprint.track_id,
        "musicbrainzRecordingId": recording_id,
        "fingerprint": fingerprint,
    });
    store.set_retained_provider_cache(
        SPOTIFY_RECORDING_CREDIT_CACHE,
        &track.provider_id,
        &payload,
    )?;
    Ok(SpotifyArtistCreditCrosswalkStatus {
        status: "recording_credits_verified".into(),
        spotify_track_id: track.provider_id.clone(),
        musicbrainz_recording_id: recording_id.to_owned(),
        source_isrc,
        artist_credit_count,
        album_link_verified: false,
    })
}

fn profile_has_exact_spotify_artist_url(profile: &Value, spotify_artist_id: &str) -> bool {
    let Some(relations) = profile.get("relations").and_then(Value::as_array) else {
        return false;
    };
    let mut linked_ids = Vec::new();
    for relation in relations {
        let Some(resource) = relation
            .get("url")
            .and_then(|url| url.get("resource"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if let Some(id) = spotify_artist_id_from_url(resource) {
            linked_ids.push(id);
        }
    }
    linked_ids.sort_unstable();
    linked_ids.dedup();
    linked_ids.len() == 1 && linked_ids[0] == spotify_artist_id
}

fn spotify_artist_id_from_url(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("open.spotify.com")
        || url.username() != ""
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let segments = url.path_segments()?.collect::<Vec<_>>();
    if segments.len() == 2 && segments[0] == "artist" && valid_spotify_id(segments[1]) {
        Some(segments[1].to_owned())
    } else {
        None
    }
}

fn cached_verified_spotify_recording_artist_id_alias_tracks(
    store: &Store,
    track: &Track,
) -> Vec<Track> {
    cached_verified_spotify_recording_artist_id_alias_tracks_with_context(
        store,
        track,
        &mut Vec::new(),
    )
}

fn cached_verified_spotify_recording_artist_id_alias_tracks_with_context<
    R: crate::storage::CachedProviderRead + ?Sized,
>(
    store: &R,
    track: &Track,
    credit_sets: &mut Vec<VerifiedCreditSet>,
) -> Vec<Track> {
    let Some(fingerprint) = spotify_artist_credit_fingerprint(track) else {
        return Vec::new();
    };
    let Some(saved) = store.cached_library_track(&track.id) else {
        return Vec::new();
    };
    let hydrated_saved = crate::remote_playlists::read_alias_hydrated_track(store, &saved);
    if spotify_artist_credit_fingerprint(hydrated_saved.as_ref().unwrap_or(&saved)).as_ref()
        != Some(&fingerprint)
    {
        return Vec::new();
    }
    let Some(sidecar) =
        store.cached_provider_value(SPOTIFY_RECORDING_CREDIT_CACHE, &track.provider_id)
    else {
        return Vec::new();
    };
    let Some(recording_id) = sidecar
        .get("musicbrainzRecordingId")
        .and_then(Value::as_str)
    else {
        return Vec::new();
    };
    if sidecar.get("version").and_then(Value::as_u64) != Some(1)
        || sidecar.get("spotifyTrackId").and_then(Value::as_str) != Some(track.provider_id.as_str())
        || sidecar
            .get("fingerprint")
            .and_then(|value| {
                serde_json::from_value::<SpotifyArtistCreditFingerprint>(value.clone()).ok()
            })
            .as_ref()
            != Some(&fingerprint)
    {
        return Vec::new();
    }
    let Some((_, source_isrc, _)) =
        verify_spotify_artist_credit_recording(store, track, recording_id)
    else {
        return Vec::new();
    };
    let Some(recording) =
        store.cached_provider_value(SPOTIFY_RECORDING_CREDIT_RAW_CACHE, recording_id)
    else {
        return Vec::new();
    };
    let Some(credits) = recording.get("artist-credit").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut choices: Vec<Vec<String>> = Vec::with_capacity(credits.len());
    let mut credited_names = Vec::with_capacity(credits.len());
    let mut canonical_names = Vec::with_capacity(credits.len());
    for credit in credits {
        let Some(mbid) = credit
            .get("artist")
            .and_then(|artist| artist.get("id"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        let Some(credit_name) = credit
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            return Vec::new();
        };
        credited_names.push(credit_name.to_owned());
        let Some(profile) =
            store.cached_provider_value(SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE, mbid)
        else {
            return Vec::new();
        };
        let mut names = vec![credit_name.to_owned()];
        let Some(canonical) = profile
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
        else {
            return Vec::new();
        };
        canonical_names.push(canonical.to_owned());
        names.push(canonical.to_owned());
        names.extend(
            profile
                .get("aliases")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|alias| {
                    !alias
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("Search hint"))
                })
                .filter_map(|alias| alias.get("name").and_then(Value::as_str))
                .filter(|name| !name.trim().is_empty() && name.len() <= 256)
                .map(str::to_owned),
        );
        names.extend(
            crate::artist_alias_discovery::verified_wikidata_alias_names(store, mbid, &profile),
        );
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| name.len() <= 256 && seen.insert(crate::matching::normalize(name)));
        if names.is_empty() {
            return Vec::new();
        }
        choices.push(names);
    }
    let Some(join_phrases) = credits
        .iter()
        .enumerate()
        .map(|(index, credit)| {
            verified_musicbrainz_joinphrase(credit, index + 1 == credits.len()).map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Vec::new();
    };
    credit_sets.push(VerifiedCreditSet {
        names: choices.clone(),
        join_phrases,
        isrc: Some(source_isrc.clone()),
    });
    // Keep both complete source credit renderings ahead of bounded alias
    // expansion. A large alias list on an early/later artist must never evict
    // the exact MusicBrainz credited names or canonical profile names.
    let mut combinations = Vec::<Vec<String>>::with_capacity(32);
    let comma_separated_credited = credited_names.join(", ");
    let comma_separated_canonical = canonical_names.join(", ");
    combinations.push(credited_names);
    if canonical_names != combinations[0] {
        combinations.push(canonical_names);
    }
    let mut expanded = vec![Vec::<String>::new()];
    for names in choices {
        let mut next = Vec::new();
        for prefix in expanded {
            for name in &names {
                let mut combination = prefix.clone();
                combination.push(name.clone());
                next.push(combination);
                if next.len() >= 32 {
                    break;
                }
            }
            if next.len() >= 32 {
                break;
            }
        }
        expanded = next;
    }
    let needs_isrc_enrichment = track.isrc.as_deref() != Some(source_isrc.as_str());
    // Reserve up to two slots for comma-separated renderings and one for the
    // unchanged saved-credit ISRC enrichment.
    let max_combinations = if needs_isrc_enrichment { 29 } else { 30 };
    for combination in expanded {
        if combinations.len() >= max_combinations {
            break;
        }
        if !combinations.contains(&combination) {
            combinations.push(combination);
        }
    }
    let mut aliases: Vec<Track> = combinations
        .into_iter()
        .filter_map(|names| {
            let artist = credits
                .iter()
                .zip(names)
                .map(|(credit, name)| {
                    format!(
                        "{}{}",
                        name,
                        credit
                            .get("joinphrase")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                    )
                })
                .collect::<String>();
            let mut alias = track.clone();
            alias.artist = artist;
            alias.isrc = Some(source_isrc.clone());
            Some(alias)
        })
        .collect();
    for artist in [comma_separated_credited, comma_separated_canonical] {
        if !artist.trim().is_empty() && !aliases.iter().any(|alias| alias.artist == artist) {
            let mut alias = track.clone();
            alias.artist = artist;
            alias.isrc = Some(source_isrc.clone());
            aliases.push(alias);
        }
    }
    if needs_isrc_enrichment
        && !aliases.iter().any(|alias| {
            alias.artist == track.artist && alias.isrc.as_deref() == Some(source_isrc.as_str())
        })
    {
        let mut enriched = track.clone();
        enriched.isrc = Some(source_isrc);
        aliases.push(enriched);
    }
    aliases
}

pub fn cached_verified_spotify_recording_alias_tracks(store: &Store, track: &Track) -> Vec<Track> {
    cached_verified_spotify_recording_alias_tracks_with_context(store, track, &mut Vec::new())
}

/// A cache-backed recording binding for the unchanged exact Spotify row.
/// Embedded provenance never supplies a MusicBrainz identity by itself.
pub fn cached_verified_spotify_recording_occurrence(
    store: &Store,
    track: &Track,
) -> Option<crate::artists::ReleaseOccurrence> {
    check_cached_spotify_recording_occurrence(store, track).ok()
}

/// The rejection codes describe the local proof gate without exposing provider data.
pub fn check_cached_spotify_recording_occurrence(
    store: &Store,
    track: &Track,
) -> Result<crate::artists::ReleaseOccurrence, &'static str> {
    if track.provider != "spotify"
        || !valid_spotify_id(&track.provider_id)
        || track.id != format!("spotify:{}", track.provider_id)
        || track.source_url != format!("https://open.spotify.com/track/{}", track.provider_id)
        || track.version.is_some()
        || track.title.trim().is_empty()
        || track.artist.trim().is_empty()
        || track
            .duration_seconds
            .is_some_and(|seconds| !seconds.is_finite() || seconds <= 0.0 || seconds > 86_400.0)
    {
        return Err("request_ineligible");
    }
    // Embedded provenance can outlive a provider album change or be edited with
    // the library row. Always bind it to the cache written by the exact provider
    // lookup and complete crosswalk verification; an absent/ambiguous cache must
    // not let an older album sidecar authorize aliases.
    let Some(context) =
        crate::remote_playlists::read_verified_spotify_track_context(store, &track.provider_id)
    else {
        return Err("spotify_context_missing");
    };
    if context.title != track.title || context.artist != track.artist {
        return Err("spotify_metadata_conflict");
    }
    if let (Some(actual), Some(expected)) = (track.duration_seconds, context.duration_ms) {
        if !actual.is_finite()
            || actual <= 0.0
            || ((actual * 1000.0).round() as u64).abs_diff(expected) > 5_000
        {
            return Err("spotify_runtime_conflict");
        }
    } else if context.duration_ms.is_some() != track.duration_seconds.is_some() {
        return Err("spotify_runtime_conflict");
    }
    if let Some(embedded) = track.provenance.get("recordingContext") {
        let Some(id) = embedded.get("albumId").and_then(Value::as_str) else {
            return Err("spotify_album_binding_conflict");
        };
        if !valid_spotify_id(id)
            || id != context.album_id
            || embedded["albumUri"].as_str() != Some(format!("spotify:album:{id}").as_str())
        {
            return Err("spotify_album_binding_conflict");
        }
    }
    let album_id = context.album_id;
    let Some(occurrence) = crate::artists::read_verified_spotify_recording_sidecar(
        store,
        &album_id,
        &track.provider_id,
    )
    .ok()
    .flatten() else {
        return Err("spotify_occurrence_missing");
    };
    if occurrence.spotify_album_id != album_id
        || occurrence.spotify_track_id != track.provider_id
        || occurrence.spotify_title != track.title
        || occurrence.spotify_artist != track.artist
        || occurrence
            .spotify_duration_ms
            .zip(
                track
                    .duration_seconds
                    .map(|seconds| (seconds * 1000.0).round() as u64),
            )
            .is_some_and(|(expected, actual)| actual.abs_diff(expected) > 5_000)
        || !valid_mbid(&occurrence.musicbrainz_release_id)
        || !valid_mbid(&occurrence.musicbrainz_recording_id)
        || !valid_mbid(&occurrence.musicbrainz_track_id)
    {
        return Err("spotify_occurrence_conflict");
    }
    Ok(occurrence)
}

fn cached_verified_spotify_recording_alias_tracks_with_context(
    store: &Store,
    track: &Track,
    credit_sets: &mut Vec<VerifiedCreditSet>,
) -> Vec<Track> {
    let Some(occurrence) = cached_verified_spotify_recording_occurrence(store, track) else {
        return Vec::new();
    };
    let Ok(Some(release)) =
        store.get_provider_cache(RELEASE_CACHE, &occurrence.musicbrainz_release_id)
    else {
        return Vec::new();
    };
    if release["id"].as_str() != Some(occurrence.musicbrainz_release_id.as_str()) {
        return Vec::new();
    }
    let mut parsed = crate::artists::parse_musicbrainz_release_tracks(
        &release,
        &occurrence.musicbrainz_release_id,
        &format!(
            "https://musicbrainz.org/release/{}",
            occurrence.musicbrainz_release_id
        ),
        false,
        None,
    );
    let mut exact = parsed.drain(..).filter(|candidate| {
        candidate.provenance["recordingId"].as_str()
            == Some(occurrence.musicbrainz_recording_id.as_str())
            && candidate.provenance["trackGuid"].as_str()
                == Some(occurrence.musicbrainz_track_id.as_str())
            && candidate.provenance["mediumPosition"].as_u64()
                == Some(occurrence.medium_position as u64)
            && candidate.provenance["trackPosition"].as_str()
                == Some(occurrence.medium_track_position.to_string().as_str())
    });
    let Some(musicbrainz_track) = exact.next() else {
        return Vec::new();
    };
    if exact.next().is_some() {
        return Vec::new();
    }
    cached_verified_artist_alias_tracks_with_context(store, &musicbrainz_track, credit_sets)
        .into_iter()
        .filter_map(|alias| {
            if alias.artist == musicbrainz_track.artist {
                return None;
            }
            let mut replacement = track.clone();
            replacement.artist = alias.artist;
            Some(replacement)
        })
        .fold(Vec::<Track>::new(), |mut aliases, alias| {
            if !aliases.iter().any(|item| item.artist == alias.artist) {
                aliases.push(alias);
            }
            aliases
        })
}

/// Artist-ID mappings are reusable across recordings, but every ordered source
/// credit must have a unique exact provider URL lookup and matching raw profile.
fn cached_verified_provider_artist_credit_set(
    store: &Store,
    original: &Track,
) -> Option<VerifiedCreditSet> {
    cached_verified_provider_artist_credit_set_with_fresh_exact(store, original, None)
}

fn cached_verified_provider_artist_credit_set_with_fresh_exact(
    store: &Store,
    original: &Track,
    fresh_exact: Option<&Track>,
) -> Option<VerifiedCreditSet> {
    if original.version.is_some()
        || original.playback_range.is_some()
        || original.provenance["manualFields"]["artist"] == true
        || original.provenance["manualFields"]["artistCredits"] == true
    {
        return None;
    }
    let hydrated = crate::remote_playlists::read_alias_hydrated_track(store, original);
    let source_track = fresh_exact.or(hydrated.as_ref()).unwrap_or(original);
    if let Some(fresh) = fresh_exact {
        if !exact_spotify_request_matches_hydrated_credits(original, fresh) {
            return None;
        }
    } else {
        let saved = store.get_library_track(&original.id).ok()??;
        let hydrated_saved = crate::remote_playlists::read_alias_hydrated_track(store, &saved);
        if spotify_artist_credit_fingerprint(hydrated_saved.as_ref().unwrap_or(&saved)).as_ref()
            != spotify_artist_credit_fingerprint(hydrated.as_ref().unwrap_or(original)).as_ref()
        {
            return None;
        }
    }
    let source = spotify_artist_credit_fingerprint(source_track)?;
    let mut all_names = Vec::new();
    for credit in &source.artists {
        let evidence = store
            .get_provider_cache(
                "artists.alias-discovery.provider-artist.v1",
                &format!("spotify:{}", credit.id),
            )
            .ok()??;
        let mbid = evidence["musicbrainzArtistId"].as_str()?;
        let profile = &evidence["profile"];
        let lookup = &evidence["lookup"];
        let url = format!("https://open.spotify.com/artist/{}", credit.id);
        if evidence["version"] != 1
            || evidence["provider"] != "spotify"
            || evidence["providerArtistId"].as_str() != Some(credit.id.as_str())
            || !valid_mbid(mbid)
            || lookup["resource"].as_str() != Some(url.as_str())
        {
            return None;
        }
        let mapped = lookup["relations"]
            .as_array()?
            .iter()
            .filter(|relation| relation["target-type"] == "artist")
            .map(|relation| relation["artist"]["id"].as_str())
            .collect::<Option<std::collections::HashSet<_>>>()?;
        if mapped.len() != 1 || !mapped.contains(mbid) {
            return None;
        }
        if evidence["canonicalLookupOnly"] == true {
            let canonical =
                crate::artist_alias_discovery::exact_url_artist_name(lookup, &url, mbid)?;
            let mut names = vec![credit.name.clone()];
            if crate::matching::normalize(&credit.name) != crate::matching::normalize(canonical) {
                names.push(canonical.to_owned());
            }
            all_names.push(names);
            continue;
        }
        if profile["id"].as_str() != Some(mbid)
            || !profile_has_exact_spotify_artist_url(profile, &credit.id)
        {
            return None;
        }
        let canonical = profile["name"].as_str()?.trim();
        if canonical.is_empty() || canonical.len() > 256 {
            return None;
        }
        let mut names = vec![credit.name.clone(), canonical.to_owned()];
        names.extend(
            profile["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|alias| {
                    !alias["type"]
                        .as_str()
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("Search hint"))
                })
                .filter_map(|alias| alias["name"].as_str())
                .map(str::to_owned),
        );
        names.extend(
            crate::artist_alias_discovery::verified_wikidata_alias_names(store, mbid, profile),
        );
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| {
            !name.trim().is_empty()
                && name.len() <= 256
                && seen.insert(crate::matching::normalize(name))
        });
        all_names.push(names);
    }
    Some(VerifiedCreditSet {
        join_phrases: (0..all_names.len())
            .map(|index| {
                if index + 1 == all_names.len() {
                    String::new()
                } else {
                    ", ".into()
                }
            })
            .collect(),
        names: all_names,
        isrc: None,
    })
}

pub fn cached_verified_artist_alias_tracks(store: &Store, track: &Track) -> Vec<Track> {
    cached_verified_artist_alias_tracks_with_context(store, track, &mut Vec::new())
}

fn cached_verified_artist_alias_tracks_with_context(
    store: &Store,
    track: &Track,
    credit_sets: &mut Vec<VerifiedCreditSet>,
) -> Vec<Track> {
    let Some((release_id, recording_id, track_guid)) = verified_occurrence_ids(track) else {
        return Vec::new();
    };
    let Ok(Some(release)) = store.get_provider_cache(RELEASE_CACHE, release_id) else {
        return Vec::new();
    };
    let Some(raw) = exact_release_occurrence(&release, release_id, recording_id, track_guid) else {
        return Vec::new();
    };
    if !matches_cached_parser_occurrence(track, &release, recording_id, track_guid) {
        return Vec::new();
    }
    let Some(raw_credits) = occurrence_credits(raw, &release) else {
        return Vec::new();
    };
    if raw_credits.len() > 16
        || !track_matches_cached_occurrence(track, &release, raw, &raw_credits)
    {
        return Vec::new();
    }
    let mut all_names: Vec<Vec<String>> = raw_credits
        .iter()
        .map(|credit| vec![credit.name.clone()])
        .collect();
    let mut variants = Vec::new();
    for (index, credit) in raw_credits.iter().enumerate() {
        let Some(mbid) = credit.artist_id.as_deref() else {
            continue;
        };
        let Ok(Some(profile)) = store.get_provider_cache(ARTIST_PROFILE_CACHE, mbid) else {
            continue;
        };
        if profile["id"].as_str() != Some(mbid) {
            continue;
        }
        let mut names = Vec::<String>::new();
        if let Some(name) = profile["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
        {
            names.push(name.to_owned());
        }
        names.extend(
            profile["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|alias| {
                    !alias
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("Search hint"))
                })
                .filter_map(|alias| alias["name"].as_str())
                .filter(|name| !name.trim().is_empty() && name.len() <= 256)
                .map(str::to_owned),
        );
        let canonical = names.first().cloned();
        names = canonical
            .into_iter()
            .chain(names.into_iter().skip(1).collect::<Vec<_>>())
            .collect();
        names.extend(
            crate::artist_alias_discovery::verified_wikidata_alias_names(store, mbid, &profile),
        );
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| {
            !name.trim().is_empty()
                && name.len() <= 256
                && seen.insert(crate::matching::normalize(name))
        });
        all_names[index].extend(names.clone());
        for name in names {
            if variants.len() >= 32 {
                break;
            }
            if name.len() > 256 || name == credit.name {
                continue;
            }
            let mut replacement = track.clone();
            replacement.artist = raw_credits
                .iter()
                .enumerate()
                .map(|(credit_index, current)| {
                    let current_name = if credit_index == index {
                        name.as_str()
                    } else {
                        current.name.as_str()
                    };
                    format!(
                        "{current_name}{}",
                        current.join_phrase.as_deref().unwrap_or_default()
                    )
                })
                .collect::<String>();
            if !variants
                .iter()
                .any(|variant: &Track| variant.artist == replacement.artist)
            {
                variants.push(replacement);
            }
        }
    }
    credit_sets.push(VerifiedCreditSet {
        names: all_names,
        join_phrases: raw_credits
            .iter()
            .map(|credit| credit.join_phrase.clone().unwrap_or_default())
            .collect(),
        isrc: None,
    });
    variants
}

fn valid_mbid(value: &str) -> bool {
    let parts = value.split('-').collect::<Vec<_>>();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(parts).all(|(len, part)| {
            part.len() == *len && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

#[derive(Debug, Clone)]
pub struct VerifiedMusicBrainzOccurrence {
    pub release_id: String,
    pub recording_id: String,
    pub track_guid: String,
    pub title: String,
    pub duration_seconds: f64,
    pub artist_ids: Vec<String>,
    pub isrcs: Vec<String>,
}

/// Revalidate a saved MusicBrainz release row against its exact cached raw
/// release before using its recording ID, ISRCs, credits, or runtime as a
/// locator for independent recording metadata.
pub fn verified_musicbrainz_occurrence(
    store: &Store,
    track: &Track,
) -> Option<VerifiedMusicBrainzOccurrence> {
    let (release_id, recording_id, track_guid) = verified_occurrence_ids(track)?;
    let release = store.get_provider_cache(RELEASE_CACHE, release_id).ok()??;
    let row = exact_release_occurrence(&release, release_id, recording_id, track_guid)?;
    if !matches_cached_parser_occurrence(track, &release, recording_id, track_guid) {
        return None;
    }
    let credits = occurrence_credits(row, &release)?;
    if credits.is_empty()
        || credits.len() > MAX_CREDIT_ARTISTS
        || !track_matches_cached_occurrence(track, &release, row, &credits)
    {
        return None;
    }
    let artist_ids = credits
        .iter()
        .map(|credit| credit.artist_id.clone())
        .collect::<Option<Vec<_>>>()?;
    if artist_ids.iter().any(|id| !valid_mbid(id) || id.is_empty()) {
        return None;
    }
    let duration_seconds = track.duration_seconds?;
    let isrcs = row["recording"]["isrcs"]
        .as_array()
        .or_else(|| release["isrcs"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(crate::recording_identity::normalize_isrc)
        .collect::<Option<std::collections::BTreeSet<_>>>()?
        .into_iter()
        .collect::<Vec<_>>();
    Some(VerifiedMusicBrainzOccurrence {
        release_id: release_id.to_owned(),
        recording_id: recording_id.to_owned(),
        track_guid: track_guid.to_owned(),
        title: track.title.clone(),
        duration_seconds,
        artist_ids,
        isrcs,
    })
}

/// Recording-specific ISRC linkage; release-wide ISRC lists are insufficient.
pub fn verified_musicbrainz_recording_isrc_membership(
    store: &Store,
    track: &Track,
    isrc: &str,
) -> Option<String> {
    let occurrence = verified_musicbrainz_occurrence(store, track)?;
    let normalized = crate::recording_identity::normalize_isrc(isrc)?;
    let release = store
        .get_provider_cache(RELEASE_CACHE, &occurrence.release_id)
        .ok()??;
    let row = exact_release_occurrence(
        &release,
        &occurrence.release_id,
        &occurrence.recording_id,
        &occurrence.track_guid,
    )?;
    row["recording"]["isrcs"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter_map(crate::recording_identity::normalize_isrc)
        .any(|code| code == normalized)
        .then_some(occurrence.recording_id)
}

pub fn verified_occurrence_ids(track: &Track) -> Option<(&str, &str, &str)> {
    if track.provider != "catalog"
        || track.provenance["sourceKind"].as_str() != Some("catalog")
        || track.provenance["catalogProvider"].as_str() != Some("musicbrainz")
    {
        return None;
    }
    let release_id = track.provenance["releaseId"].as_str()?;
    let recording_id = track.provenance["recordingId"].as_str()?;
    let track_guid = track.provenance["trackGuid"].as_str()?;
    if !valid_mbid(release_id) || !valid_mbid(recording_id) || !valid_mbid(track_guid) {
        return None;
    }
    let expected_id = format!(
        "catalog:musicbrainz:{release_id}:{}:{}:{}:{recording_id}",
        track.provenance["mediumPosition"].as_u64()?,
        track.provenance["trackPosition"].as_str()?,
        track.provenance["occurrence"].as_u64()?
    );
    if track.id != expected_id || track.provider_id != expected_id.strip_prefix("catalog:")? {
        return None;
    }
    Some((release_id, recording_id, track_guid))
}

fn exact_release_occurrence<'a>(
    release: &'a Value,
    release_id: &str,
    recording_id: &str,
    track_guid: &str,
) -> Option<&'a Value> {
    if release["id"].as_str() != Some(release_id) {
        return None;
    }
    let mut matched = release["media"]
        .as_array()?
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().into_iter().flatten())
        .filter(|row| {
            row["id"].as_str() == Some(track_guid)
                && row["recording"]["id"].as_str() == Some(recording_id)
        });
    let one = matched.next()?;
    matched.next().is_none().then_some(one)
}

fn matches_cached_parser_occurrence(
    track: &Track,
    release: &Value,
    recording_id: &str,
    track_guid: &str,
) -> bool {
    let Some(release_id) = release["id"].as_str() else {
        return false;
    };
    let parsed = crate::artists::parse_musicbrainz_release_tracks(
        release,
        release_id,
        &track.provenance["requestedReleaseSourceUrl"]
            .as_str()
            .unwrap_or_default(),
        track.provenance["representativeEdition"]
            .as_bool()
            .unwrap_or(false),
        None,
    );
    let mut matches = parsed.into_iter().filter(|candidate| {
        candidate.provenance["recordingId"].as_str() == Some(recording_id)
            && candidate.provenance["trackGuid"].as_str() == Some(track_guid)
    });
    let Some(expected) = matches.next() else {
        return false;
    };
    if matches.next().is_some() {
        return false;
    }
    expected.id == track.id
        && expected.provider == track.provider
        && expected.provider_id == track.provider_id
        && expected.source_url == track.source_url
        && expected.title == track.title
        && expected.artist == track.artist
        && expected.album == track.album
        && expected.duration_seconds == track.duration_seconds
        && expected.provenance["mediumPosition"] == track.provenance["mediumPosition"]
        && expected.provenance["trackPosition"] == track.provenance["trackPosition"]
        && expected.provenance["occurrence"] == track.provenance["occurrence"]
        && expected.provenance["artistCredits"] == track.provenance["artistCredits"]
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawCredit {
    name: String,
    artist_id: Option<String>,
    credited_as: Option<String>,
    join_phrase: Option<String>,
}

fn credits(value: &Value) -> Vec<RawCredit> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| {
                    item["artist"]["name"]
                        .as_str()
                        .filter(|name| !name.trim().is_empty())
                })?;
            Some(RawCredit {
                name: name.to_owned(),
                artist_id: item["artist"]["id"]
                    .as_str()
                    .filter(|id| valid_mbid(id))
                    .map(str::to_owned),
                credited_as: item["name"].as_str().map(str::to_owned),
                join_phrase: item["joinphrase"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

fn occurrence_credits<'a>(row: &'a Value, release: &'a Value) -> Option<Vec<RawCredit>> {
    let recording = credits(&row["recording"]["artist-credit"]);
    let track = credits(&row["artist-credit"]);
    let source = if !recording.is_empty() {
        &row["recording"]["artist-credit"]
    } else if !track.is_empty() {
        &row["artist-credit"]
    } else {
        &release["artist-credit"]
    };
    let parsed = credits(source);
    (!parsed.is_empty()).then_some(parsed)
}

fn track_matches_cached_occurrence(
    track: &Track,
    release: &Value,
    row: &Value,
    raw_credits: &[RawCredit],
) -> bool {
    let release_id = track.provenance["releaseId"].as_str().unwrap_or_default();
    if track.source_url != format!("https://musicbrainz.org/release/{release_id}")
        || track.provenance["sourceUrl"].as_str() != Some(track.source_url.as_str())
        || track.provenance["releaseId"].as_str() != release["id"].as_str()
        || track.album.as_deref() != release["title"].as_str()
        || row["title"].as_str() != Some(track.title.as_str())
    {
        return false;
    }
    let length_ms = row["recording"]["length"]
        .as_u64()
        .or_else(|| row["length"].as_u64());
    let Some(expected) = length_ms.map(|ms| ms as f64 / 1000.0) else {
        return false;
    };
    if track
        .duration_seconds
        .is_none_or(|value| !value.is_finite() || (value - expected).abs() > 0.000_001)
    {
        return false;
    }
    let provenance_credits = track.provenance["artistCredits"].as_array();
    let Some(provenance_credits) = provenance_credits else {
        return false;
    };
    if provenance_credits.len() != raw_credits.len() {
        return false;
    }
    for (actual, raw) in provenance_credits.iter().zip(raw_credits) {
        if actual["name"].as_str() != Some(raw.name.as_str())
            || actual["creditedAs"].as_str() != raw.credited_as.as_deref()
            || actual["joinPhrase"].as_str() != raw.join_phrase.as_deref()
            || actual["role"].as_str() != Some("artist credit")
            || actual["artist"]["provider"].as_str() != Some("musicbrainz")
            || actual["artist"]["id"].as_str() != raw.artist_id.as_deref()
        {
            return false;
        }
    }
    let rendered = raw_credits
        .iter()
        .map(|credit| {
            format!(
                "{}{}",
                credit.name,
                credit.join_phrase.as_deref().unwrap_or_default()
            )
        })
        .collect::<String>();
    track.artist == rendered
}

impl burrata_store::hooks::ArtistAliasContext for VerifiedPlaybackArtistAliases {
    fn tracks(&self) -> &[Track] {
        Self::tracks(self)
    }
    fn matching_verified_credit_names(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<Vec<String>> {
        Self::matching_verified_credit_names(self, source, candidate_artist)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_helpers {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    pub fn release_fixture() -> Value {
        json!({"id":"4f7f6950-29cc-448d-a25b-445e383612f1","title":"A Portrait of Nikolai Kaufman","artist-credit":[{"name":"Le Mystère Des Voix Bulgares","joinphrase":"","artist":{"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea","name":"Bulgarian State Radio & Television Female Vocal Choir"}}],"media":[{"position":1,"tracks":[{"id":"dc536c4a-0300-407f-b89f-50b6da98045d","number":"2","position":2,"title":"Duda E Bolna Legnada (Duda Lays Sick)","artist-credit":[{"name":"Le Mystère Des Voix Bulgares","joinphrase":"","artist":{"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea","name":"Bulgarian State Radio & Television Female Vocal Choir"}}],"recording":{"id":"d0b8d1b1-05c3-4422-ae75-a5aae859d8dd","title":"Duda E Bolna Legnada (Duda Lays Sick)","length":162320,"artist-credit":[{"name":"Le Mystère Des Voix Bulgares","joinphrase":"","artist":{"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea","name":"Bulgarian State Radio & Television Female Vocal Choir"}}]}}]}]})
    }
    pub fn cached_store(release: &Value, profile: Option<&Value>) -> (tempfile::TempDir, Store) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("cache.sqlite");
        let store = crate::test_support::open_store(&path).unwrap();
        store
            .set_provider_cache(
                RELEASE_CACHE,
                "4f7f6950-29cc-448d-a25b-445e383612f1",
                release,
                3600,
            )
            .unwrap();
        if let Some(profile) = profile {
            store
                .set_provider_cache(
                    ARTIST_PROFILE_CACHE,
                    "80fb9c75-af15-4a6b-9528-715f9ef4ebea",
                    profile,
                    3600,
                )
                .unwrap();
        }
        (dir, store)
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::{cached_store, release_fixture};
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn musicbrainz_missing_joinphrase_means_empty_only_for_final_credit() {
        let final_credit =
            json!({"name":"Solo Artist","artist":{"id":"00000000-0000-4000-8000-000000000001"}});
        assert_eq!(
            verified_musicbrainz_joinphrase(&final_credit, true),
            Some("")
        );
        assert_eq!(verified_musicbrainz_joinphrase(&final_credit, false), None);
        let null_final = json!({"joinphrase":null});
        assert_eq!(verified_musicbrainz_joinphrase(&null_final, true), Some(""));
        let malformed_final = json!({"joinphrase":7});
        assert_eq!(
            verified_musicbrainz_joinphrase(&malformed_final, true),
            None
        );
        let explicit_join = json!({"joinphrase":" feat. "});
        assert_eq!(
            verified_musicbrainz_joinphrase(&explicit_join, false),
            Some(" feat. ")
        );
    }

    #[test]
    fn musicbrainz_verified_flat_credits_allow_only_unique_complete_reordering() {
        fn profile(store: &Store, id: &str, name: &str, aliases: &[&str]) {
            store
                .set_retained_provider_cache(
                    ARTIST_PROFILE_CACHE,
                    id,
                    &json!({
                        "id":id,
                        "name":name,
                        "aliases":aliases.iter().map(|alias| json!({"name":alias,"type":"Artist name"})).collect::<Vec<_>>()
                    }),
                )
                .unwrap();
        }
        fn track(credits: &[(&str, &str, &str)]) -> Track {
            let release_id = "00000000-0000-4000-8000-000000000901";
            let source_url = format!("https://musicbrainz.org/release/{release_id}");
            let artist = credits
                .iter()
                .map(|(_, name, join)| format!("{name}{join}"))
                .collect::<String>();
            Track {
                id: "catalog:musicbrainz:flat-credit-test".into(),
                provider: "catalog".into(),
                provider_id: "musicbrainz:flat-credit-test".into(),
                source_url: source_url.clone(),
                artist,
                title: "Minor Swing (Restored Edition '25)".into(),
                duration_seconds: Some(195.0),
                provenance: json!({
                    "artistCredits":credits.iter().map(|(id,name,join)| json!({
                        "artist":{"id":id,"provider":"musicbrainz"},
                        "creditedAs":name,
                        "joinPhrase":join,
                        "name":name,
                        "role":"artist credit",
                        "sourceUrl":source_url
                    })).collect::<Vec<_>>(),
                    "catalogProvider":"musicbrainz",
                    "releaseId":release_id,
                    "sourceKind":"catalog",
                    "sourceUrl":source_url
                }),
                ..Track::default()
            }
        }

        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("flat-credit-alias.sqlite"))
                .unwrap();
        let django_id = "650bf385-6f6d-4992-a3b9-779d144920a4";
        let grappelli_id = "bfc03211-a3a2-4700-8fa3-00968c02c5d0";
        profile(&store, django_id, "Django Reinhardt", &[]);
        profile(
            &store,
            grappelli_id,
            "Stéphane Grappelli",
            &["Stephane Grappelli"],
        );
        let source = track(&[
            (django_id, "Django Reinhardt", " & "),
            (grappelli_id, "Stéphane Grappelli", ""),
        ]);
        let aliases = cached_verified_playback_artist_aliases(&store, &source);
        let reordered = "Stephane Grappelli, Django Reinhardt";
        let materialized = aliases
            .matching_track(&source, reordered)
            .expect("exact profile aliases should match a unique full flat credit set");
        assert_eq!(materialized.artist, reordered);
        assert!(aliases.matching_track(&source, "").is_none());
        assert!(aliases
            .matching_verified_credit_names(&source, "")
            .is_none());
        assert_eq!(
            aliases.matching_verified_credit_names(&source, reordered),
            Some(vec!["Django Reinhardt".into(), "Stephane Grappelli".into()])
        );
        let variant = aliases
            .musicbrainz_credit_variant(&source, reordered)
            .expect("variant remains bound to exact source artist IDs");
        assert_eq!(
            variant.artist_ids,
            vec![django_id.to_owned(), grappelli_id.to_owned()]
        );
        assert_eq!(
            variant.requested_credits,
            vec![
                "Django Reinhardt".to_owned(),
                "Stéphane Grappelli".to_owned()
            ]
        );
        assert_eq!(
            variant.candidate_credits,
            vec![
                "Django Reinhardt".to_owned(),
                "Stephane Grappelli".to_owned()
            ]
        );
        let options = crate::recording_match::FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: true,
            allow_other_mixes: true,
            allow_different_lengths: true,
            max_shorter_by_seconds: 12,
            max_longer_by_seconds: 45,
            ..Default::default()
        };
        let catalog_candidate = crate::models::Candidate {
            id: "youtube:4LkgsHsIQkk".into(),
            provider: "youtube".into(),
            title: "Minor Swing".into(),
            duration_seconds: Some(198.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            source_metadata: Some(json!({
                "provider":"youtube",
                "playbackMusicCatalogCandidate":true,
                "catalogTitle":"Minor Swing",
                "catalogArtist":reordered
            })),
            ..Default::default()
        };
        let mut search_context =
            crate::recording_match_context::AssessmentContext::with_flexible_options(
                options.clone(),
            );
        let search_assessment = crate::recording_match_context::assess_with_aliases_and_context(
            &store,
            &source,
            &catalog_candidate,
            crate::recording_match::MatchLevel::Flexible,
            crate::recording_match::MatchStage::Search,
            std::slice::from_ref(&materialized),
            &[],
            None,
            &[],
            &mut search_context,
        );
        assert_eq!(
            search_assessment.dimensions.artists,
            crate::recording_match::Comparison::Agree
        );
        assert_eq!(
            search_assessment.action,
            crate::recording_match::MatchAction::Inspect
        );
        let fresh_without_artist = crate::models::Candidate {
            source_metadata: Some(json!({"provider":"youtube","channelId":"UC-verified"})),
            ..catalog_candidate.clone()
        };
        let mut resolved_context =
            crate::recording_match_context::AssessmentContext::with_flexible_options(
                options.clone(),
            );
        let resolved_assessment = crate::recording_match_context::assess_with_aliases_and_context(
            &store,
            &source,
            &fresh_without_artist,
            crate::recording_match::MatchLevel::Flexible,
            crate::recording_match::MatchStage::Resolved,
            std::slice::from_ref(&materialized),
            &[],
            None,
            &[],
            &mut resolved_context,
        );
        assert_eq!(
            resolved_assessment.dimensions.artists,
            crate::recording_match::Comparison::Unknown
        );
        assert_ne!(
            resolved_assessment.action,
            crate::recording_match::MatchAction::Accept
        );
        let fresh_with_artist = crate::models::Candidate {
            title: "Minor Swing (Remastered)".into(),
            source_metadata: Some(json!({
                "provider":"youtube",
                "artist":"Stephane Grappelli, Django Reinhardt",
                "catalogTitle":"Minor Swing (Remastered)"
            })),
            ..catalog_candidate.clone()
        };
        let mut fresh_artist_context =
            crate::recording_match_context::AssessmentContext::with_flexible_options(
                options.clone(),
            );
        let resolved_with_artist = crate::recording_match_context::assess_with_aliases_and_context(
            &store,
            &source,
            &fresh_with_artist,
            crate::recording_match::MatchLevel::Flexible,
            crate::recording_match::MatchStage::Resolved,
            std::slice::from_ref(&materialized),
            &[],
            None,
            &[],
            &mut fresh_artist_context,
        );
        // This synthetic resolved candidate is not bound to fresh extractor
        // metadata, so its artist string is not trusted for the resolved artist
        // dimension. The alias normalization above is exercised by the search
        // candidate; resolved acceptance is checked only with the bound record below.
        assert_ne!(
            resolved_with_artist.action,
            crate::recording_match::MatchAction::Accept,
            "unbound metadata cannot establish a resolved artist identity"
        );

        // A realistic fresh yt-dlp resolution is bound to the selected video
        // ID and carries the same reordered credited names. Under Flexible
        // release permission, the recognized Remastered 2020 label is an
        // allowed release-only alternative to the requested restored edition.
        let fresh_bound_with_artist = crate::models::Candidate {
            title: "Minor Swing (Remastered 2020)".into(),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"4LkgsHsIQkk",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Minor Swing (Remastered 2020)",
                "catalogTitle":"Minor Swing (Remastered 2020)",
                "artist":"Stephane Grappelli, Django Reinhardt",
                "artists":["Stephane Grappelli", "Django Reinhardt"],
                "artistCount":2,
                "duration":198.0
            })),
            ..catalog_candidate.clone()
        };
        let mut fresh_bound_context =
            crate::recording_match_context::AssessmentContext::with_flexible_options(
                options.clone(),
            );
        let fresh_bound_assessment =
            crate::recording_match_context::assess_with_aliases_and_context(
                &store,
                &source,
                &fresh_bound_with_artist,
                crate::recording_match::MatchLevel::Flexible,
                crate::recording_match::MatchStage::Resolved,
                std::slice::from_ref(&materialized),
                &[],
                None,
                &[],
                &mut fresh_bound_context,
            );
        assert_eq!(
            fresh_bound_assessment.dimensions.title,
            crate::recording_match::Comparison::Agree,
            "{fresh_bound_assessment:?}"
        );
        assert_eq!(
            fresh_bound_assessment.dimensions.artists,
            crate::recording_match::Comparison::Agree,
            "{fresh_bound_assessment:?}"
        );
        assert_eq!(
            fresh_bound_assessment.dimensions.runtime,
            crate::recording_match::Comparison::Agree,
            "{fresh_bound_assessment:?}"
        );
        assert_eq!(
            fresh_bound_assessment.dimensions.version,
            crate::recording_match::Comparison::Conflict,
            "{fresh_bound_assessment:?}"
        );
        assert_eq!(
            fresh_bound_assessment.action,
            crate::recording_match::MatchAction::Accept,
            "{fresh_bound_assessment:?}"
        );
        assert_eq!(
            fresh_bound_assessment.alternative_kind,
            Some(crate::recording_match::AlternativeKind::Release),
            "{fresh_bound_assessment:?}"
        );

        for invalid in [
            "Stephane Grappelli",
            "Stephane Grappelli, Django Reinhardt, Quintette du Hot Club de France",
            "Unknown Artist, Django Reinhardt",
        ] {
            assert!(
                aliases.matching_track(&source, invalid).is_none(),
                "{invalid}"
            );
            assert!(
                aliases
                    .musicbrainz_credit_variant(&source, invalid)
                    .is_none(),
                "{invalid}"
            );
        }

        // Flat matching must preserve an atomic artist name containing list punctuation.
        let atomic_id = "00000000-0000-4000-8000-000000000902";
        profile(&store, atomic_id, "Earth, Wind & Fire", &[]);
        let atomic_source = track(&[
            (atomic_id, "Earth, Wind & Fire", " & "),
            (django_id, "Django Reinhardt", ""),
        ]);
        let atomic_aliases = cached_verified_playback_artist_aliases(&store, &atomic_source);
        assert!(atomic_aliases
            .matching_track(&atomic_source, "Django Reinhardt, Earth, Wind & Fire")
            .is_some());

        // Duplicate alias ownership across the exact request IDs is ambiguous and fails closed.
        let ambiguous_id = "00000000-0000-4000-8000-000000000903";
        profile(&store, ambiguous_id, "Other Artist", &["Shared Alias"]);
        profile(&store, django_id, "Django Reinhardt", &["Shared Alias"]);
        let ambiguous_source = track(&[
            (django_id, "Django Reinhardt", " & "),
            (ambiguous_id, "Other Artist", ""),
        ]);
        let ambiguous_aliases = cached_verified_playback_artist_aliases(&store, &ambiguous_source);
        assert!(ambiguous_aliases
            .matching_track(&ambiguous_source, "Shared Alias, Shared Alias")
            .is_none());
        assert!(ambiguous_aliases
            .matching_track(&ambiguous_source, "Django Reinhardt, Other Artist")
            .is_some());

        // Role-bearing joins are never reordered or collapsed into flat "and" joins.
        let role_source = track(&[
            (django_id, "Django Reinhardt", " feat. "),
            (grappelli_id, "Stéphane Grappelli", ""),
        ]);
        let role_aliases = cached_verified_playback_artist_aliases(&store, &role_source);
        assert!(role_aliases
            .matching_track(&role_source, "Stéphane Grappelli, Django Reinhardt")
            .is_none());
        assert!(role_aliases
            .matching_track(&role_source, "Django Reinhardt feat. Stephane Grappelli")
            .is_some());
        assert!(role_aliases
            .musicbrainz_credit_variant(&role_source, "Django Reinhardt feat. Stephane Grappelli")
            .is_some());
        assert!(role_aliases
            .musicbrainz_credit_variant(&role_source, "Stéphane Grappelli, Django Reinhardt")
            .is_none());

        let solo_source = track(&[(grappelli_id, "Stéphane Grappelli", "")]);
        let solo_aliases = cached_verified_playback_artist_aliases(&store, &solo_source);
        assert!(solo_aliases
            .matching_track(&solo_source, "Stephane Grappelli")
            .is_some());
        assert!(solo_aliases
            .matching_track(&solo_source, "Unrelated Artist")
            .is_none());
        assert!(solo_aliases
            .musicbrainz_credit_variant(&solo_source, "Stephane Grappelli")
            .is_some());
    }

    #[test]
    fn legacy_discogs_roleless_primary_evidence_survives_hydration() {
        let mut raw = Track::default();
        raw.provider = "catalog".into();
        raw.artist = "Unknown artist".into();
        raw.provenance = json!({
            "catalogProvider":"discogs",
            "artistCredits":[{"name":"Gillian Welch","role":"","artist":{"provider":"discogs","id":"255403"}}]
        });
        let raw_credit = &raw.provenance["artistCredits"][0];
        assert!(is_legacy_discogs_roleless_primary_credit(&raw, raw_credit));
        assert_eq!(
            legacy_discogs_roleless_primary_performer_names(&raw),
            Some(vec!["Gillian Welch".to_owned()])
        );
        assert_eq!(
            recovered_discogs_performer_artist(&raw),
            Some("Gillian Welch".to_owned())
        );
        let raw_identity = crate::recording_identity::RecordingIdentity::from_track(&raw);
        assert_eq!(raw_identity.credits.len(), 1);
        assert!(!raw_identity.credits_uncertain);
        assert!(crate::recording_identity::is_primary_performer_role(
            &raw_identity.credits[0].role
        ));

        let mut hydrated = raw.clone();
        hydrated.artist = "Gillian Welch".into();
        let hydrated_credit = &hydrated.provenance["artistCredits"][0];
        assert!(is_legacy_discogs_roleless_primary_credit(
            &hydrated,
            hydrated_credit
        ));
        assert_eq!(
            legacy_discogs_roleless_primary_performer_names(&hydrated),
            Some(vec!["Gillian Welch".to_owned()])
        );
        assert_eq!(recovered_discogs_performer_artist(&hydrated), None);
        let hydrated_identity = crate::recording_identity::RecordingIdentity::from_track(&hydrated);
        assert_eq!(hydrated_identity.credits, raw_identity.credits);
        assert_eq!(
            hydrated_identity.credits_uncertain,
            raw_identity.credits_uncertain
        );
    }

    #[test]
    fn discogs_primary_artist_is_recoverable_but_vocals_only_is_not_primary() {
        let mut primary = Track::default();
        primary.provider = "catalog".into();
        primary.artist = "Unknown artist".into();
        primary.provenance = json!({
            "catalogProvider":"discogs",
            "artistCredits":[{"name":"Gillian Welch","role":"Primary Artist","artist":{"provider":"discogs","id":"255403"}}]
        });
        assert_eq!(
            recovered_discogs_performer_artist(&primary),
            Some("Gillian Welch".to_owned())
        );
        let primary_identity = crate::recording_identity::RecordingIdentity::from_track(&primary);
        assert!(crate::recording_identity::is_primary_performer_role(
            &primary_identity.credits[0].role
        ));
        let mut hydrated_primary = primary.clone();
        hydrated_primary.artist = "Gillian Welch".into();
        let hydrated_identity =
            crate::recording_identity::RecordingIdentity::from_track(&hydrated_primary);
        assert_eq!(hydrated_identity.credits, primary_identity.credits);

        let mut vocals = primary;
        vocals.provenance["artistCredits"][0]["role"] = json!("Vocals");
        assert_eq!(recovered_discogs_performer_artist(&vocals), None);
        let vocals_identity = crate::recording_identity::RecordingIdentity::from_track(&vocals);
        assert!(!crate::recording_identity::is_primary_performer_role(
            &vocals_identity.credits[0].role
        ));
    }

    #[test]
    fn discogs_artist_recovery_rejects_oversized_or_unbounded_credit_sets() {
        let credit = json!({
            "name":"Gillian Welch",
            "role":"",
            "artist":{"provider":"discogs","id":"255403"}
        });
        let mut oversized = Track::default();
        oversized.provider = "catalog".into();
        oversized.artist = "Unknown artist".into();
        oversized.provenance = json!({
            "catalogProvider":"discogs",
            "artistCredits":(0..33).map(|_| credit.clone()).collect::<Vec<_>>()
        });
        assert_eq!(
            legacy_discogs_roleless_primary_performer_names(&oversized),
            None
        );
        assert_eq!(recovered_discogs_performer_artist(&oversized), None);

        for invalid_name in ["x".repeat(513), "Lead\nArtist".to_owned()] {
            let mut malformed = Track::default();
            malformed.provider = "catalog".into();
            malformed.artist = "Unknown artist".into();
            malformed.provenance = json!({
                "catalogProvider":"discogs",
                "artistCredits":[{
                    "name":invalid_name,
                    "role":"Primary Artist",
                    "artist":{"provider":"discogs","id":"255403"}
                }]
            });
            assert_eq!(recovered_discogs_performer_artist(&malformed), None);
        }

        let mut malformed_role = Track::default();
        malformed_role.provider = "catalog".into();
        malformed_role.artist = "Unknown artist".into();
        malformed_role.provenance = json!({
            "catalogProvider":"discogs",
            "artistCredits":[{
                "name":"Gillian Welch",
                "role":"Primary Artist".repeat(100),
                "artist":{"provider":"discogs","id":"255403"}
            }]
        });
        assert_eq!(recovered_discogs_performer_artist(&malformed_role), None);
    }

    #[test]
    fn discogs_exact_occurrence_binds_each_performer_alias_without_inventing_names() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/discogs-prolific-credit-identity.json"
        ))
        .unwrap();
        let raw = &fixture["release"];
        let track = crate::artists::parse_discogs_release_tracks(
            raw,
            "38549214",
            "https://www.discogs.com/release/38549214",
            false,
            None,
        )
        .remove(0);
        let dir = tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("discogs.sqlite")).unwrap();
        store
            .set_retained_provider_cache(DISCOGS_ALIAS_RELEASE_CACHE, "38549214", raw)
            .unwrap();
        assert!(
            cached_verified_playback_artist_aliases(&store, &track).has_verified_credit_sets()
                == false
        );
        for profile in fixture["profiles"].as_array().unwrap() {
            store
                .set_retained_provider_cache(
                    DISCOGS_ALIAS_PROFILE_CACHE,
                    &profile["id"].as_u64().unwrap().to_string(),
                    profile,
                )
                .unwrap();
        }
        let context = cached_verified_playback_artist_aliases(&store, &track);
        assert!(context.has_verified_credit_sets());
        let title = fixture["officialTitle"].as_str().unwrap();
        let artist = crate::source_fallback::youtube_flat_artist_credit(title).unwrap();
        let variant = context.matching_track(&track, &artist).unwrap();
        assert!(crate::source_fallback::youtube_catalog_title_matches(
            &variant,
            "Sacrifices",
            &artist
        ));
        assert!(context
            .matching_track(&track, "Nipsey Hussle, Bino Rideaux, Unrelated Guest")
            .is_none());
        assert!(context
            .matching_track(&track, "Nipsey Hussle, Bino Rideaux")
            .is_none());
        let mut forged = track.clone();
        forged.provenance["artistCredits"][2]["artist"]["id"] = json!("123");
        assert!(
            !cached_verified_playback_artist_aliases(&store, &forged).has_verified_credit_sets()
        );
        let mut changed = track.clone();
        changed.title = "Other song".into();
        assert!(
            !cached_verified_playback_artist_aliases(&store, &changed).has_verified_credit_sets()
        );
        assert!(track.duration_seconds.is_none());
        assert!(track.artist.ends_with("James Fauntleroy II"));
        let mut saved = track.clone();
        saved.provenance["manualFields"] = json!({});
        assert!(cached_verified_playback_artist_aliases(&store, &saved).has_verified_credit_sets());
        // App overlays are irrelevant; every provider identity coordinate and
        // complete artist credit still has to match raw public evidence.
        for key in [
            "sourceKind",
            "catalogProvider",
            "sourceUrl",
            "releaseId",
            "mediumPosition",
            "trackPosition",
            "occurrence",
            "trackId",
            "parentTitle",
            "artistCredits",
        ] {
            let mut changed = saved.clone();
            changed.provenance[key] = json!("changed");
            assert!(
                !cached_verified_playback_artist_aliases(&store, &changed)
                    .has_verified_credit_sets(),
                "{key}"
            );
        }
        saved.artist = "Nipsey Hussle,Bino Rideaux".into();
        saved.provenance["manualFields"] = json!({"artist":true});
        assert!(!cached_verified_playback_artist_aliases(&store, &saved).has_verified_credit_sets());
    }

    #[test]
    fn discogs_placeholder_artist_zero_is_not_an_identity_proof() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/discogs-prolific-credit-identity.json"
        ))
        .unwrap();
        let mut raw = fixture["release"].clone();
        raw["tracklist"][0]["artists"][0]["id"] = json!(0);
        let track = crate::artists::parse_discogs_release_tracks(
            &raw,
            "38549214",
            "https://www.discogs.com/release/38549214",
            false,
            None,
        )
        .remove(0);
        let dir = tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("discogs-placeholder.sqlite"))
            .unwrap();
        store
            .set_retained_provider_cache(DISCOGS_ALIAS_RELEASE_CACHE, "38549214", &raw)
            .unwrap();

        let refs = verified_discogs_credit_refs(&store, &track).unwrap();
        assert!(!refs.iter().any(|(id, _)| id == "0"));
        assert_eq!(refs.len(), 2, "other valid performers keep their proof");
        assert!(refs.iter().any(|(id, _)| id == "4908344"));
        assert!(refs.iter().any(|(id, _)| id == "737282"));
    }

    fn fixture_track() -> Track {
        Track {
            id: "catalog:musicbrainz:4f7f6950-29cc-448d-a25b-445e383612f1:1:2:1:d0b8d1b1-05c3-4422-ae75-a5aae859d8dd".into(),
            provider: "catalog".into(), provider_id: "musicbrainz:4f7f6950-29cc-448d-a25b-445e383612f1:1:2:1:d0b8d1b1-05c3-4422-ae75-a5aae859d8dd".into(), source_url: "https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1".into(),
            artist: "Le Mystère Des Voix Bulgares".into(), title: "Duda E Bolna Legnada (Duda Lays Sick)".into(),
            album: Some("A Portrait of Nikolai Kaufman".into()), duration_seconds: Some(162.32),
            provenance: json!({"sourceKind":"catalog","catalogProvider":"musicbrainz","sourceUrl":"https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1","releaseId":"4f7f6950-29cc-448d-a25b-445e383612f1","mediumPosition":1,"trackPosition":"2","occurrence":1,"recordingId":"d0b8d1b1-05c3-4422-ae75-a5aae859d8dd","trackGuid":"dc536c4a-0300-407f-b89f-50b6da98045d","artistCredits":[{"name":"Le Mystère Des Voix Bulgares","artist":{"provider":"musicbrainz","id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea"},"role":"artist credit","creditedAs":"Le Mystère Des Voix Bulgares","joinPhrase":"","sourceUrl":"https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1"}]}),
            ..Track::default()
        }
    }

    #[test]
    fn unique_scoped_name_profile_adds_lexical_alias_without_credit_set() {
        let dir = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&dir.path().join("scoped-name.sqlite")).unwrap();
        let mut track = Track::default();
        track.provider = "spotify".into();
        track.artist = "Lakis Chalkias".into();
        let key = format!(
            "v1:{:x}",
            sha2::Sha256::digest(crate::matching::normalize_single_artist_name(&track.artist))
        );
        let id = "612d1573-bdea-4657-bfc9-f78593c9ab09";
        store
            .set_provider_cache(
                "artists.alias-discovery.scoped-name-search.v1",
                &key,
                &serde_json::json!({"outcome":"unique_exact_name_profile","artistId":id}),
                3600,
            )
            .unwrap();
        store
            .set_retained_provider_cache(
                ARTIST_PROFILE_CACHE,
                id,
                &serde_json::json!({"id":id,"name":"Lakis Halkias","aliases":[{"name":"Lakis Chalkias"}]}),
            )
            .unwrap();

        let context = cached_verified_playback_artist_aliases(&store, &track);
        assert!(!context.has_verified_credit_sets());
        assert!(context
            .tracks()
            .iter()
            .any(|variant| variant.artist == "Lakis Halkias"));
    }

    fn profile() -> Value {
        json!({"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea","name":"Bulgarian State Radio & Television Female Vocal Choir","aliases":[{"name":"Le Mystère Des Voix Bulgares"},{"name":"The Bulgarian State Television and Radio Female Choir"}]})
    }

    #[test]
    #[ignore = "explicit local cache/matching microbenchmark; excludes network and playback"]
    fn benchmark_verified_alias_cache_matching() {
        let mut raw_profile = profile();
        raw_profile["aliases"] = Value::Array(
            (0..80)
                .map(|index| json!({"name":format!("Synthetic alias {index}")}))
                .chain(std::iter::once(json!({"name":"Български хор"})))
                .collect(),
        );
        let (_directory, store) = cached_store(&release_fixture(), Some(&raw_profile));
        let source = fixture_track();
        let run = || {
            let mut context = cached_verified_playback_artist_aliases(&store, &source);
            assert!(context.has_verified_credit_sets());
            assert!(context.include_candidate_artist(&source, "Български хор"));
            assert!(context.matching_track(&source, "Български хор").is_some());
            assert!(!context.search_artist_candidates().is_empty());
            std::hint::black_box(context);
        };
        for _ in 0..3 {
            run();
        }
        #[cfg(target_os = "linux")]
        fn usage() -> Option<(f64, i64)> {
            let mut raw = std::mem::MaybeUninit::<libc::rusage>::uninit();
            if unsafe { libc::getrusage(libc::RUSAGE_SELF, raw.as_mut_ptr()) } != 0 {
                return None;
            }
            let raw = unsafe { raw.assume_init() };
            Some((
                raw.ru_utime.tv_sec as f64
                    + raw.ru_utime.tv_usec as f64 / 1_000_000.0
                    + raw.ru_stime.tv_sec as f64
                    + raw.ru_stime.tv_usec as f64 / 1_000_000.0,
                raw.ru_maxrss as i64,
            ))
        }
        #[cfg(not(target_os = "linux"))]
        fn usage() -> Option<(f64, i64)> {
            None
        }
        let before = usage();
        let mut timings_ms = Vec::new();
        for _ in 0..20 {
            let started = std::time::Instant::now();
            run();
            timings_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let after = usage();
        let cpu_seconds = before.zip(after).map(|(before, after)| after.0 - before.0);
        let peak_rss_kib = after.map(|value| value.1);
        println!(
            "{}",
            json!({"benchmark":"verified_alias_cache_matching_microbenchmark", "build":if cfg!(debug_assertions) {"debug"} else {"release"}, "warmupIterations":3,"measuredIterations":20,"timingsMs":timings_ms,"cpuSeconds":cpu_seconds,"processPeakRssKiB":peak_rss_kib,"scope":"local synthetic fixture: verified cache reader, late alias matching, variant and search rendering construction; excludes network, extraction, and playback"})
        );
    }

    #[test]
    fn verified_credit_sets_can_match_without_compatibility_tracks() {
        let source = fixture_track();
        let context = VerifiedPlaybackArtistAliases {
            source: Some(source.clone()),
            credit_sets: vec![VerifiedCreditSet {
                names: vec![vec![source.artist.clone(), "Български хор".into()]],
                join_phrases: vec![String::new()],
                isrc: None,
            }],
            ..Default::default()
        };
        assert!(context.tracks().is_empty());
        assert!(context.has_verified_credit_sets());
        assert!(context.matching_track(&source, "Български хор").is_some());
        assert_eq!(context.search_artist_candidates(), vec!["Български хор"]);
    }

    #[test]
    fn per_credit_matching_reaches_late_multilingual_aliases_without_dropping_guests() {
        let mut first: Vec<String> = (0..64).map(|i| format!("First alias {i}")).collect();
        first.push("Български хор".into());
        let mut second: Vec<String> = (0..64).map(|i| format!("Guest alias {i}")).collect();
        second.push("合唱団".into());
        let credits = VerifiedCreditSet {
            names: vec![first, second],
            join_phrases: vec![" feat. ".into(), "".into()],
            isrc: None,
        };
        assert!(credits.matches("Български хор feat. 合唱団"));
        assert!(credits.matches("Български хор, 合唱団"));
        assert!(!credits.matches("Български хор"));
        assert!(!credits.matches("合唱団 feat. Български хор"));
        assert!(!credits.matches("Български хор feat. Unknown Guest"));
        assert!(!credits.matches("Български хор and 合唱団"));
        assert!(!credits.matches("Български хор feat. 合唱団 feat. Extra"));
        let flat = VerifiedCreditSet {
            names: vec![
                vec!["Nipsey Hussle".into()],
                vec!["Bino Rideaux".into()],
                vec!["James Fauntleroy II".into(), "James Fauntleroy".into()],
            ],
            join_phrases: vec![", ".into(), ", ".into(), "".into()],
            isrc: None,
        };
        assert!(flat.matches("Nipsey Hussle and Bino Rideaux, James Fauntleroy"));
        for incomplete in [
            "Nipsey Hussle and Bino Rideaux",
            "Nipsey Hussle and James Fauntleroy",
            "Nipsey Hussle and Bino Rideaux, Wrong Guest",
            "Nipsey Hussle and Bino Rideaux, James",
            "Nipsey Hussle and Bino Rideaux, James Fauntleroy, Extra",
        ] {
            assert!(!flat.matches(incomplete), "{incomplete}");
        }
    }

    #[test]
    fn recognition_crosswalk_requires_exact_recording_isrc_not_release_codes() {
        let mut release = release_fixture();
        let code = "BGABC2600001";
        release["isrcs"] = json!([code]);
        let parsed = |raw: &Value| {
            crate::artists::parse_musicbrainz_release_tracks(
                raw,
                "4f7f6950-29cc-448d-a25b-445e383612f1",
                "https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1",
                false,
                None,
            )
            .remove(0)
        };
        let track = parsed(&release);
        let (_root, store) = cached_store(&release, None);
        assert_eq!(
            verified_musicbrainz_recording_isrc_membership(&store, &track, code),
            None
        );
        release["media"][0]["tracks"][0]["recording"]["isrcs"] = json!([code]);
        let mut track = parsed(&release);
        track.isrc = None;
        let (_root, store) = cached_store(&release, None);
        assert_eq!(
            verified_musicbrainz_recording_isrc_membership(&store, &track, code),
            Some("d0b8d1b1-05c3-4422-ae75-a5aae859d8dd".into())
        );
        assert_eq!(
            verified_musicbrainz_recording_isrc_membership(&store, &track, "BGABC2600002"),
            None
        );
        let mut edited = track.clone();
        edited.title = "Different recording".into();
        assert_eq!(
            verified_musicbrainz_recording_isrc_membership(&store, &edited, code),
            None
        );
    }

    #[test]
    fn actual_cached_release_parser_round_trips_exact_occurrence_and_rejects_forged_coordinates() {
        let release: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/musicbrainz-release-4f7f6950.json"
        ))
        .unwrap();
        let mut parsed = crate::artists::parse_musicbrainz_release_tracks(
            &release,
            "4f7f6950-29cc-448d-a25b-445e383612f1",
            "https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1",
            false,
            None,
        );
        let track = parsed
            .drain(..)
            .find(|track| {
                track.provenance["trackGuid"].as_str()
                    == Some("dc536c4a-0300-407f-b89f-50b6da98045d")
            })
            .unwrap();
        let (_directory, store) = cached_store(&release, Some(&profile()));
        assert!(!cached_verified_artist_alias_tracks(&store, &track).is_empty());

        let mut forged = track.clone();
        forged.provenance["trackPosition"] = json!("9");
        forged.id = format!(
            "catalog:musicbrainz:{}:{}:{}:{}:{}",
            forged.provenance["releaseId"].as_str().unwrap(),
            forged.provenance["mediumPosition"].as_u64().unwrap(),
            forged.provenance["trackPosition"].as_str().unwrap(),
            forged.provenance["occurrence"].as_u64().unwrap(),
            forged.provenance["recordingId"].as_str().unwrap(),
        );
        forged.provider_id = forged.id.strip_prefix("catalog:").unwrap().to_owned();
        assert!(cached_verified_artist_alias_tracks(&store, &forged).is_empty());
    }

    #[test]
    fn exact_release_occurrence_and_credit_cache_are_required_before_alias_expansion() {
        let release = release_fixture();
        let (_directory, store) = cached_store(&release, Some(&profile()));
        let track = fixture_track();
        let variants = cached_verified_artist_alias_tracks(&store, &track);
        assert!(variants
            .iter()
            .any(|v| v.artist == "Bulgarian State Radio & Television Female Vocal Choir"));
        assert!(!variants
            .iter()
            .any(|v| v.artist == "Bulgarian State Television Female Choir"));

        let mut forged = track.clone();
        forged.artist = "Unrelated Artist".into();
        forged.title = "Unrelated Recording".into();
        assert!(cached_verified_artist_alias_tracks(&store, &forged).is_empty());
        let mut wrong_mbid = track.clone();
        wrong_mbid.provenance["artistCredits"][0]["artist"]["id"] =
            json!("00000000-0000-4000-8000-000000000001");
        assert!(cached_verified_artist_alias_tracks(&store, &wrong_mbid).is_empty());
        let mut wrong_occurrence = track.clone();
        wrong_occurrence.provenance["recordingId"] = json!("00000000-0000-4000-8000-000000000001");
        assert!(cached_verified_artist_alias_tracks(&store, &wrong_occurrence).is_empty());

        for (field, value) in [
            ("mediumPosition", json!(2)),
            ("trackPosition", json!("9")),
            ("occurrence", json!(2)),
        ] {
            let mut forged_coordinate = track.clone();
            forged_coordinate.provenance[field] = value;
            assert!(
                cached_verified_artist_alias_tracks(&store, &forged_coordinate).is_empty(),
                "forged {field} must not authorize aliases"
            );
        }
    }

    #[test]
    fn multi_artist_credit_aliases_substitute_only_the_attached_ordered_member() {
        let mut release = release_fixture();
        let credit = |name: &str, join: &str, id: &str, canonical: &str| json!({"name":name,"joinphrase":join,"artist":{"id":id,"name":canonical}});
        let first = credit(
            "Le Mystère Des Voix Bulgares",
            " / ",
            "80fb9c75-af15-4a6b-9528-715f9ef4ebea",
            "Bulgarian State Radio & Television Female Vocal Choir",
        );
        let second_id = "00000000-0000-4000-8000-000000000001";
        let second = credit("Second Choir", "", second_id, "Canonical Second Choir");
        release["media"][0]["tracks"][0]["artist-credit"] = json!([first.clone(), second.clone()]);
        release["media"][0]["tracks"][0]["recording"]["artist-credit"] =
            json!([first.clone(), second.clone()]);
        let (_directory, store) = cached_store(&release, Some(&profile()));
        store.set_provider_cache(ARTIST_PROFILE_CACHE, second_id, &json!({"id":second_id,"name":"Canonical Second Choir","aliases":[{"name":"Second Choir Alias"}]}), 3600).unwrap();
        let mut track = fixture_track();
        track.artist = "Le Mystère Des Voix Bulgares / Second Choir".into();
        track.provenance["trackGuid"] = json!("dc536c4a-0300-407f-b89f-50b6da98045d");
        track.provenance["artistCredits"] = json!([
            {"name":"Le Mystère Des Voix Bulgares","artist":{"provider":"musicbrainz","id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea"},"role":"artist credit","creditedAs":"Le Mystère Des Voix Bulgares","joinPhrase":" / ","sourceUrl":"https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1"},
            {"name":"Second Choir","artist":{"provider":"musicbrainz","id":second_id},"role":"artist credit","creditedAs":"Second Choir","joinPhrase":"","sourceUrl":"https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1"}
        ]);
        let variants = cached_verified_artist_alias_tracks(&store, &track);
        assert!(variants.iter().any(|variant| variant.artist
            == "Bulgarian State Radio & Television Female Vocal Choir / Second Choir"));
        assert!(variants.iter().any(
            |variant| variant.artist == "Le Mystère Des Voix Bulgares / Canonical Second Choir"
        ));
        assert!(variants
            .iter()
            .all(|variant| !variant.artist.starts_with("Second Choir /")));
        assert!(variants
            .iter()
            .all(|variant| !variant.artist.ends_with(" /")));
        assert!(variants
            .iter()
            .all(|variant| variant.artist.split(" / ").count() == 2));
    }

    #[test]
    fn missing_profile_or_release_cache_fails_closed() {
        let release = release_fixture();
        let (_directory, store) = cached_store(&release, None);
        assert!(cached_verified_artist_alias_tracks(&store, &fixture_track()).is_empty());
        let dir = tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("empty.sqlite")).unwrap();
        assert!(cached_verified_artist_alias_tracks(&store, &fixture_track()).is_empty());
    }
    fn spotify_context_fixture_track() -> Track {
        Track {
            id: "spotify:bbbbbbbbbbbbbbbbbbbbbb".into(),
            provider: "spotify".into(),
            provider_id: "bbbbbbbbbbbbbbbbbbbbbb".into(),
            source_url: "https://open.spotify.com/track/bbbbbbbbbbbbbbbbbbbbbb".into(),
            title: "Duda E Bolna Legnada (Duda Lays Sick)".into(),
            artist: "Ensemble Trakia Choir".into(),
            album: Some("Exact Spotify album".into()),
            duration_seconds: Some(162.32),
            provenance: json!({"recordingContext":{"albumId":"aaaaaaaaaaaaaaaaaaaaaa","albumUri":"spotify:album:aaaaaaaaaaaaaaaaaaaaaa"}}),
            ..Track::default()
        }
    }

    fn spotify_artist_credit_track() -> Track {
        let track_id = "bbbbbbbbbbbbbbbbbbbbbb";
        let artist_a = "aaaaaaaaaaaaaaaaaaaaaa";
        let artist_b = "cccccccccccccccccccccc";
        let artists = json!([
            {"provider":"spotify","id":artist_a,"name":"Spotify Act"},
            {"provider":"spotify","id":artist_b,"name":"Guest"}
        ]);
        Track {
            id: format!("spotify:{track_id}"),
            provider: "spotify".into(),
            provider_id: track_id.into(),
            source_url: format!("https://open.spotify.com/track/{track_id}"),
            title: "Song".into(),
            artist: "Spotify Act, Guest".into(),
            duration_seconds: Some(180.0),
            isrc: Some("USABC2600001".into()),
            provenance: json!({
                "catalog":{"verified":true,"provider":"spotify","providerId":track_id,"artistCount":2,"artists":artists},
                "remoteCatalog":{"trackId":track_id,"title":"Song","artist":"Spotify Act, Guest","durationSeconds":180.0,"isrc":"USABC2600001","artistCount":2,"artistRefs":artists}
            }),
            ..Track::default()
        }
    }

    fn recording_credit_fixture() -> (Value, Value, Value) {
        let recording_id = "00000000-0000-4000-8000-000000000001";
        let mb_a = "00000000-0000-4000-8000-000000000002";
        let mb_b = "00000000-0000-4000-8000-000000000003";
        let spotify_a = "aaaaaaaaaaaaaaaaaaaaaa";
        let spotify_b = "cccccccccccccccccccccc";
        let recording = json!({
            "id":recording_id,"title":"Song","length":180000,"isrcs":["USABC2600001"],"artist-credit":[
                {"name":"Provider Act","joinphrase":" feat. ","artist":{"id":mb_a,"name":"Canonical Act"}},
                {"name":"Guest","artist":{"id":mb_b,"name":"Guest"}}
            ]
        });
        let profile_a = json!({"id":mb_a,"name":"Canonical Act","aliases":[{"name":"Provider Act"}],"relations":[{"url":{"resource":format!("https://open.spotify.com/artist/{spotify_a}")}}]});
        let profile_b = json!({"id":mb_b,"name":"Guest","aliases":[],"relations":[{"url":{"resource":format!("https://open.spotify.com/artist/{spotify_b}")}}]});
        (recording, profile_a, profile_b)
    }

    #[test]
    fn exact_recording_and_ordered_artist_url_relations_enable_scoped_alias() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("cache.sqlite")).unwrap();
        let mut track = spotify_artist_credit_track();
        // The recording's trusted ISRC may enrich a row that did not contain
        // one, without mutating the saved row itself.
        track.isrc = None;
        store.save_track(&track).unwrap();
        let saved_before = store.get_library_track(&track.id).unwrap().unwrap();
        let (recording, profile_a, mut profile_b) = recording_credit_fixture();
        profile_b["aliases"] = Value::Array(
            (0..40)
                .map(|index| json!({"name":format!("Guest alternate {index}")}))
                .collect(),
        );
        let recording_id = recording["id"].as_str().unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording_id,
                &recording,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_a["id"].as_str().unwrap(),
                &profile_a,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_b["id"].as_str().unwrap(),
                &profile_b,
                3600,
            )
            .unwrap();

        let status =
            write_verified_spotify_artist_credit_recording(&store, &track, recording_id).unwrap();
        assert_eq!(status.status, "recording_credits_verified");
        assert!(!status.album_link_verified);
        let context = cached_verified_playback_artist_aliases(&store, &track);
        let late = context
            .matching_track(&track, "Canonical Act feat. Guest alternate 39")
            .unwrap();
        assert_eq!(late.isrc.as_deref(), Some("USABC2600001"));
        assert!(context.matching_track(&track, "Canonical Act").is_none());
        let aliases = cached_verified_spotify_recording_artist_id_alias_tracks(&store, &track);
        assert!(aliases
            .iter()
            .any(|alias| alias.artist == "Provider Act feat. Guest"));
        assert!(aliases
            .iter()
            .any(|alias| alias.artist == "Canonical Act feat. Guest"));
        assert!(aliases
            .iter()
            .any(|alias| alias.artist == track.artist
                && alias.isrc.as_deref() == Some("USABC2600001")));
        assert_eq!(
            store.get_library_track(&track.id).unwrap().unwrap(),
            saved_before
        );
        assert!(aliases
            .iter()
            .all(|alias| alias.isrc.as_deref() == Some("USABC2600001")));
    }

    #[test]
    fn provider_artist_mappings_are_reusable_and_require_every_unique_credit() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("artists.sqlite")).unwrap();
        let source = spotify_artist_credit_track();
        store.save_track(&source).unwrap();
        let (_, profile_a, profile_b) = recording_credit_fixture();
        for (provider_id, profile) in [
            ("aaaaaaaaaaaaaaaaaaaaaa", &profile_a),
            ("cccccccccccccccccccccc", &profile_b),
        ] {
            store.set_retained_provider_cache("artists.alias-discovery.provider-artist.v1", &format!("spotify:{provider_id}"), &json!({
                "version":1,"provider":"spotify","providerArtistId":provider_id,"musicbrainzArtistId":profile["id"],"profile":profile,
                "lookup":{"resource":format!("https://open.spotify.com/artist/{provider_id}"),"relations":[{"target-type":"artist","artist":{"id":profile["id"]}}]}
            })).unwrap();
        }
        let context = cached_verified_playback_artist_aliases(&store, &source);
        assert!(context
            .matching_track(&source, "Canonical Act, Guest")
            .is_some());
        assert!(context.matching_track(&source, "Canonical Act").is_none());
        assert!(context.isrc_enriched().is_empty());
        let mut second = source.clone();
        second.title = "Another recording".into();
        second.provenance["remoteCatalog"]["title"] = json!(second.title);
        store.save_track(&second).unwrap();
        assert!(cached_verified_playback_artist_aliases(&store, &second)
            .matching_track(&second, "Canonical Act, Guest")
            .is_some());
        store
            .set_retained_provider_cache(
                "artists.alias-discovery.provider-artist.v1",
                "spotify:cccccccccccccccccccccc",
                &json!({"version":1,"status":"ambiguous"}),
            )
            .unwrap();
        assert!(cached_verified_playback_artist_aliases(&store, &second)
            .matching_track(&second, "Canonical Act, Guest")
            .is_none());
    }

    #[test]
    fn exact_request_scoped_provider_credits_work_without_a_saved_row() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("artists.sqlite")).unwrap();
        let fresh_exact = spotify_artist_credit_track();
        let mut source = fresh_exact.clone();
        source.provenance = json!({"artistCredits":[
            {"name":"Spotify Act","providerId":"aaaaaaaaaaaaaaaaaaaaaa","provenance":"remoteProviderStructuredCredits","role":null,"joinPhrase":null},
            {"name":"Guest","providerId":"cccccccccccccccccccccc","provenance":"remoteProviderStructuredCredits","role":null,"joinPhrase":null}
        ]});
        let (_, profile_a, profile_b) = recording_credit_fixture();
        for (provider_id, profile) in [
            ("aaaaaaaaaaaaaaaaaaaaaa", &profile_a),
            ("cccccccccccccccccccccc", &profile_b),
        ] {
            store.set_retained_provider_cache("artists.alias-discovery.provider-artist.v1", &format!("spotify:{provider_id}"), &json!({
                "version":1,"provider":"spotify","providerArtistId":provider_id,"musicbrainzArtistId":profile["id"],"profile":profile,
                "lookup":{"resource":format!("https://open.spotify.com/artist/{provider_id}"),"relations":[{"target-type":"artist","artist":{"id":profile["id"]}}]}
            })).unwrap();
        }

        assert!(store.get_library_track(&source.id).unwrap().is_none());
        assert!(exact_spotify_request_matches_hydrated_credits(
            &source,
            &fresh_exact
        ));
        assert!(
            !cached_verified_playback_artist_aliases(&store, &source).has_verified_credit_sets()
        );
        let context = cached_verified_playback_artist_aliases_with_fresh_exact_track(
            &store,
            &source,
            Some(&fresh_exact),
        );
        assert!(context.has_verified_credit_sets());
        assert!(context
            .matching_track(&source, "Canonical Act, Guest")
            .is_some());
        assert!(store.get_library_track(&source.id).unwrap().is_none());
        let verified_request_context =
            cached_verified_playback_artist_aliases_with_fresh_exact_track(
                &store,
                &fresh_exact,
                Some(&fresh_exact),
            );
        assert!(verified_request_context.has_verified_credit_sets());
        assert!(
            !cached_verified_playback_artist_aliases(&store, &fresh_exact)
                .has_verified_credit_sets()
        );
        for empty_credits in [json!([]), Value::Null] {
            let mut full_fingerprint = fresh_exact.clone();
            full_fingerprint.provenance["artistCredits"] = empty_credits;
            assert!(has_verified_spotify_request_credits(&full_fingerprint));
            assert!(exact_spotify_request_matches_hydrated_credits(
                &full_fingerprint,
                &fresh_exact,
            ));
        }
        let mut malformed_full = fresh_exact.clone();
        malformed_full.provenance["artistCredits"] = json!({"unexpected":"shape"});
        assert!(!has_verified_spotify_request_credits(&malformed_full));
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &malformed_full,
            &fresh_exact,
        ));

        let mut reordered = source.clone();
        reordered.provenance["artistCredits"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &reordered,
            &fresh_exact,
        ));
        let mut absent = source.clone();
        absent.provenance["artistCredits"] = json!([]);
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &absent,
            &fresh_exact,
        ));
        let mut null_raw_credits = source.clone();
        null_raw_credits.provenance["artistCredits"] = Value::Null;
        assert!(!has_verified_spotify_request_credits(&null_raw_credits));
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &null_raw_credits,
            &fresh_exact,
        ));
        let mut nonperformer_role = source.clone();
        nonperformer_role.provenance["artistCredits"][0]["role"] = json!("Composer");
        assert!(!has_verified_spotify_request_credits(&nonperformer_role));
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &nonperformer_role,
            &fresh_exact,
        ));
        let mut wrong_provider_credit_id = fresh_exact.clone();
        wrong_provider_credit_id.provenance["catalog"]["artists"][1]["id"] =
            json!("dddddddddddddddddddddd");
        wrong_provider_credit_id.provenance["remoteCatalog"]["artistRefs"][1]["id"] =
            json!("dddddddddddddddddddddd");
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &source,
            &wrong_provider_credit_id,
        ));
        let mut contradictory_role = fresh_exact.clone();
        contradictory_role.provenance["artistCredits"] = json!([
            {"name":"Spotify Act","providerId":"aaaaaaaaaaaaaaaaaaaaaa","provenance":"remoteProviderStructuredCredits","role":"Composer"},
            {"name":"Guest","providerId":"cccccccccccccccccccccc","provenance":"remoteProviderStructuredCredits","role":null}
        ]);
        assert!(!has_verified_spotify_request_credits(&contradictory_role));
        assert!(!exact_spotify_request_matches_hydrated_credits(
            &contradictory_role,
            &fresh_exact,
        ));

        let mut wrong_credit = fresh_exact.clone();
        wrong_credit.artist = "Spotify Act, Different Guest".into();
        wrong_credit.provenance["remoteCatalog"]["artist"] = json!(wrong_credit.artist);
        assert!(
            !cached_verified_playback_artist_aliases_with_fresh_exact_track(
                &store,
                &source,
                Some(&wrong_credit),
            )
            .has_verified_credit_sets()
        );

        let mut manual = source.clone();
        manual.provenance["manualFields"]["artistCredits"] = json!(true);
        assert!(
            !cached_verified_playback_artist_aliases_with_fresh_exact_track(
                &store,
                &manual,
                Some(&fresh_exact),
            )
            .has_verified_credit_sets()
        );

        store.set_retained_provider_cache(
            "artists.alias-discovery.provider-artist.v1",
            "spotify:cccccccccccccccccccccc",
            &json!({
                "version":1,"provider":"spotify","providerArtistId":"cccccccccccccccccccccc","musicbrainzArtistId":profile_b["id"],"profile":profile_b,
                "lookup":{"resource":"https://open.spotify.com/artist/cccccccccccccccccccccc","relations":[{"target-type":"artist","artist":{"id":"00000000-0000-4000-8000-000000000099"}}]}
            }),
        ).unwrap();
        assert!(
            !cached_verified_playback_artist_aliases_with_fresh_exact_track(
                &store,
                &source,
                Some(&fresh_exact),
            )
            .has_verified_credit_sets()
        );
    }

    #[test]
    fn url_only_canonical_names_require_complete_ordered_credit_set() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("artists.sqlite")).unwrap();
        let source = spotify_artist_credit_track();
        store.save_track(&source).unwrap();
        let namespace = "artists.alias-discovery.provider-artist.v1";
        let (_, a, b) = recording_credit_fixture();
        let entry = |provider: &str, profile: &Value| {
            json!({
                "version":1,"provider":"spotify","providerArtistId":provider,
                "musicbrainzArtistId":profile["id"],"canonicalLookupOnly":true,
                "lookup":{"resource":format!("https://open.spotify.com/artist/{provider}"),"relations":[
                    {"target-type":"artist","artist":{"id":profile["id"],"name":profile["name"]}}]}
            })
        };
        let first = entry("aaaaaaaaaaaaaaaaaaaaaa", &a);
        let second = entry("cccccccccccccccccccccc", &b);
        store
            .set_retained_provider_cache(namespace, "spotify:aaaaaaaaaaaaaaaaaaaaaa", &first)
            .unwrap();
        assert!(cached_verified_provider_artist_credit_set(&store, &source).is_none());
        store
            .set_retained_provider_cache(namespace, "spotify:cccccccccccccccccccccc", &second)
            .unwrap();
        assert!(cached_verified_playback_artist_aliases(&store, &source)
            .matching_track(&source, "Canonical Act, Guest")
            .is_some());
        let mut bad = second.clone();
        bad["lookup"]["resource"] = json!("https://open.spotify.com/artist/wrong");
        store
            .set_retained_provider_cache(namespace, "spotify:cccccccccccccccccccccc", &bad)
            .unwrap();
        assert!(cached_verified_provider_artist_credit_set(&store, &source).is_none());
    }

    #[test]
    fn verified_spotify_credit_aliases_reach_resolved_recording_assessment() {
        use crate::recording_match::{MatchAction, MatchLevel, MatchStage};
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("aliases.sqlite")).unwrap();
        let mut track = spotify_artist_credit_track();
        track.artist = "Quantic, Nidia Gongora".into();
        track.title = "Amor en Francia".into();
        track.duration_seconds = Some(270.293);
        track.isrc = None;
        let credits = [
            (
                "aaaaaaaaaaaaaaaaaaaaaa",
                "Quantic",
                "00000000-0000-4000-8000-000000000001",
            ),
            (
                "cccccccccccccccccccccc",
                "Nidia Gongora",
                "00000000-0000-4000-8000-000000000002",
            ),
        ];
        let refs = credits
            .iter()
            .map(|(id, name, _)| json!({"provider":"spotify","id":id,"name":name}))
            .collect::<Vec<_>>();
        track.provenance["catalog"]["artists"] = json!(refs);
        track.provenance["remoteCatalog"]["artistRefs"] = json!(refs);
        track.provenance["remoteCatalog"]["artist"] = json!(track.artist);
        track.provenance["remoteCatalog"]["title"] = json!(track.title);
        track.provenance["remoteCatalog"]["durationSeconds"] = json!(270.293);
        store.save_track(&track).unwrap();
        for (id, _, mbid) in credits {
            let name = if id.starts_with('a') {
                "Quantic"
            } else {
                "Nidia Góngora"
            };
            store.set_retained_provider_cache("artists.alias-discovery.provider-artist.v1", &format!("spotify:{id}"), &json!({"version":1,"provider":"spotify","providerArtistId":id,"musicbrainzArtistId":mbid,"canonicalLookupOnly":true,"lookup":{"resource":format!("https://open.spotify.com/artist/{id}"),"relations":[{"target-type":"artist","artist":{"id":mbid,"name":name}}]}})).unwrap();
        }
        let aliases = cached_verified_playback_artist_aliases(&store, &track);
        let candidate = crate::models::Candidate {
            provider: "youtube".into(),
            id: "youtube:x1aO1kcVeu4".into(),
            title: "Quantic, Nidia Góngora - Amor en Francia".into(),
            duration_seconds: Some(270.0),
            ..Default::default()
        };
        let assess = |candidate: &crate::models::Candidate| {
            crate::recording_match_context::assess_with_aliases(
                &store,
                &track,
                candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
                aliases.tracks(),
                aliases.isrc_enriched(),
                aliases.verified_recording_isrc(),
            )
        };
        assert_eq!(assess(&candidate).action, MatchAction::Accept);
        let wrong = crate::models::Candidate {
            title: "Quantic, Different Artist - Amor en Francia".into(),
            ..candidate.clone()
        };
        assert_ne!(assess(&wrong).action, MatchAction::Accept);
        let extra = crate::models::Candidate {
            title: "Quantic, Nidia Góngora, Other - Amor en Francia".into(),
            ..candidate.clone()
        };
        assert_ne!(assess(&extra).action, MatchAction::Accept);
        let different_runtime = crate::models::Candidate {
            duration_seconds: Some(300.0),
            ..candidate.clone()
        };
        assert_ne!(assess(&different_runtime).action, MatchAction::Accept);
        let different_version = crate::models::Candidate {
            title: "Quantic, Nidia Góngora - Amor en Francia (Live 1949)".into(),
            ..candidate.clone()
        };
        assert_ne!(assess(&different_version).action, MatchAction::Accept);
    }

    #[test]
    fn independent_isrc_fallback_retains_conflict_guard_without_enriching_track() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("fallback.sqlite")).unwrap();
        let mut source = spotify_artist_credit_track();
        source.isrc = None;
        store.save_track(&source).unwrap();
        let (recording, mut a, b) = recording_credit_fixture();
        a["relations"] = json!([]);
        a["aliases"] = json!([{"name":"Spotify Act"}]);
        for (namespace, value) in [
            (SPOTIFY_RECORDING_CREDIT_RAW_CACHE, &recording),
            (SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE, &a),
            (SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE, &b),
        ] {
            store
                .set_retained_provider_cache(namespace, value["id"].as_str().unwrap(), value)
                .unwrap();
        }
        store.set_retained_provider_cache("artists.alias-discovery.isrc-authority-binding.v1", &source.provider_id, &json!({"version":1,"fingerprint":spotify_artist_credit_fingerprint(&source),"recordingId":recording["id"],"search":{"count":1,"recordings":[{"id":recording["id"]}]}})).unwrap();
        let context = cached_verified_playback_artist_aliases(&store, &source);
        assert_eq!(context.verified_recording_isrc(), Some("USABC2600001"));
        let variant = context
            .matching_track(&source, "Canonical Act feat. Guest")
            .unwrap();
        let mut restored = variant.clone();
        restored.artist = source.artist.clone();
        assert_eq!(restored, source);
        assert!(context.isrc_enriched().is_empty());
    }

    #[test]
    fn generic_isrc_proof_retains_conflict_guard_and_all_source_fields() {
        let directory = tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("generic-guard.sqlite"))
            .unwrap();
        let source = Track {
            id: "beatport:123".into(),
            provider: "beatport".into(),
            provider_id: "123".into(),
            source_url: "https://example.test/123".into(),
            title: "Song".into(),
            artist: "Source Act".into(),
            duration_seconds: Some(180.0),
            isrc: Some("USABC2600001".into()),
            genre: Some("Saved".into()),
            ..Track::default()
        };
        store.save_track(&source).unwrap();
        let (mut recording, mut profile, _) = recording_credit_fixture();
        recording["artist-credit"] = json!([{"name":"Canonical Act","joinphrase":"","artist":{"id":profile["id"],"name":"Canonical Act"}}]);
        profile["aliases"] = json!([{"name":"Source Act"}]);
        store
            .set_retained_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording["id"].as_str().unwrap(),
                &recording,
            )
            .unwrap();
        store
            .set_retained_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile["id"].as_str().unwrap(),
                &profile,
            )
            .unwrap();
        let fingerprint = json!({"id":source.id,"provider":source.provider,"providerId":source.provider_id,"sourceUrl":source.source_url,"title":source.title,"artist":source.artist,"version":source.version,"album":source.album,"albumArtist":source.album_artist,"duration":source.duration_seconds,"isrc":source.isrc,"playbackRange":source.playback_range,"remixers":source.remixers});
        store.set_retained_provider_cache("artists.alias-discovery.generic-isrc-authority.v1", &source.id, &json!({"version":1,"fingerprint":fingerprint,"recordingId":recording["id"],"search":{"count":1,"recordings":[{"id":recording["id"]}]}})).unwrap();
        let context = cached_verified_playback_artist_aliases(&store, &source);
        assert_eq!(context.verified_recording_isrc(), Some("USABC2600001"));
        let mut variant = context.matching_track(&source, "Canonical Act").unwrap();
        variant.artist = source.artist.clone();
        assert_eq!(variant, source);
        assert!(context.isrc_enriched().is_empty());
    }

    #[test]
    fn retained_hydration_preserves_original_fields_and_enrichment_proof() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("hydration.sqlite")).unwrap();
        let mut hydrated = spotify_artist_credit_track();
        hydrated.isrc = None;
        let mut original = hydrated.clone();
        original.provenance = json!({"remotePlaylist":true});
        original.genre = Some("Saved genre".into());
        hydrated.genre = original.genre.clone();
        store.save_track(&original).unwrap();
        let key = crate::remote_playlists::alias_hydration_key(&original).unwrap();
        store
            .set_retained_provider_cache(
                "artists.spotify-alias-hydration.v1",
                &key,
                &json!({"version":1,"original":original,"hydrated":hydrated,
                    "checkedAt":chrono::Utc::now().timestamp()}),
            )
            .unwrap();
        let (recording, profile_a, profile_b) = recording_credit_fixture();
        for (namespace, value) in [
            (SPOTIFY_RECORDING_CREDIT_RAW_CACHE, &recording),
            (SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE, &profile_a),
            (SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE, &profile_b),
        ] {
            store
                .set_retained_provider_cache(namespace, value["id"].as_str().unwrap(), value)
                .unwrap();
        }
        write_verified_spotify_artist_credit_recording(
            &store,
            &hydrated,
            recording["id"].as_str().unwrap(),
        )
        .unwrap();
        let context = cached_verified_playback_artist_aliases(&store, &original);
        let variant = context
            .matching_track(&original, "Canonical Act feat. Guest")
            .unwrap();
        assert_eq!(variant.provenance, original.provenance);
        assert_eq!(variant.genre, original.genre);
        assert_eq!(variant.isrc.as_deref(), Some("USABC2600001"));
        assert!(context.isrc_enriched().contains(&variant));
        let mut edited = original.clone();
        edited.genre = Some("Edited genre".into());
        assert!(context
            .matching_track(&edited, "Canonical Act feat. Guest")
            .is_none());
        store.save_track(&edited).unwrap();
        let refreshed = cached_verified_playback_artist_aliases(&store, &edited);
        let refreshed_variant = refreshed
            .matching_track(&edited, "Canonical Act feat. Guest")
            .unwrap();
        assert_eq!(refreshed_variant.genre, edited.genre);
        assert_eq!(refreshed_variant.provenance, edited.provenance);
        assert!(refreshed.isrc_enriched().contains(&refreshed_variant));
        let mut identity_edit = edited.clone();
        identity_edit.artist = "Edited artist".into();
        store.save_track(&identity_edit).unwrap();
        assert!(cached_verified_playback_artist_aliases(&store, &edited)
            .tracks()
            .is_empty());
        assert!(
            cached_verified_playback_artist_aliases(&store, &identity_edit)
                .tracks()
                .is_empty()
        );
    }

    #[test]
    fn recording_credit_crosswalk_rejects_incomplete_or_conflicting_source_identity() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("cache.sqlite")).unwrap();
        let track = spotify_artist_credit_track();
        store.save_track(&track).unwrap();
        let (recording, profile_a, profile_b) = recording_credit_fixture();
        let recording_id = recording["id"].as_str().unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording_id,
                &recording,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_a["id"].as_str().unwrap(),
                &profile_a,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_b["id"].as_str().unwrap(),
                &profile_b,
                3600,
            )
            .unwrap();
        assert!(verify_spotify_artist_credit_recording(&store, &track, recording_id).is_some());

        let mut multiple_codes = recording.clone();
        multiple_codes["isrcs"] = json!(["CH1648980010", "USABC2600001"]);
        store
            .set_retained_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording_id,
                &multiple_codes,
            )
            .unwrap();
        assert!(verify_spotify_artist_credit_recording(&store, &track, recording_id).is_some());
        let mut missing_requested = multiple_codes.clone();
        missing_requested["isrcs"] = json!(["CH1648980010"]);
        store
            .set_retained_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording_id,
                &missing_requested,
            )
            .unwrap();
        assert!(verify_spotify_artist_credit_recording(&store, &track, recording_id).is_none());
        store
            .set_retained_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording_id,
                &recording,
            )
            .unwrap();

        let mut wrong_order = track.clone();
        wrong_order.provenance["catalog"]["artists"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        assert!(spotify_artist_credit_fingerprint(&wrong_order).is_none());
        let mut wrong_title = track.clone();
        wrong_title.title = "Different Song".into();
        assert!(spotify_artist_credit_fingerprint(&wrong_title).is_none());
        let mut wrong_duration = track.clone();
        wrong_duration.duration_seconds = Some(190.0);
        wrong_duration.provenance["remoteCatalog"]["durationSeconds"] = json!(190.0);
        assert!(
            verify_spotify_artist_credit_recording(&store, &wrong_duration, recording_id).is_none()
        );
        let mut versioned = track.clone();
        versioned.version = Some("Live".into());
        assert!(spotify_artist_credit_fingerprint(&versioned).is_none());
        let mut wrong_isrc = track.clone();
        wrong_isrc.isrc = Some("USZZZ2600001".into());
        wrong_isrc.provenance["remoteCatalog"]["isrc"] = json!("USZZZ2600001");
        assert!(
            verify_spotify_artist_credit_recording(&store, &wrong_isrc, recording_id).is_none()
        );

        let mut wrong_profile = profile_a.clone();
        wrong_profile["relations"][0]["url"]["resource"] =
            json!("https://open.spotify.com/artist/dddddddddddddddddddddd");
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_a["id"].as_str().unwrap(),
                &wrong_profile,
                3600,
            )
            .unwrap();
        assert!(verify_spotify_artist_credit_recording(&store, &track, recording_id).is_none());
    }

    #[test]
    fn recording_credit_crosswalk_rejects_forged_or_stale_cache_context() {
        let directory = tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("cache.sqlite")).unwrap();
        let track = spotify_artist_credit_track();
        store.save_track(&track).unwrap();
        let (recording, profile_a, profile_b) = recording_credit_fixture();
        let recording_id = recording["id"].as_str().unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_RAW_CACHE,
                recording_id,
                &recording,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_a["id"].as_str().unwrap(),
                &profile_a,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                SPOTIFY_RECORDING_CREDIT_PROFILE_CACHE,
                profile_b["id"].as_str().unwrap(),
                &profile_b,
                3600,
            )
            .unwrap();
        let _ =
            write_verified_spotify_artist_credit_recording(&store, &track, recording_id).unwrap();
        let mut edited_track = track.clone();
        edited_track.artist = "Manually Edited Credit".into();
        assert!(
            cached_verified_spotify_recording_artist_id_alias_tracks(&store, &edited_track)
                .is_empty()
        );
        store.set_provider_cache(SPOTIFY_RECORDING_CREDIT_CACHE, &track.provider_id, &json!({"version":1,"spotifyTrackId":track.provider_id,"musicbrainzRecordingId":recording_id,"fingerprint":{"trackId":track.provider_id,"title":"Wrong","artist":track.artist,"durationMs":180000,"isrc":"USABC2600001","artists":[]}}), 3600).unwrap();
        assert!(
            cached_verified_spotify_recording_artist_id_alias_tracks(&store, &track).is_empty()
        );
    }

    fn spotify_occurrence_fixture() -> crate::artists::ReleaseOccurrence {
        crate::artists::ReleaseOccurrence {
            spotify_album_id: "aaaaaaaaaaaaaaaaaaaaaa".into(),
            spotify_track_id: "bbbbbbbbbbbbbbbbbbbbbb".into(),
            spotify_position: 2,
            spotify_title: "Duda E Bolna Legnada (Duda Lays Sick)".into(),
            spotify_artist: "Ensemble Trakia Choir".into(),
            spotify_duration_ms: Some(162_320),
            musicbrainz_release_id: "4f7f6950-29cc-448d-a25b-445e383612f1".into(),
            musicbrainz_recording_id: "d0b8d1b1-05c3-4422-ae75-a5aae859d8dd".into(),
            musicbrainz_track_id: "dc536c4a-0300-407f-b89f-50b6da98045d".into(),
            medium_position: 1,
            medium_track_position: 2,
            flattened_release_position: 2,
            provider_artist_credit_matches: false,
            musicbrainz_title: "Duda E Bolna Legnada (Duda Lays Sick)".into(),
            musicbrainz_artist: "Le Mystère Des Voix Bulgares".into(),
            musicbrainz_artist_credits: vec![crate::spotify_mb_crosswalk::VerifiedArtistCredit {
                artist_id: "80fb9c75-af15-4a6b-9528-715f9ef4ebea".into(),
                name: "Le Mystère Des Voix Bulgares".into(),
                joinphrase: String::new(),
            }],
            musicbrainz_duration_ms: Some(162_320),
        }
    }

    fn cache_verified_spotify_track_context(store: &Store, track: &Track, album_id: &str) {
        store
            .set_provider_cache(
                "artists.spotify-track-context.verified-v1",
                &track.provider_id,
                &json!({
                    "version": 1,
                    "status": "verified",
                    "trackId": track.provider_id,
                    "albumId": album_id,
                    "title": track.title,
                    "artist": track.artist,
                    "durationMs": 162320,
                    "accountIdHash": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                }),
                3600,
            )
            .unwrap();
    }

    #[test]
    fn spotify_recording_occurrence_reports_missing_context_separately_from_sidecar() {
        let (_directory, store) = cached_store(&release_fixture(), Some(&profile()));
        let source = spotify_context_fixture_track();
        assert_eq!(
            check_cached_spotify_recording_occurrence(&store, &source).err(),
            Some("spotify_context_missing"),
        );
        cache_verified_spotify_track_context(&store, &source, "aaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(
            check_cached_spotify_recording_occurrence(&store, &source).err(),
            Some("spotify_occurrence_missing"),
        );

        let mut conflicting = source.clone();
        conflicting.title.push_str(" (alternate)");
        assert_eq!(
            check_cached_spotify_recording_occurrence(&store, &conflicting).err(),
            Some("spotify_metadata_conflict"),
        );
        conflicting = source.clone();
        conflicting.duration_seconds = source.duration_seconds.map(|duration| duration + 6.0);
        assert_eq!(
            check_cached_spotify_recording_occurrence(&store, &conflicting).err(),
            Some("spotify_runtime_conflict"),
        );
        conflicting = source.clone();
        conflicting.provenance["recordingContext"] = json!({"albumId": "cccccccccccccccccccccc", "albumUri": "spotify:album:cccccccccccccccccccccc"});
        assert_eq!(
            check_cached_spotify_recording_occurrence(&store, &conflicting).err(),
            Some("spotify_album_binding_conflict"),
        );

        crate::artists::write_verified_spotify_recording_sidecar(
            &store,
            &spotify_occurrence_fixture(),
            1,
        )
        .unwrap();
        assert!(check_cached_spotify_recording_occurrence(&store, &source).is_ok());
    }

    #[test]
    fn spotify_crosswalk_alias_requires_exact_cache_mapping_and_preserves_source_track() {
        let release = release_fixture();
        let (_directory, store) = cached_store(&release, Some(&profile()));
        crate::artists::write_verified_spotify_recording_sidecar(
            &store,
            &spotify_occurrence_fixture(),
            1,
        )
        .unwrap();
        let source = spotify_context_fixture_track();
        cache_verified_spotify_track_context(&store, &source, "aaaaaaaaaaaaaaaaaaaaaa");
        let aliases = cached_verified_spotify_recording_alias_tracks(&store, &source);
        assert!(!aliases.is_empty());
        assert!(aliases.iter().any(|alias| {
            alias.artist == "Bulgarian State Radio & Television Female Vocal Choir"
                && alias.id == source.id
                && alias.provider_id == source.provider_id
                && alias.source_url == source.source_url
                && alias.title == source.title
                && alias.version == source.version
                && alias.album == source.album
                && alias.duration_seconds == source.duration_seconds
                && alias.provenance == source.provenance
        }));

        let mut manual_edit = source.clone();
        manual_edit.title.push_str(" (manual edit)");
        assert!(cached_verified_spotify_recording_alias_tracks(&store, &manual_edit).is_empty());
        let mut wrong_album = source.clone();
        wrong_album.provenance["recordingContext"]["albumId"] = json!("cccccccccccccccccccccc");
        wrong_album.provenance["recordingContext"]["albumUri"] =
            json!("spotify:album:cccccccccccccccccccccc");
        assert!(cached_verified_spotify_recording_alias_tracks(&store, &wrong_album).is_empty());
        let mut versioned = source;
        versioned.version = Some("Live version".into());
        assert!(cached_verified_spotify_recording_alias_tracks(&store, &versioned).is_empty());
    }

    #[test]
    fn spotify_crosswalk_alias_can_use_only_recent_verified_track_context_cache() {
        let release = release_fixture();
        let (_directory, store) = cached_store(&release, Some(&profile()));
        crate::artists::write_verified_spotify_recording_sidecar(
            &store,
            &spotify_occurrence_fixture(),
            1,
        )
        .unwrap();
        let track = spotify_context_fixture_track();
        cache_verified_spotify_track_context(&store, &track, "aaaaaaaaaaaaaaaaaaaaaa");
        let mut legacy = track.clone();
        legacy.provenance = json!({"remotePlaylist":true});
        assert!(!cached_verified_spotify_recording_alias_tracks(&store, &legacy).is_empty());
        legacy.artist = "User edited artist".into();
        assert!(cached_verified_spotify_recording_alias_tracks(&store, &legacy).is_empty());
    }

    #[test]
    fn spotify_embedded_album_context_cannot_bypass_missing_ambiguous_or_conflicting_cache() {
        let release = release_fixture();
        let (_directory, store) = cached_store(&release, Some(&profile()));
        crate::artists::write_verified_spotify_recording_sidecar(
            &store,
            &spotify_occurrence_fixture(),
            1,
        )
        .unwrap();
        let track = spotify_context_fixture_track();

        assert!(cached_verified_spotify_recording_alias_tracks(&store, &track).is_empty());

        store
            .set_provider_cache(
                "artists.spotify-track-context.verified-v1",
                &track.provider_id,
                &json!({"version":1,"status":"ambiguous"}),
                3600,
            )
            .unwrap();
        assert!(cached_verified_spotify_recording_alias_tracks(&store, &track).is_empty());

        cache_verified_spotify_track_context(&store, &track, "cccccccccccccccccccccc");
        assert!(cached_verified_spotify_recording_alias_tracks(&store, &track).is_empty());
    }
}
