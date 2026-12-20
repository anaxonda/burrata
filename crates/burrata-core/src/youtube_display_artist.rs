//! Display-only artist and title for YouTube rows that have no artist.
//!
//! Captions such as "Llegaron las Navidades - La Sonora Matancera (Audio) |
//! Discos Fuentes" put the artist on either side of the dash. This module
//! strips presentation noise, builds both readings and decides between them
//! from independent evidence (a catalog lookup done by the caller, then the
//! uploader's channel name). It never guesses: with no evidence the artist
//! stays unknown. Nothing here touches the network or the store.
use crate::recording_identity::parse_title;
use crate::youtube_title_parse::{
    classify_channel, names_match, split_feature, split_first_dash, strip_bracket_noise,
    strip_presentation_noise, ChannelKind,
};

/// Provenance `artistSource` of an artist derived from the caption.
pub const ARTIST_SOURCE: &str = "title";

/// One reading of the caption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayReading {
    pub artist: String,
    /// Song title; a featured credit is kept as "(feat. X)".
    pub title: String,
    pub featured: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayParse {
    /// The caption without noise, label suffix and "- Topic".
    pub clean: String,
    pub channel: ChannelKind,
    /// "As written" (artist left of the dash) first, then the swapped reading.
    /// Empty when the caption has no spaced dash.
    pub readings: Vec<DisplayReading>,
}

/// What decided the artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Exactly one reading matched a catalog recording.
    Catalog,
    /// The uploader's channel names one side (or is the artist's Topic channel).
    Channel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayDecision {
    pub artist: String,
    pub title: String,
    pub basis: Basis,
}

/// Trailing "| Label" / "｜ Label" after a dash-separated caption.
fn strip_pipe_tail(text: &str) -> &str {
    if split_first_dash(text).is_none() {
        return text;
    }
    ["｜", " | "]
        .into_iter()
        .filter_map(|sep| text.find(sep))
        .min()
        .map_or(text, |position| text[..position].trim_end())
}

fn strip_topic_suffix(text: &str) -> &str {
    text.strip_suffix(" - Topic")
        .map(str::trim_end)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(text)
}

/// The caption without "(Audio)", "[HD]", "| Label", "- Topic" noise.
pub fn clean_caption(title: &str) -> String {
    let mut text = title.trim().to_owned();
    for _ in 0..3 {
        let before = text.clone();
        text = strip_bracket_noise(strip_pipe_tail(&text));
        // A dash tail is noise ("- Official Video") only while an artist/title
        // dash remains: "Artist - Song" must not lose "Song".
        let stripped = strip_presentation_noise(&text).0;
        if split_first_dash(&text).is_none() || split_first_dash(&stripped).is_some() {
            text = stripped;
        }
        text = strip_topic_suffix(&text).trim().to_owned();
        if text == before {
            break;
        }
    }
    text
}

fn reading(artist_text: &str, title_text: &str) -> Option<DisplayReading> {
    let (artist, mut featured) = split_feature(artist_text);
    let parsed = parse_title(title_text.trim());
    if let Some(credit) = parsed.featured_credit {
        featured.extend(crate::youtube_title_parse::split_credit_names(&credit));
    }
    featured.dedup_by(|a, b| names_match(a, b));
    let base = if parsed.version.is_some() {
        title_text.trim().to_owned()
    } else {
        parsed.title.trim().to_owned()
    };
    let artist = artist.trim().to_owned();
    if artist.is_empty() || base.is_empty() {
        return None;
    }
    let title = if featured.is_empty() {
        base
    } else {
        format!("{base} (feat. {})", featured.join(", "))
    };
    Some(DisplayReading {
        artist,
        title,
        featured,
    })
}

pub fn parse_display(title: &str, channel: &str) -> DisplayParse {
    let clean = clean_caption(title);
    let mut readings = Vec::new();
    if let Some((left, right)) = split_first_dash(&clean) {
        readings.extend(reading(left, right));
        // A reading is only comparable if both exist.
        if let Some(swapped) = reading(right, left) {
            if readings.len() == 1 {
                readings.push(swapped);
            }
        }
        if readings.len() != 2 {
            readings.clear();
        }
    }
    DisplayParse {
        clean,
        channel: classify_channel(channel),
        readings,
    }
}

fn channel_name(kind: &ChannelKind) -> Option<&str> {
    match kind {
        ChannelKind::Topic(name)
        | ChannelKind::OfficialArtist(name)
        | ChannelKind::Uploader(name) => Some(name),
        ChannelKind::Label(_) => None,
    }
}

/// Choose the artist. `confident[i]` says reading `i` matched a catalog
/// recording (pass an empty slice when no lookup was possible).
pub fn decide(parse: &DisplayParse, confident: &[bool]) -> Option<DisplayDecision> {
    let take = |r: &DisplayReading, basis| DisplayDecision {
        artist: r.artist.clone(),
        title: r.title.clone(),
        basis,
    };
    if parse.readings.is_empty() {
        // No dash: only the artist's own Topic channel names the artist.
        if let ChannelKind::Topic(name) = &parse.channel {
            let title = reading(name, &parse.clean)?.title;
            return Some(DisplayDecision {
                artist: name.clone(),
                title,
                basis: Basis::Channel,
            });
        }
        return None;
    }
    let hits: Vec<usize> = (0..parse.readings.len())
        .filter(|i| confident.get(*i).copied().unwrap_or(false))
        .collect();
    if let [only] = hits.as_slice() {
        return Some(take(&parse.readings[*only], Basis::Catalog));
    }
    let name = channel_name(&parse.channel)?;
    let by_channel: Vec<&DisplayReading> = parse
        .readings
        .iter()
        .enumerate()
        .filter(|(i, r)| (hits.is_empty() || hits.contains(i)) && names_match(name, &r.artist))
        .map(|(_, r)| r)
        .collect();
    match by_channel.as_slice() {
        [one] => Some(take(one, Basis::Channel)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readings(title: &str, channel: &str) -> Vec<(String, String)> {
        parse_display(title, channel)
            .readings
            .into_iter()
            .map(|r| (r.artist, r.title))
            .collect()
    }

    fn pair(a: &str, t: &str) -> (String, String) {
        (a.into(), t.into())
    }

    #[test]
    fn spanish_title_artist_order_with_label_suffix() {
        let p = parse_display(
            "Llegaron las Navidades - La Sonora Matancera (Audio) | Discos Fuentes",
            "Discos Fuentes",
        );
        assert_eq!(p.clean, "Llegaron las Navidades - La Sonora Matancera");
        assert_eq!(
            readings(
                "Llegaron las Navidades - La Sonora Matancera (Audio) | Discos Fuentes",
                "Discos Fuentes"
            ),
            vec![
                pair("Llegaron las Navidades", "La Sonora Matancera"),
                pair("La Sonora Matancera", "Llegaron las Navidades")
            ]
        );
        // Catalog says only the swapped reading is a recording.
        let d = decide(&p, &[false, true]).unwrap();
        assert_eq!(d.artist, "La Sonora Matancera");
        assert_eq!(d.title, "Llegaron las Navidades");
        assert_eq!(d.basis, Basis::Catalog);
        // Label channel and no catalog evidence: stay unknown.
        assert_eq!(decide(&p, &[]), None);
        assert_eq!(decide(&p, &[true, true]), None);
    }

    #[test]
    fn english_official_video_noise() {
        let p = parse_display("Radiohead - Creep (Official Video)", "Radiohead");
        assert_eq!(p.clean, "Radiohead - Creep");
        assert_eq!(
            p.readings[0],
            DisplayReading {
                artist: "Radiohead".into(),
                title: "Creep".into(),
                featured: vec![]
            }
        );
        let d = decide(&p, &[]).unwrap();
        assert_eq!((d.artist.as_str(), d.basis), ("Radiohead", Basis::Channel));
        for noisy in [
            "A - B [HD]",
            "A - B (Official Music Video)",
            "A - B (Lyric Video)",
            "A - B (Visualizer)",
            "A - B | Some Label",
            "A - B (Audio) | Some Label",
        ] {
            assert_eq!(clean_caption(noisy), "A - B", "{noisy}");
        }
    }

    #[test]
    fn title_artist_audio_label() {
        let p = parse_display("Ederlezi - Goran Bregović (Audio) | Mercury", "Mercury");
        assert_eq!(p.clean, "Ederlezi - Goran Bregović");
        assert_eq!(decide(&p, &[false, true]).unwrap().artist, "Goran Bregović");
        // A matching uploader decides when the catalog is silent.
        let p = parse_display("Ederlezi - Goran Bregović", "Goran Bregovic - Topic");
        let d = decide(&p, &[]).unwrap();
        assert_eq!(
            (d.artist.as_str(), d.title.as_str()),
            ("Goran Bregović", "Ederlezi")
        );
        assert_eq!(d.basis, Basis::Channel);
    }

    #[test]
    fn featured_credit_on_either_side() {
        let p = parse_display("Artist A - Song ft. Guest", "x");
        assert_eq!(p.readings[0].artist, "Artist A");
        assert_eq!(p.readings[0].title, "Song (feat. Guest)");
        let p = parse_display("Artist A feat. Guest - Song (Official Video)", "x");
        assert_eq!(p.readings[0].artist, "Artist A");
        assert_eq!(p.readings[0].title, "Song (feat. Guest)");
    }

    #[test]
    fn hyphens_inside_names_do_not_split() {
        let p = parse_display("Jay-Z - Song Cry (Audio)", "Jay-Z");
        assert_eq!(p.readings[0].artist, "Jay-Z");
        assert_eq!(p.readings[0].title, "Song Cry");
        assert_eq!(decide(&p, &[]).unwrap().artist, "Jay-Z");
        let p = parse_display("Song Cry - Jay-Z", "Roc Nation");
        assert_eq!(p.readings.len(), 2);
        assert_eq!(p.readings[1].artist, "Jay-Z");
        assert_eq!(decide(&p, &[]), None);
        assert!(parse_display("Jay-Z", "x").readings.is_empty());
    }

    #[test]
    fn greek_and_japanese_titles() {
        let p = parse_display(
            "Χριστούγεννα - Γιάννης Πάριος (Official Audio)",
            "Minos EMI",
        );
        assert_eq!(p.clean, "Χριστούγεννα - Γιάννης Πάριος");
        assert_eq!(decide(&p, &[false, true]).unwrap().artist, "Γιάννης Πάριος");
        let p = parse_display("宇多田ヒカル - First Love (Official Video)", "宇多田ヒカル");
        assert_eq!(p.readings[0].artist, "宇多田ヒカル");
        assert_eq!(decide(&p, &[]).unwrap().artist, "宇多田ヒカル");
        let p = parse_display("夜に駆ける ｜ YOASOBI", "x");
        assert!(p.readings.is_empty());
    }

    #[test]
    fn no_separator_titles_stay_unknown_unless_topic() {
        let p = parse_display("Bohemian Rhapsody", "Some Uploader");
        assert!(p.readings.is_empty());
        assert_eq!(decide(&p, &[]), None);
        let p = parse_display("Ederlezi (Audio)", "Goran Bregovic - Topic");
        let d = decide(&p, &[]).unwrap();
        assert_eq!(
            (d.artist.as_str(), d.title.as_str()),
            ("Goran Bregovic", "Ederlezi")
        );
    }

    #[test]
    fn ambiguous_catalog_result_defers_to_channel() {
        let p = parse_display("Alpha - Beta", "Beta");
        assert_eq!(decide(&p, &[true, true]).unwrap().artist, "Beta");
        let p = parse_display("Alpha - Beta", "Gamma");
        assert_eq!(decide(&p, &[true, true]), None);
    }
}
