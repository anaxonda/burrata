//! Pure title and uploader parsing for YouTube rows that lack artist/album
//! (item 54). Splits "Artist - Title" and "Composer: Work" captions, strips
//! presentation noise ("(Official Audio)", year suffixes), extracts feat.
//! credits and classifies the channel (Topic, official artist, label, plain
//! uploader). Nothing here touches the network or the store.
use crate::matching::{
    split_balanced_trailing_parenthetical, split_balanced_trailing_square_group,
};
use crate::recording_identity::{parse_title, search_fold};

/// What kind of account uploaded the video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelKind {
    /// YouTube's auto-generated "<Artist> - Topic" channel; the artist is exact.
    Topic(String),
    /// A channel named after the artist ("X Official", "XVEVO", "X - Official").
    OfficialArtist(String),
    /// A record label, distributor or aggregator: says nothing about the artist.
    Label(String),
    /// Any other uploader: a probable performer, but only a hint.
    Uploader(String),
}

impl ChannelKind {
    /// The performer this channel suggests, if any (never for labels).
    pub fn performer_hint(&self) -> Option<&str> {
        match self {
            Self::Topic(name) | Self::OfficialArtist(name) | Self::Uploader(name) => Some(name),
            Self::Label(_) => None,
        }
    }
}

const LABEL_WORDS: &[&str] = &[
    "records",
    "recordings",
    "record",
    "label",
    "entertainment",
    "publishing",
    "productions",
    "network",
    "media",
    "distribution",
    "classics",
];
const LABEL_NAMES: &[&str] = &[
    "deutsche grammophon",
    "decca",
    "sony music",
    "warner music",
    "universal music",
    "naxos",
    "hyperion",
    "ecm",
    "believe",
    "tunecore",
    "distrokid",
    "emi",
    "bmg",
];

/// Classify a channel or uploader name.
pub fn classify_channel(channel: &str) -> ChannelKind {
    let name = channel.trim();
    if let Some(artist) = name.strip_suffix(" - Topic").map(str::trim) {
        if !artist.is_empty() {
            return ChannelKind::Topic(artist.to_owned());
        }
    }
    let folded = search_fold(name);
    let words: Vec<&str> = folded.split_whitespace().collect();
    if words.iter().any(|word| LABEL_WORDS.contains(word))
        || LABEL_NAMES.iter().any(|label| {
            folded == *label
                || folded.starts_with(&format!("{label} "))
                || folded.ends_with(&format!(" {label}"))
        })
        || (words.len() >= 2 && words.last() == Some(&"music"))
    {
        return ChannelKind::Label(name.to_owned());
    }
    for suffix in [
        " - Official",
        " Official",
        " VEVO",
        "VEVO",
        " Official Channel",
        " Official YouTube Channel",
    ] {
        if let Some(artist) = name.strip_suffix(suffix).map(str::trim) {
            if !artist.is_empty() {
                return ChannelKind::OfficialArtist(artist.to_owned());
            }
        }
    }
    if let Some(artist) = name.strip_prefix("Official ").map(str::trim) {
        if !artist.is_empty() {
            return ChannelKind::OfficialArtist(artist.to_owned());
        }
    }
    ChannelKind::Uploader(name.to_owned())
}

/// The shape of the caption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleForm {
    /// "Artist - Title".
    ArtistDashTitle,
    /// "Composer: Work" where the uploader is a different (performing) party.
    ComposerWork,
    /// No recognizable split.
    Plain,
}

/// How far the parsed artist is corroborated by the channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtistBasis {
    /// Topic channel or caption segment equals the channel name.
    Channel,
    /// Only the caption says so.
    Caption,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedYoutubeTitle {
    pub form: TitleForm,
    pub artist: Option<String>,
    pub artist_basis: Option<ArtistBasis>,
    pub composer: Option<String>,
    /// Performer suggested by the channel (composer/work captions, plain titles).
    pub performer_hint: Option<String>,
    /// The track or work title with noise, year and feat. credit removed.
    pub title: String,
    pub featured: Vec<String>,
    pub year: Option<u16>,
    pub channel: ChannelKind,
}

const NOISE_TOKENS: &[&str] = &[
    "official",
    "oficial",
    "audio",
    "video",
    "music",
    "lyric",
    "lyrics",
    "visualizer",
    "visualiser",
    "hd",
    "hq",
    "4k",
    "1080p",
    "clip",
    "videoclip",
    "full",
    "song",
    "with",
    "new",
    "version",
    "only",
    "hd",
    "uhd",
];

fn noise_label(label: &str) -> bool {
    let folded = search_fold(label);
    let mut any = false;
    for token in folded.split_whitespace() {
        if !NOISE_TOKENS.contains(&token) {
            return false;
        }
        any = true;
    }
    any && folded != "version"
}

fn year_label(label: &str) -> Option<u16> {
    let label = label.trim();
    (label.len() == 4 && label.bytes().all(|b| b.is_ascii_digit()))
        .then(|| label.parse::<u16>().ok())
        .flatten()
        .filter(|year| (1900..=2100).contains(year))
}

/// Strip only trailing "(Audio)" / "[HD]" groups (never a dash tail).
pub(crate) fn strip_bracket_noise(title: &str) -> String {
    let mut text = title.trim().to_owned();
    while let Some((base, label)) = split_balanced_trailing_parenthetical(&text)
        .or_else(|| split_balanced_trailing_square_group(&text))
    {
        if !noise_label(label) {
            break;
        }
        text = base.trim_end().to_owned();
    }
    text
}

/// Strip trailing presentation noise and a year; returns (title, year).
pub fn strip_presentation_noise(title: &str) -> (String, Option<u16>) {
    let mut text = title.trim().to_owned();
    let mut year = None;
    for _ in 0..6 {
        let before = text.len();
        if let Some((base, label)) = split_balanced_trailing_parenthetical(&text)
            .or_else(|| split_balanced_trailing_square_group(&text))
        {
            if noise_label(label) {
                text = base.trim_end().to_owned();
                continue;
            }
            if let Some(found) = year_label(label) {
                year.get_or_insert(found);
                text = base.trim_end().to_owned();
                continue;
            }
        }
        for separator in [
            " - ",
            " \u{2013} ",
            " \u{2014} ",
            " | ",
            " \u{2022} ",
            " / ",
        ] {
            if let Some(position) = text.rfind(separator) {
                let tail = &text[position + separator.len()..];
                let stripped = noise_label(tail);
                let tail_year = year_label(tail);
                if (stripped || tail_year.is_some()) && position > 0 {
                    if let Some(found) = tail_year {
                        year.get_or_insert(found);
                    }
                    text = text[..position].trim_end().to_owned();
                    break;
                }
            }
        }
        if text.len() == before {
            break;
        }
    }
    (text, year)
}

pub(crate) fn split_first_dash(text: &str) -> Option<(&str, &str)> {
    [" - ", " \u{2013} ", " \u{2014} "]
        .into_iter()
        .filter_map(|separator| {
            text.find(separator)
                .map(|position| (position, separator.len()))
        })
        .min_by_key(|(position, _)| *position)
        .and_then(|(position, length)| {
            let (left, right) = (text[..position].trim(), text[position + length..].trim());
            (!left.is_empty() && !right.is_empty()).then_some((left, right))
        })
}

/// "Composer: Work": a short, name-like left side and a non-empty work. Left
/// sides that look like movements or catalogue labels ("No. 1", "Op. 10") or
/// that contain digits-only tokens are refused.
fn split_composer_colon(text: &str) -> Option<(&str, &str)> {
    let position = text.find(": ")?;
    let (left, right) = (text[..position].trim(), text[position + 2..].trim());
    if left.is_empty() || right.is_empty() || left.chars().count() > 60 {
        return None;
    }
    let words: Vec<&str> = left.split_whitespace().collect();
    if words.len() > 5
        || words.iter().any(|word| {
            let lower = word.trim_matches('.').to_lowercase();
            word.chars().any(|c| c.is_ascii_digit())
                || matches!(
                    lower.as_str(),
                    "no" | "op" | "bwv" | "kv" | "k" | "rv" | "hob" | "d" | "wwv"
                )
        })
    {
        return None;
    }
    Some((left, right))
}

pub(crate) fn split_feature(artist: &str) -> (String, Vec<String>) {
    let lower = artist.to_lowercase();
    for marker in [
        " feat. ",
        " feat ",
        " ft. ",
        " ft ",
        " featuring ",
        " with ",
    ] {
        if marker == " with " {
            continue;
        }
        if let Some(position) = lower.find(marker) {
            let credit = artist[position + marker.len()..].trim();
            return (
                artist[..position].trim().to_owned(),
                split_credit_names(credit),
            );
        }
    }
    (artist.trim().to_owned(), Vec::new())
}

pub(crate) fn split_credit_names(credit: &str) -> Vec<String> {
    credit
        .replace(" & ", ", ")
        .replace(" and ", ", ")
        .split(',')
        .map(|name| name.trim().trim_matches(['(', ')', '[', ']']).trim())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn names_match(left: &str, right: &str) -> bool {
    let (left, right) = (search_fold(left), search_fold(right));
    !left.is_empty() && left == right
}

/// Parse a YouTube caption with its uploader name.
pub fn parse(title: &str, channel: &str) -> ParsedYoutubeTitle {
    let channel = classify_channel(channel);
    let (clean, year) = strip_presentation_noise(title);
    let mut featured = Vec::new();
    let mut result = ParsedYoutubeTitle {
        form: TitleForm::Plain,
        artist: None,
        artist_basis: None,
        composer: None,
        performer_hint: None,
        title: clean.clone(),
        featured: Vec::new(),
        year,
        channel: channel.clone(),
    };
    let channel_name = match &channel {
        ChannelKind::Topic(name)
        | ChannelKind::OfficialArtist(name)
        | ChannelKind::Uploader(name) => Some(name.as_str()),
        ChannelKind::Label(_) => None,
    };
    let body: String;
    if let Some((left, right)) = split_first_dash(&clean) {
        let (artist, credit) = split_feature(left);
        featured.extend(credit);
        result.form = TitleForm::ArtistDashTitle;
        let confirmed = channel_name.is_some_and(|name| names_match(name, &artist));
        result.artist_basis = Some(if confirmed {
            ArtistBasis::Channel
        } else {
            ArtistBasis::Caption
        });
        result.artist = Some(artist);
        body = right.to_owned();
    } else if let Some((left, right)) = split_composer_colon(&clean) {
        if channel_name.is_some_and(|name| names_match(name, left)) {
            // "Artist: Title" by the artist's own channel.
            result.form = TitleForm::ArtistDashTitle;
            result.artist = Some(left.to_owned());
            result.artist_basis = Some(ArtistBasis::Channel);
        } else {
            result.form = TitleForm::ComposerWork;
            result.composer = Some(left.to_owned());
            result.performer_hint = channel.performer_hint().map(str::to_owned);
        }
        body = right.to_owned();
    } else {
        if let ChannelKind::Topic(name) = &channel {
            result.artist = Some(name.clone());
            result.artist_basis = Some(ArtistBasis::Channel);
        } else {
            result.performer_hint = channel.performer_hint().map(str::to_owned);
        }
        body = clean;
    }
    let parsed = parse_title(&body);
    if let Some(credit) = parsed.featured_credit {
        featured.extend(split_credit_names(&credit));
    }
    result.title = if parsed.version.is_some() {
        body.trim().to_owned()
    } else {
        parsed.title
    };
    featured.dedup_by(|a, b| names_match(a, b));
    result.featured = featured;
    if result.form == TitleForm::ArtistDashTitle && matches!(channel, ChannelKind::Topic(_)) {
        // Topic captions are the exact artist already; keep the caption's split.
        result.artist_basis = Some(ArtistBasis::Channel);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trifonov_composer_work_with_performer_channel() {
        let p = parse(
            "\"Bullumba\" Landestoy: El vals de Santo Domingo",
            "Daniil Trifonov",
        );
        assert_eq!(p.form, TitleForm::ComposerWork);
        assert_eq!(p.composer.as_deref(), Some("\"Bullumba\" Landestoy"));
        assert_eq!(p.title, "El vals de Santo Domingo");
        assert_eq!(p.performer_hint.as_deref(), Some("Daniil Trifonov"));
        assert_eq!(p.artist, None);
    }

    #[test]
    fn bregovic_artist_dash_title_with_noise_and_channel_confirmation() {
        let p = parse(
            "Goran Bregović - Ederlezi (Official Audio) [2019]",
            "Goran Bregovic",
        );
        assert_eq!(p.form, TitleForm::ArtistDashTitle);
        assert_eq!(p.artist.as_deref(), Some("Goran Bregović"));
        assert_eq!(p.artist_basis, Some(ArtistBasis::Channel));
        assert_eq!(p.title, "Ederlezi");
        assert_eq!(p.year, Some(2019));
    }

    #[test]
    fn caption_artist_not_matching_channel_is_only_a_caption_claim() {
        let p = parse(
            "Goran Bregovic - Kalashnikov (Official Video)",
            "Random Uploader",
        );
        assert_eq!(p.artist_basis, Some(ArtistBasis::Caption));
        assert_eq!(p.title, "Kalashnikov");
    }

    #[test]
    fn trailing_noise_forms_and_years() {
        assert_eq!(strip_presentation_noise("Song (Audio)").0, "Song");
        assert_eq!(
            strip_presentation_noise("Song [Official Music Video]").0,
            "Song"
        );
        assert_eq!(strip_presentation_noise("Song | Official Audio").0, "Song");
        assert_eq!(strip_presentation_noise("Song - Official Video").0, "Song");
        assert_eq!(
            strip_presentation_noise("Song (2011)"),
            ("Song".into(), Some(2011))
        );
        assert_eq!(strip_presentation_noise("Song (Live)").0, "Song (Live)");
        assert_eq!(strip_presentation_noise("1999").0, "1999");
    }

    #[test]
    fn feature_credits_from_artist_and_title() {
        let p = parse("Artist A feat. Artist B & Artist C - Tune", "Someone");
        assert_eq!(p.artist.as_deref(), Some("Artist A"));
        assert_eq!(p.featured, vec!["Artist B", "Artist C"]);
        let p = parse("Artist A - Tune (feat. Artist B)", "Someone");
        assert_eq!(p.title, "Tune");
        assert_eq!(p.featured, vec!["Artist B"]);
    }

    #[test]
    fn channel_kinds() {
        assert_eq!(
            classify_channel("Bjork - Topic"),
            ChannelKind::Topic("Bjork".into())
        );
        assert_eq!(
            classify_channel("AdeleVEVO"),
            ChannelKind::OfficialArtist("Adele".into())
        );
        assert_eq!(
            classify_channel("Dua Lipa Official"),
            ChannelKind::OfficialArtist("Dua Lipa".into())
        );
        assert!(matches!(
            classify_channel("Sub Pop Records"),
            ChannelKind::Label(_)
        ));
        assert!(matches!(
            classify_channel("Warner Music Group"),
            ChannelKind::Label(_)
        ));
        assert!(matches!(
            classify_channel("Daniil Trifonov"),
            ChannelKind::Uploader(_)
        ));
        assert_eq!(classify_channel("Sub Pop Records").performer_hint(), None);
    }

    #[test]
    fn topic_channel_names_the_artist_for_plain_titles() {
        let p = parse("Ederlezi", "Goran Bregovic - Topic");
        assert_eq!(p.artist.as_deref(), Some("Goran Bregovic"));
        assert_eq!(p.artist_basis, Some(ArtistBasis::Channel));
    }

    #[test]
    fn colon_left_sides_that_are_not_composers_are_refused() {
        assert_eq!(
            parse("Sonata No. 1: Allegro", "Pianist").form,
            TitleForm::Plain
        );
        assert_eq!(
            parse("Part 2: The Return", "Pianist").form,
            TitleForm::Plain
        );
        let own = parse(
            "Daniil Trifonov: Rachmaninoff Variations",
            "Daniil Trifonov",
        );
        assert_eq!(own.form, TitleForm::ArtistDashTitle);
    }

    #[test]
    fn label_channel_gives_no_performer_hint() {
        let p = parse("Bach: Goldberg Variations, Aria", "Deutsche Grammophon");
        assert_eq!(p.form, TitleForm::ComposerWork);
        assert_eq!(p.composer.as_deref(), Some("Bach"));
        assert_eq!(p.performer_hint, None);
    }
}
