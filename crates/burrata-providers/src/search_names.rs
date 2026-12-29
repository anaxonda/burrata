//! One shared list of every verified name an artist is known by, for search and matching.
//!
//! Sources are only cached or recorded evidence: the credited name, MusicBrainz artist names and
//! aliases (with locales), and verified playback credit aliases. Names are never transliterated or
//! guessed. A name-only match must equal the profile name or an alias exactly, so a different
//! artist with a similar name cannot contribute names.
use crate::{artist_credit_aliases, models::Track, Store};
use serde_json::Value;

pub const MAX_ARTIST_NAMES: usize = 8;
const MB_PROFILE_CACHE: &str = "artists.profile.musicbrainz";
const LYRICS_PROFILE_CACHE: &str = "lyrics.alias-artist.musicbrainz.v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameSource {
    Credited,
    MusicBrainzName,
    MusicBrainzAlias { locale: Option<String> },
    VerifiedPlayback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchName {
    pub name: String,
    pub source: NameSource,
}

/// How the profile was tied to the artist being searched.
#[derive(Clone, Copy, Debug)]
pub enum Identity<'a> {
    /// The artist ID was verified elsewhere (a verified recording occurrence or a verified
    /// provider-to-MusicBrainz binding).
    Verified,
    /// Only the credited name ties them: it must equal the profile name or an alias exactly.
    ByName(&'a str),
}

fn push(names: &mut Vec<SearchName>, name: &str, source: NameSource) {
    let name = name.trim();
    if names.len() >= MAX_ARTIST_NAMES
        || name.is_empty()
        || name.chars().count() > 120
        || name.chars().any(char::is_control)
    {
        return;
    }
    let key = crate::matching::normalize(name);
    if names
        .iter()
        .all(|old| crate::matching::normalize(&old.name) != key && old.name != name)
    {
        names.push(SearchName {
            name: name.to_owned(),
            source,
        });
    }
}

/// Names from one MusicBrainz artist profile (`artist/{id}?inc=aliases`), credited name first.
/// Returns only the credited name when the profile does not belong to that artist.
pub fn musicbrainz_artist_names(
    credited: &str,
    profile: &Value,
    identity: Identity<'_>,
) -> Vec<SearchName> {
    let mut names = Vec::new();
    push(&mut names, credited, NameSource::Credited);
    let Some(primary) = profile["name"].as_str() else {
        return names;
    };
    let aliases: Vec<(&str, Option<&str>, bool)> = profile["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(|alias| {
            Some((
                crate::artists::vetted_musicbrainz_alias(alias)?,
                alias["locale"].as_str(),
                alias["primary"].as_bool().unwrap_or(false),
            ))
        })
        .collect();
    if let Identity::ByName(name) = identity {
        let same = |candidate: &str| crate::artists::exact_musicbrainz_alias(name, candidate);
        if !same(primary) && !aliases.iter().any(|(alias, _, _)| same(alias)) {
            return names;
        }
    }
    push(&mut names, primary, NameSource::MusicBrainzName);
    // Primary aliases for a locale are the names that locale's catalogs use.
    for want_primary in [true, false] {
        for (alias, locale, primary_alias) in &aliases {
            if *primary_alias == want_primary {
                push(
                    &mut names,
                    alias,
                    NameSource::MusicBrainzAlias {
                        locale: locale.map(str::to_owned),
                    },
                );
            }
        }
    }
    names
}

pub(crate) fn cached_profile(store: &Store, id: &str) -> Option<Value> {
    if !artist_credit_aliases::valid_musicbrainz_recording_id(id) {
        return None;
    }
    [MB_PROFILE_CACHE, LYRICS_PROFILE_CACHE]
        .into_iter()
        .filter_map(|namespace| store.get_provider_cache(namespace, id).ok().flatten())
        .find(|profile| profile["id"].as_str() == Some(id))
}

/// Verified MusicBrainz artist IDs for a track with a single credited artist.
pub(crate) fn verified_artist_ids(store: &Store, track: &Track) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track) {
        if occurrence.artist_ids.len() == 1 {
            ids.extend(occurrence.artist_ids);
        }
    }
    if let Some(credits) = artist_credit_aliases::verified_spotify_request_credit_refs(track) {
        if let [credit] = credits.as_slice() {
            if let Some(id) =
                crate::artist_alias_discovery::cached_spotify_musicbrainz_artist(store, &credit.id)
            {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

/// The MusicBrainz artist named by the track's own single artist credit (a catalog track or an
/// album the track came from). The ID is a locator: it is `Verified` only when the track itself
/// is a MusicBrainz catalog row; otherwise the credited name must equal the profile name or an
/// alias (`ByName`), so a wrong ID contributes nothing.
pub(crate) fn requested_artist(track: &Track) -> Option<(String, bool)> {
    let ids = crate::artist_alias_discovery::requested_musicbrainz_artist_ids(track);
    let [id] = ids.as_slice() else {
        return None;
    };
    let verified = track.provider == "catalog"
        && track.provenance["catalogProvider"].as_str() == Some("musicbrainz");
    Some((id.clone(), verified))
}

/// Names from a requested-artist profile under the identity rule above.
pub(crate) fn requested_artist_names(
    track: &Track,
    credited: &str,
    profile: &Value,
) -> Vec<SearchName> {
    match requested_artist(track) {
        Some((id, verified)) if profile["id"].as_str() == Some(id.as_str()) => {
            let identity = if verified {
                Identity::Verified
            } else {
                Identity::ByName(credited)
            };
            musicbrainz_artist_names(credited, profile, identity)
        }
        _ => Vec::new(),
    }
}

/// Every known name for the track's artist, from cache only (no network). The credited name is
/// first. Multi-artist credits only gain names through verified playback credit renderings.
pub fn cached_track_artist_names(store: &Store, track: &Track, credited: &str) -> Vec<SearchName> {
    let mut names = Vec::new();
    push(&mut names, credited, NameSource::Credited);
    for id in verified_artist_ids(store, track) {
        if let Some(profile) = cached_profile(store, &id) {
            for name in musicbrainz_artist_names(credited, &profile, Identity::Verified) {
                push(&mut names, &name.name, name.source);
            }
        }
    }
    if let Some((id, _)) = requested_artist(track) {
        if let Some(profile) = cached_profile(store, &id) {
            for name in requested_artist_names(track, credited, &profile) {
                push(&mut names, &name.name, name.source);
            }
        }
    }
    for name in artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
        .search_artist_candidates()
    {
        push(&mut names, &name, NameSource::VerifiedPlayback);
    }
    for name in crate::artist_alias_discovery::cached_scoped_name_aliases(store, track) {
        push(
            &mut names,
            &name,
            NameSource::MusicBrainzAlias { locale: None },
        );
    }
    names
}

/// Profile name plus every alias except MusicBrainz "Search hint" entries, unfiltered by locale
/// or type. Callers that already proved ownership of the profile use this for lexical matching.
pub fn musicbrainz_profile_names(profile: &Value) -> Vec<String> {
    let mut names: Vec<String> = profile["name"]
        .as_str()
        .map(str::to_owned)
        .into_iter()
        .collect();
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
    names
}

/// Plain strings, credited first, for callers that only search by text.
pub fn name_strings(names: &[SearchName]) -> Vec<String> {
    names.iter().map(|name| name.name.clone()).collect()
}

/// Does a source's (artist, title) pair name the same recording as a known identity? One shared
/// check for lyric, catalog and playback/download candidates. Artist must equal one of the
/// verified `artists` exactly (after normalisation, never fuzzy); the title must equal one of the
/// known `titles`. Neither side is transliterated.
pub fn pair_matches(
    artists: &[String],
    titles: &[String],
    candidate_artist: &str,
    candidate_title: &str,
) -> bool {
    let artist = crate::matching::normalize_single_artist_name(candidate_artist);
    let title = crate::matching::normalize_title_ignoring_intraword_apostrophes(candidate_title);
    !artist.is_empty()
        && !title.is_empty()
        && artists
            .iter()
            .any(|known| crate::matching::normalize_single_artist_name(known) == artist)
        && titles.iter().any(|known| {
            crate::matching::normalize_title_ignoring_intraword_apostrophes(known) == title
        })
}

/// [`pair_matches`] for a pair that may write its artist or title in two scripts: one spelling
/// of each has to equal a known name and title.
pub fn spelled_pair_matches(
    artists: &[String],
    titles: &[String],
    candidate_artist: &str,
    candidate_title: &str,
) -> bool {
    let title_spellings = spellings(candidate_title);
    // "A / B" and "A - B" may name two performers; only a bracketed name is one in two scripts.
    let artist_spellings = if candidate_artist.trim().ends_with([')', ']']) {
        spellings(candidate_artist)
    } else {
        vec![candidate_artist.to_owned()]
    };
    artist_spellings.iter().any(|artist| {
        title_spellings
            .iter()
            .any(|title| pair_matches(artists, titles, artist, title))
    })
}

/// The (artist, title) halves of a single "Artist - Title" string when they equal a verified
/// artist name and title in either order (YouTube / Soulseek names).
pub fn combined_text_pair(
    artists: &[String],
    titles: &[String],
    text: &str,
) -> Option<(String, String)> {
    for separator in [" - ", " \u{2013} ", " \u{2014} ", " \u{2012} "] {
        for (at, _) in text.match_indices(separator) {
            let (left, right) = (text[..at].trim(), text[at + separator.len()..].trim());
            if pair_matches(artists, titles, left, right) {
                return Some((left.to_owned(), right.to_owned()));
            }
            if pair_matches(artists, titles, right, left) {
                return Some((right.to_owned(), left.to_owned()));
            }
        }
    }
    None
}

/// Same as [`pair_matches`] for a single "Artist - Title" string.
pub fn combined_text_matches(artists: &[String], titles: &[String], text: &str) -> bool {
    combined_text_pair(artists, titles, text).is_some()
}

/// Verified artist names and title variants for scoring, cache only (no network): the track's
/// own spelling first.
pub fn cached_scoring_identity(store: &Store, track: &Track) -> (Vec<String>, Vec<String>) {
    let artists = name_strings(&cached_track_artist_names(store, track, &track.artist));
    let mut titles = vec![track.title.clone()];
    if track.provenance["manualFields"]["title"] != true {
        for title in crate::lyrics_aliases::cached_playback_titles(store, track).titles() {
            if !titles.contains(title) {
                titles.push(title.clone());
            }
        }
    }
    (artists, titles)
}

/// Whether any letter is outside the Latin script (width and compatibility forms folded).
pub(crate) fn has_native_script(name: &str) -> bool {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfkc()
        .normalize(name)
        .chars()
        .any(|c| {
            c.is_alphabetic() && crate::catalog_artist_corroboration::script_index(c) != Some(0)
        })
}

/// All letters Latin, or all letters non-Latin; `None` for mixed text or text without letters.
pub(crate) fn latin_only(name: &str) -> Option<bool> {
    let mut letters = name.chars().filter(|c| c.is_alphabetic()).peekable();
    letters.peek()?;
    let mut latin = false;
    let mut native = false;
    for c in letters {
        if crate::catalog_artist_corroboration::script_index(c) == Some(0) {
            latin = true;
        } else {
            native = true;
        }
    }
    (latin != native).then_some(latin)
}

/// Words that name a version, performer credit or source rather than a second spelling.
const VERSION_WORDS: &str = "live remix remixed mix acoustic instrumental inst karaoke cover \
    covered remaster remastered remake demo edit edited version ver vers mr unplugged feat ft \
    featuring prod ost soundtrack theme medley reprise intro outro interlude skit part pt vol \
    bonus track single album ep edition anniversary deluxe mono stereo radio extended original \
    concert session sessions studio piano orchestra orchestral duet solo male female arrange \
    arranged rearranged sped slowed reverb nightcore acapella cappella english japanese korean \
    chinese mandarin cantonese greek russian french spanish german italian arabic hebrew hindi \
    thai ukrainian topic official vevo cv dj vivo directo concierto \
    ζωντανά ζωντανα ζωντανή ζωντανό ηχογράφηση διασκευή εκδοχή ρεμίξ ακουστικό ορχηστρικό καραόκε \
    живой живая живое концерт концертная ремикс акустика акустическая караоке кавер ремастер демо \
    версия минус инструментал инструментальная наживо мінус версія \
    كوفر مباشر حفلة لايف ريمكس أكوستيك كاريوكي نسخة موسيقى عزف \
    קאבר לייב הופעה רמיקס גרסה גרסת אקוסטי קריוקי लाइव रीमिक्स कराओके संस्करण";

/// The same for scripts written without spaces between words: matched anywhere in the text.
const VERSION_STEMS: &[&str] = &[
    "라이브",
    "콘서트",
    "실황",
    "리메이크",
    "재녹음",
    "ライヴ",
    "コンサート",
    "オフボーカル",
    "オフヴォーカル",
    "リメイク",
    "再録",
    "演唱会",
    "演唱會",
    "리믹스",
    "어쿠스틱",
    "반주",
    "연주",
    "인스트",
    "노래방",
    "커버",
    "리마스터",
    "데모",
    "버전",
    "편곡",
    "공연",
    "피처링",
    "한국어",
    "일본어",
    "영어",
    "ライブ",
    "リミックス",
    "アコースティック",
    "インスト",
    "カラオケ",
    "カバー",
    "リマスター",
    "デモ",
    "バージョン",
    "ヴァージョン",
    "弾き語り",
    "ピアノ",
    "現場",
    "现场",
    "伴奏",
    "纯音乐",
    "純音樂",
    "翻唱",
    "版",
    "日本語",
    "韓国語",
    "英語",
    "中文",
    "国语",
    "國語",
    "粤语",
    "粵語",
    "โคฟเวอร์",
    "คัฟเวอร์",
    "สด",
    "รีมิกซ์",
    "คาราโอเกะ",
    "อะคูสติก",
];

pub(crate) fn names_a_version(text: &str) -> bool {
    let key = crate::matching::normalize(text);
    VERSION_STEMS.iter().any(|stem| key.contains(stem))
        || key
            .split_whitespace()
            .any(|word| VERSION_WORDS.split_whitespace().any(|known| known == word))
}

/// The two spellings of a name or title written in two scripts: `X (Y)`, `X [Y]`, `X / Y` or
/// `X - Y` with one side Latin and the other not. A bracket in the same script, a version or
/// performer credit, or differing numbers leave the text as one name.
pub fn script_spellings(text: &str) -> Option<[String; 2]> {
    let text = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(text);
    let text = text.trim();
    let bracketed = |open: char, close: char| {
        text.strip_suffix(close)
            .and_then(|body| body.split_once(open))
    };
    let (left, right) = bracketed('(', ')')
        .or_else(|| bracketed('[', ']'))
        .or_else(|| {
            [" / ", " - ", " \u{2013} ", " \u{2014} "]
                .into_iter()
                .find_map(|separator| text.split_once(separator))
        })?;
    let (left, right) = (left.trim(), right.trim());
    let plain = |part: &str| {
        !part.contains(['(', ')', '[', ']', '/'])
            && ![" - ", " \u{2013} ", " \u{2014} "]
                .iter()
                .any(|separator| part.contains(separator))
    };
    let digits = |part: &str| part.chars().filter(|c| c.is_numeric()).collect::<String>();
    let first = |part: &str| {
        crate::matching::normalize(part)
            .split_whitespace()
            .next()
            .is_some_and(|word| matches!(word, "with" | "from"))
    };
    if !plain(left)
        || !plain(right)
        || digits(left) != digits(right)
        || names_a_version(text)
        || burrata_core::recording_identity::parse_recording_text(text)
            .annotations
            .iter()
            .any(|a| a.kind == burrata_core::recording_identity::AnnotationKind::SemanticVersion)
        || first(left)
        || first(right)
        || latin_only(left)? == latin_only(right)?
    {
        return None;
    }
    Some([left.to_owned(), right.to_owned()])
}

/// The whole text first, then its two script spellings when it has them (at most three).
pub fn spellings(text: &str) -> Vec<String> {
    std::iter::once(text.to_owned())
        .chain(script_spellings(text).into_iter().flatten())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }
    fn strings(names: &[SearchName]) -> Vec<&str> {
        names.iter().map(|name| name.name.as_str()).collect()
    }

    #[test]
    fn cho_yong_pil_gains_every_script_from_either_romanisation() {
        let cho = fixture(include_str!(
            "../tests/fixtures/search-names/cho-yong-pil.json"
        ));
        for credited in ["Yong Pil Cho", "Cho Yong Pil", "조용필"] {
            let verified = musicbrainz_artist_names(credited, &cho, Identity::Verified);
            let list = strings(&verified);
            assert_eq!(list[0], credited);
            for expected in ["조용필", "チョー・ヨンピル", "赵容弼", "趙容弼"] {
                assert!(list.contains(&expected), "{credited}: {expected}");
            }
        }
        // "Yong Pil Cho" is not a MusicBrainz name: a name-only match must not borrow aliases.
        let by_name =
            musicbrainz_artist_names("Yong Pil Cho", &cho, Identity::ByName("Yong Pil Cho"));
        assert_eq!(strings(&by_name), vec!["Yong Pil Cho"]);
        let by_alias =
            musicbrainz_artist_names("Cho Yong Pil", &cho, Identity::ByName("Cho Yong Pil"));
        assert!(strings(&by_alias).contains(&"赵容弼"));
        let locales: Vec<_> = by_alias
            .iter()
            .filter_map(|name| match &name.source {
                NameSource::MusicBrainzAlias { locale } => locale.as_deref(),
                _ => None,
            })
            .collect();
        assert!(locales.contains(&"zh_Hans") && locales.contains(&"ja"));
    }

    #[test]
    fn greek_devanagari_and_arabic_native_names_come_from_the_profile_only() {
        let aliki = fixture(include_str!(
            "../tests/fixtures/search-names/aliki-vougiouklaki.json"
        ));
        let list = musicbrainz_artist_names(
            "Aliki Vougiouklaki",
            &aliki,
            Identity::ByName("Aliki Vougiouklaki"),
        );
        assert_eq!(
            strings(&list),
            vec!["Aliki Vougiouklaki", "Αλίκη Βουγιουκλάκη"]
        );
        let lata = fixture(include_str!(
            "../tests/fixtures/search-names/lata-mangeshkar.json"
        ));
        let list = musicbrainz_artist_names(
            "Lata Mangeshkar",
            &lata,
            Identity::ByName("Lata Mangeshkar"),
        );
        assert!(strings(&list).contains(&"लता मंगेशकर"));
        let fairuz = fixture(include_str!("../tests/fixtures/search-names/fairuz.json"));
        let list = musicbrainz_artist_names("Fairuz", &fairuz, Identity::ByName("Fairuz"));
        assert!(strings(&list).contains(&"فيروز"));
        assert!(list.len() <= MAX_ARTIST_NAMES);
    }

    #[test]
    fn two_script_names_split_into_both_spellings() {
        for (text, left, right) in [
            ("고추잠자리 (Red Dragonfly)", "고추잠자리", "Red Dragonfly"),
            ("조용필 (CHO YONG PIL)", "조용필", "CHO YONG PIL"),
            (
                "Ο Χορός Της Αλίκης (O Horos Tis Alikis)",
                "Ο Χορός Της Αλίκης",
                "O Horos Tis Alikis",
            ),
            (
                "宇多田ヒカル [Hikaru Utada]",
                "宇多田ヒカル",
                "Hikaru Utada",
            ),
            (
                "夜に駆ける / Yoru ni Kakeru",
                "夜に駆ける",
                "Yoru ni Kakeru",
            ),
            ("Kino - Кино", "Kino", "Кино"),
            ("فيروز（Fairuz）", "فيروز", "Fairuz"),
        ] {
            assert_eq!(
                script_spellings(text),
                Some([left.to_owned(), right.to_owned()]),
                "{text}"
            );
        }
    }

    #[test]
    fn versions_credits_and_same_script_brackets_are_not_spellings() {
        for text in [
            "Red Dragonfly (Gochu Jamjari)",
            "고추잠자리 (붉은 잠자리)",
            "고추잠자리 (Live)",
            "Red Dragonfly (라이브)",
            "Lemon (ライブ)",
            "Horos (ζωντανά)",
            "Million Roses (живой)",
            "고추잠자리 (Remastered 2011)",
            "고추잠자리 (Instrumental)",
            "고추잠자리 - Acoustic Version",
            "고추잠자리 (Japanese Ver.)",
            "밤편지 (feat. 아이유)",
            "밤편지 (with IU)",
            "아이유 - Topic",
            "고추잠자리 (Red Dragonfly) (Live)",
            "고추잠자리 Red Dragonfly",
            "사랑 2 (Love)",
            "AC/DC",
            "조용필",
        ] {
            assert_eq!(script_spellings(text), None, "{text}");
        }
    }

    #[test]
    fn no_aliases_means_no_invented_names_and_other_artists_contribute_nothing() {
        let vera = fixture(include_str!("../tests/fixtures/search-names/vera-grv.json"));
        let list = musicbrainz_artist_names("Vera GRV", &vera, Identity::ByName("Vera GRV"));
        assert_eq!(strings(&list), vec!["Vera GRV"]);
        let cho = fixture(include_str!(
            "../tests/fixtures/search-names/cho-yong-pil.json"
        ));
        let list = musicbrainz_artist_names("Vera GRV", &cho, Identity::ByName("Vera GRV"));
        assert_eq!(strings(&list), vec!["Vera GRV"]);
    }

    fn owned(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pair_matching_accepts_verified_scripts_and_refuses_lookalikes() {
        // (verified artist names, known titles, candidate artist, candidate title, expected)
        let cases: &[(&[&str], &[&str], &str, &str, bool)] = &[
            (
                &["Cho Yong Pil", "조용필", "赵容弼"],
                &["Red Dragonfly", "고추잠자리"],
                "조용필",
                "고추잠자리",
                true,
            ),
            (
                &["Cho Yong Pil", "조용필"],
                &["Red Dragonfly", "고추잠자리"],
                "Cho Yong Pil",
                "Red Dragonfly",
                true,
            ),
            (
                &["Hikaru Utada", "宇多田ヒカル"],
                &["First Love", "ファースト・ラヴ"],
                "宇多田ヒカル",
                "ファースト・ラヴ",
                true,
            ),
            (
                &["Faye Wong", "王菲", "王靖雯"],
                &["Eyes on Me", "容易受傷的女人"],
                "王菲",
                "容易受傷的女人",
                true,
            ),
            (
                &["Alla Pugacheva", "Алла Пугачёва"],
                &["Million Scarlet Roses", "Миллион алых роз"],
                "Алла Пугачёва",
                "Миллион алых роз",
                true,
            ),
            (
                &["Aliki Vougiouklaki", "Αλίκη Βουγιουκλάκη"],
                &["Athina", "Αθήνα"],
                "Αλίκη Βουγιουκλάκη",
                "Αθήνα",
                true,
            ),
            // Negative controls: similar-looking but different artist, or right artist wrong song.
            (
                &["Cho Yong Pil", "조용필"],
                &["Red Dragonfly", "고추잠자리"],
                "조용필 밴드",
                "고추잠자리",
                false,
            ),
            (
                &["Cho Yong Pil", "조용필"],
                &["Red Dragonfly", "고추잠자리"],
                "조용팔",
                "고추잠자리",
                false,
            ),
            (
                &["Faye Wong", "王菲"],
                &["容易受傷的女人"],
                "王非",
                "容易受傷的女人",
                false,
            ),
            (
                &["Alla Pugacheva", "Алла Пугачёва"],
                &["Миллион алых роз"],
                "Алла Пугачева-Борисова",
                "Миллион алых роз",
                false,
            ),
            (
                &["Aliki Vougiouklaki", "Αλίκη Βουγιουκλάκη"],
                &["Αθήνα"],
                "Αλίκη Βουγιουκλάκη",
                "Αθήνα (live)",
                false,
            ),
            (
                &["Hikaru Utada", "宇多田ヒカル"],
                &["First Love"],
                "宇多田ヒカル",
                "Automatic",
                false,
            ),
        ];
        for (artists, titles, artist, title, expected) in cases {
            assert_eq!(
                pair_matches(&owned(artists), &owned(titles), artist, title),
                *expected,
                "{artist} - {title}"
            );
        }
        let artists = owned(&["Cho Yong Pil", "조용필"]);
        let titles = owned(&["Red Dragonfly", "고추잠자리"]);
        assert!(combined_text_matches(
            &artists,
            &titles,
            "조용필 - 고추잠자리"
        ));
        assert!(combined_text_matches(
            &artists,
            &titles,
            "Red Dragonfly \u{2013} Cho Yong Pil"
        ));
        assert!(!combined_text_matches(&artists, &titles, "조용필 - 허공"));
        assert!(!combined_text_matches(
            &artists,
            &titles,
            "Various - 고추잠자리"
        ));
    }

    #[test]
    fn requested_artist_credit_gives_aliases_only_under_its_identity_rule() {
        let cho = fixture(include_str!(
            "../tests/fixtures/search-names/cho-yong-pil.json"
        ));
        let id = cho["id"].as_str().unwrap();
        let mut track = Track::default();
        track.artist = "Cho Yong Pil".into();
        track.provenance = serde_json::json!({"artistCredits":[
            {"artist":{"provider":"musicbrainz","id":id}}]});
        // Not an MB catalog row: the credited name must be an exact profile name or alias.
        assert!(strings(&requested_artist_names(&track, "Cho Yong Pil", &cho)).contains(&"赵容弼"));
        assert_eq!(
            strings(&requested_artist_names(&track, "Yong Pil Cho", &cho)),
            vec!["Yong Pil Cho"]
        );
        // A catalog row from MusicBrainz itself is verified by its own credit.
        track.provider = "catalog".into();
        track.provenance["catalogProvider"] = "musicbrainz".into();
        assert!(strings(&requested_artist_names(&track, "Yong Pil Cho", &cho)).contains(&"조용필"));
        // A profile that is not the credited ID contributes nothing; two credits are ignored.
        let other = serde_json::json!({"id":"00000000-0000-4000-8000-000000000001","name":"X"});
        assert!(requested_artist_names(&track, "Cho Yong Pil", &other).is_empty());
        track.provenance["artistCredits"] = serde_json::json!([
            {"artist":{"provider":"musicbrainz","id":id}},
            {"artist":{"provider":"musicbrainz","id":"00000000-0000-4000-8000-000000000001"}}]);
        assert!(requested_artist(&track).is_none());
    }
}
