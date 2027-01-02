//! "Form number in key, opus" titles compared part by part across English,
//! French, German, Italian and Spanish: "Ballade n° 3 en la bémol majeur op.
//! 47" is "Chopin: Ballade No. 3 in A-flat major, Op. 47 - Claudio Arrau".
//! This verifies only the title; performers and length are judged elsewhere.

use crate::classical_movement_title::{catalogue_numbers, credit_name_matches, is_known_composer};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// "n°", "Nº", "Nr.", "no.", "n.", "num." directly before a number.
static NUMBER_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:№|\bn\s*[°º]\.?|\b(?:no|nos|nr|num)\b\.?|\bn\.|\b(?:number|numero|número)\b)\s*(?<n>[0-9])",
    )
    .expect("number marker regex")
});

static TRAILING_GROUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s*[(\[](?<label>[^()\[\]]{1,120})[)\]]\s*$").expect("trailing group regex")
});

const NUMBER: &str = "zznumber";
const CATALOGUE: &str = "catalogueslot";

fn form(token: &str) -> Option<(&'static str, Option<&'static str>)> {
    let plain = match token {
        "ballade" | "ballata" | "balada" => "ballade",
        "etude" | "etudes" | "etuden" | "study" | "estudio" | "studio" => "etude",
        "nocturne" | "notturno" | "nocturno" => "nocturne",
        "prelude" | "preludio" | "praludium" | "praeludium" => "prelude",
        "sonata" | "sonate" => "sonata",
        "sonatina" | "sonatine" => "sonatina",
        "symphony" | "symphonie" | "sinfonie" | "sinfonia" => "symphony",
        "concerto" | "konzert" | "concierto" => "concerto",
        "waltz" | "valse" | "walzer" | "valzer" | "vals" => "waltz",
        "mazurka" | "mazurek" => "mazurka",
        "polonaise" | "polonase" | "polacca" | "polonesa" => "polonaise",
        "scherzo" => "scherzo",
        "impromptu" => "impromptu",
        "fantasy" | "fantasia" | "fantaisie" | "fantasie" => "fantasy",
        "rondo" | "rondeau" => "rondo",
        "quartet" | "quatuor" | "quartett" | "quartetto" | "cuarteto" => "quartet",
        "quintet" | "quintette" | "quintett" | "quintetto" | "quinteto" => "quintet",
        "trio" => "trio",
        "suite" => "suite",
        "partita" => "partita",
        "variations" | "variationen" | "variazioni" | "variaciones" => "variations",
        "mass" | "messe" | "messa" | "misa" => "mass",
        "cantata" | "kantate" | "cantate" => "cantata",
        "overture" | "ouverture" | "obertura" => "overture",
        "fugue" | "fuga" | "fuge" => "fugue",
        "toccata" => "toccata",
        "barcarolle" | "barcarola" | "barkarole" => "barcarolle",
        "intermezzo" => "intermezzo",
        "rhapsody" | "rhapsodie" | "rapsodie" | "rapsodia" => "rhapsody",
        "berceuse" => "berceuse",
        "serenade" => "serenade",
        "divertimento" => "divertimento",
        "requiem" => "requiem",
        "klaviersonate" => return Some(("sonata", Some("piano"))),
        "klavierkonzert" => return Some(("concerto", Some("piano"))),
        "violinkonzert" => return Some(("concerto", Some("violin"))),
        "cellokonzert" => return Some(("concerto", Some("cello"))),
        "streichquartett" => return Some(("quartet", Some("string"))),
        "klaviertrio" => return Some(("trio", Some("piano"))),
        _ => return None,
    };
    Some((plain, None))
}

fn instrument(token: &str) -> Option<&'static str> {
    Some(match token {
        "piano" | "klavier" | "pianoforte" => "piano",
        "violin" | "violine" | "violon" | "violino" => "violin",
        "viola" | "alto" | "bratsche" => "viola",
        "cello" | "violoncello" | "violoncelle" | "violonchelo" => "cello",
        "string" | "strings" | "streicher" | "cordes" | "archi" | "cuerdas" => "string",
        "flute" | "flote" | "flauto" | "flauta" => "flute",
        "clarinet" | "klarinette" | "clarinette" | "clarinetto" | "clarinete" => "clarinet",
        "organ" | "orgel" | "orgue" | "organo" => "organ",
        "guitar" | "gitarre" | "guitare" | "chitarra" | "guitarra" => "guitar",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    note: char,
    accidental: i8,
    minor: bool,
}

/// A key at the start of `tokens` ("a flat major", "la bemol majeur",
/// "as dur") and how many words it used. A note without major/minor is not a
/// key.
fn key_at(tokens: &[&str]) -> Option<(Key, usize)> {
    let minor = |mode: &str| match mode {
        "major" | "majeur" | "maggiore" | "mayor" | "dur" => Some(false),
        "minor" | "mineur" | "minore" | "menor" | "moll" => Some(true),
        _ => None,
    };
    let sign = |word: &str| match word {
        "flat" | "bemol" | "bemolle" => Some(-1),
        "sharp" | "diese" | "diesis" | "sostenido" => Some(1),
        _ => None,
    };
    let first = *tokens.first()?;
    let german = tokens
        .get(1)
        .is_some_and(|next| matches!(*next, "dur" | "moll"));
    let named = if german {
        match first {
            "h" => Some(('b', 0)),
            "b" => Some(('b', -1)),
            "es" => Some(('e', -1)),
            "as" => Some(('a', -1)),
            "c" | "d" | "e" | "f" | "g" | "a" => Some((first.chars().next()?, 0)),
            _ if first.len() == 3 && first.ends_with("is") => first
                .chars()
                .next()
                .filter(|c| ('a'..='h').contains(c))
                .map(|c| (if c == 'h' { 'b' } else { c }, 1)),
            _ if first.len() == 3 && first.ends_with("es") => first
                .chars()
                .next()
                .filter(|c| ('c'..='g').contains(c))
                .map(|c| (c, -1)),
            _ => None,
        }
    } else {
        match first {
            "do" | "ut" => Some(('c', 0)),
            "re" => Some(('d', 0)),
            "mi" => Some(('e', 0)),
            "fa" => Some(('f', 0)),
            "sol" => Some(('g', 0)),
            "la" => Some(('a', 0)),
            "si" => Some(('b', 0)),
            "a" | "b" | "c" | "d" | "e" | "f" | "g" => Some((first.chars().next()?, 0)),
            _ => None,
        }
    };
    let (note, mut accidental) = named?;
    let mut used = 1;
    if let Some(value) = tokens.get(used).and_then(|word| sign(word)) {
        accidental = value;
        used += 1;
    }
    let minor = minor(tokens.get(used)?)?;
    Some((
        Key {
            note,
            accidental,
            minor,
        },
        used + 1,
    ))
}

#[derive(Debug)]
struct Work {
    form: &'static str,
    instruments: BTreeSet<&'static str>,
    numbers: Vec<u32>,
    key: Option<Key>,
    catalogues: BTreeSet<(String, Option<String>)>,
    composer: Option<String>,
    /// What follows the work: a movement, or anything else that may make it
    /// a different piece or recording (an arrangement, "live", a stranger).
    rest: Vec<String>,
}

fn is_year(token: &str) -> bool {
    token.len() == 4
        && token
            .parse::<u16>()
            .is_ok_and(|year| (1600..=2099).contains(&year))
}

fn is_tempo_marking(label: &str) -> bool {
    const TEMPO: [&str; 22] = [
        "allegro",
        "allegretto",
        "andante",
        "andantino",
        "adagio",
        "largo",
        "larghetto",
        "lento",
        "presto",
        "vivace",
        "moderato",
        "grave",
        "maestoso",
        "sostenuto",
        "cantabile",
        "agitato",
        "molto",
        "assai",
        "con",
        "brio",
        "moto",
        "non",
    ];
    let folded = crate::recording_identity::title_search_fold(label);
    folded.split_whitespace().next().is_some()
        && folded
            .split_whitespace()
            .all(|word| TEMPO.contains(&word) || matches!(word, "ma" | "troppo" | "poco" | "piu"))
}

fn known_composer_words(words: &[&str], declared: &[String]) -> bool {
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    let text = words.join(" ");
    // A lone initial or first name is not a composer.
    words.iter().any(|word| word.chars().count() > 3)
        && (is_known_composer(&text)
            || declared
                .iter()
                .any(|composer| credit_name_matches(composer, &text)))
}

/// The requested performers' names as word lists: full name and surname.
fn performer_names(credits: &[String]) -> Vec<Vec<String>> {
    let mut names = Vec::new();
    for credit in credits {
        let words = crate::recording_identity::title_search_fold(credit)
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if let Some(surname) = words.last().filter(|word| word.chars().count() >= 4) {
            names.push(vec![surname.clone()]);
        }
        if words.len() > 1 {
            names.push(words);
        }
    }
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names
}

impl Work {
    fn parse(title: &str, credits: &[String], declared: &[String]) -> Option<Self> {
        let mut title = title.trim();
        if title.len() > 512 || title.chars().any(char::is_control) {
            return None;
        }
        while let Some(found) = TRAILING_GROUP.captures(title) {
            // "(Official Audio)" and a tempo marking ("(Allegretto)") say
            // nothing about which piece or recording this is.
            if !crate::recording_identity::is_presentation_label(&found["label"])
                && !is_tempo_marking(&found["label"])
            {
                break;
            }
            title = &title[..found.get(0).expect("whole match").start()];
        }
        let marked = NUMBER_MARKER.replace_all(title, " zznumber ${n}");
        let mut catalogues = BTreeSet::new();
        let mut text = String::new();
        let mut copied = 0;
        for number in catalogue_numbers(&marked) {
            let (start, end) = number.span();
            text.push_str(&marked[copied..start]);
            text.push_str(&format!(" {CATALOGUE} "));
            copied = end;
            catalogues.insert((number.key(), number.sub.clone()));
        }
        text.push_str(&marked[copied..]);
        let text = text.replace('♭', " flat ").replace('♯', " sharp ");
        let folded = crate::recording_identity::title_search_fold(&text);
        let tokens = folded.split_whitespace().collect::<Vec<_>>();
        let start = tokens.iter().position(|token| form(token).is_some())?;
        let (form_name, form_instrument) = form(tokens[start])?;
        let mut instruments = form_instrument.into_iter().collect::<BTreeSet<_>>();
        let performers = performer_names(credits);

        // Before the form: instruments, then only the composer, the requested
        // performer ("Arrau plays Chopin") and life years.
        let mut before = tokens[..start].to_vec();
        while let Some(name) = before.last().and_then(|token| instrument(token)) {
            instruments.insert(name);
            before.pop();
        }
        before.retain(|token| !is_year(token) && !matches!(*token, "plays" | "joue" | "spielt"));
        for name in &performers {
            while let Some(at) = before
                .windows(name.len())
                .position(|window| window.iter().zip(name).all(|(a, b)| a == b))
            {
                before.drain(at..at + name.len());
            }
        }
        let mut composer = None;
        if !before.is_empty() {
            if !known_composer_words(&before, declared) {
                return None;
            }
            composer = before.last().map(|word| (*word).to_owned());
        }

        let mut numbers = Vec::new();
        let mut key = None;
        let mut at = start + 1;
        while at < tokens.len() {
            let token = tokens[at];
            if token == NUMBER {
                numbers.push(tokens.get(at + 1)?.parse().ok()?);
                at += 2;
            } else if token == CATALOGUE {
                at += 1;
            } else if let Some((found, used)) = key_at(&tokens[at..]) {
                key = Some(found);
                at += used;
            } else if matches!(token, "in" | "en") && key_at(&tokens[at + 1..]).is_some() {
                at += 1;
            } else if let Some(name) = instrument(token) {
                instruments.insert(name);
                at += 1;
            } else if matches!(
                token,
                "for" | "pour" | "per" | "para" | "fur" | "and" | "et" | "und"
            ) && tokens
                .get(at + 1)
                .is_some_and(|next| instrument(next).is_some())
            {
                at += 1;
            } else {
                break;
            }
        }

        // After the work: drop what only attributes it (performer, composer,
        // recording year) from the end; whatever is left must match.
        let mut rest = tokens[at..].to_vec();
        loop {
            let length = rest.len();
            if rest.last().is_some_and(|token| is_year(token)) {
                rest.pop();
                if rest.last() == Some(&"p") {
                    rest.pop();
                }
            }
            if let Some(name) = performers.iter().find(|name| {
                rest.len() >= name.len()
                    && rest[rest.len() - name.len()..]
                        .iter()
                        .zip(name.iter())
                        .all(|(a, b)| a == b)
            }) {
                rest.truncate(rest.len() - name.len());
            }
            for size in (1..=3.min(rest.len())).rev() {
                let words = &rest[rest.len() - size..];
                if known_composer_words(words, declared) {
                    composer = words.last().map(|word| (*word).to_owned());
                    rest.truncate(rest.len() - size);
                    break;
                }
            }
            if rest.len() == length {
                break;
            }
        }
        Some(Self {
            form: form_name,
            instruments,
            numbers,
            key,
            catalogues,
            composer,
            rest: rest
                .into_iter()
                .filter(|token| *token != CATALOGUE)
                .map(|token| {
                    roman(token).map_or_else(|| token.to_owned(), |value| value.to_string())
                })
                .collect(),
        })
    }
}

fn roman(token: &str) -> Option<usize> {
    ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x"]
        .iter()
        .position(|value| *value == token)
        .map(|index| index + 1)
}

/// The work words for a search in English ("Ballade No. 3 Op. 47") when the
/// title names one work by number, key or opus.
pub fn work_search_title(title: &str, performers: &[String]) -> Option<String> {
    let work = Work::parse(title, performers, &[])?;
    if work.catalogues.is_empty() && (work.numbers.is_empty() || work.key.is_none()) {
        return None;
    }
    let mut words = work.form.to_owned();
    words[..1].make_ascii_uppercase();
    if let Some(number) = work.numbers.first() {
        words.push_str(&format!(" No. {number}"));
    }
    for (catalogue, _) in &work.catalogues {
        let catalogue = match catalogue.split_once(' ') {
            Some(("op", number)) => format!("Op. {number}"),
            Some((prefix, number)) => format!("{} {number}", prefix.to_uppercase()),
            None => catalogue.clone(),
        };
        words.push(' ');
        words.push_str(&catalogue);
    }
    Some(words)
}

/// Extra searches for a classical recording only its release can pick out:
/// the performer with the release title, then with the work in the words
/// upload titles use. Empty for every other track.
pub fn release_search_queries(track: &crate::models::Track) -> Vec<String> {
    if !crate::recording_match::classical_release_decides(track) {
        return Vec::new();
    }
    let artist = track.artist.trim();
    let performers = [artist.to_owned()];
    [
        track.album.as_deref().map(str::trim).map(str::to_owned),
        work_search_title(&track.title, &performers),
    ]
    .into_iter()
    .flatten()
    .map(|words| crate::search_plan::neutralize_search_operators(&format!("{artist} {words}")))
    .collect()
}

fn release_words(release: &str) -> BTreeSet<String> {
    let marked = NUMBER_MARKER.replace_all(release, " ${n}");
    crate::recording_identity::title_search_fold(&marked)
        .split_whitespace()
        .filter(|word| {
            !matches!(
                *word,
                "and" | "et" | "und" | "y" | "e" | "the" | "les" | "de" | "of" | "no" | "nos"
            ) && !known_composer_words(&[word], &[])
        })
        .map(|word| match word {
            "opus" => "op".to_owned(),
            other => form(other.strip_suffix('s').unwrap_or(other))
                .or_else(|| form(other))
                .map_or_else(|| other.to_owned(), |(plain, _)| plain.to_owned()),
        })
        .collect()
}

/// How many words two release titles share, to order choices.
pub fn shared_release_words(a: &str, b: &str) -> usize {
    release_words(a).intersection(&release_words(b)).count()
}

/// Whether an upload's release title is the requested release: the same words,
/// or (for a title of three words or more) all of them among a longer one, so
/// "Préludes op. 28 / Ballades nos 3 et 4" is "Chopin: 24 Preludes Op. 28,
/// Ballades Nos. 3 & 4 (…)". A release of other works is not.
pub fn release_titles_agree(requested: &str, observed: &str) -> bool {
    let requested = release_words(requested);
    let observed = release_words(observed);
    !requested.is_empty()
        && (requested == observed || requested.len() >= 3 && requested.is_subset(&observed))
}

/// Whether two titles name the same work and movement. The work is identified
/// by the same catalogue/opus numbers, or, when one title omits them, by the
/// same number and full key with the composer named. Form, number, key, mode,
/// catalogue, instrument and movement differences are never equivalent, and
/// neither is a name that is not the composer or a requested performer.
pub fn work_titles_equivalent(
    requested: &str,
    observed: &str,
    requested_credits: &[String],
    declared_composers: &[String],
) -> bool {
    let (Some(wanted), Some(found)) = (
        Work::parse(requested, requested_credits, declared_composers),
        Work::parse(observed, requested_credits, declared_composers),
    ) else {
        return false;
    };
    let keys_match = match (wanted.key, found.key) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    let catalogued = !wanted.catalogues.is_empty() && !found.catalogues.is_empty();
    let identified = if catalogued {
        wanted.catalogues == found.catalogues
    } else {
        !wanted.numbers.is_empty()
            && wanted.key.is_some()
            && found.key.is_some()
            && (wanted.composer.is_some() || found.composer.is_some())
    };
    let composers_match = match (&wanted.composer, &found.composer) {
        (Some(a), Some(b)) => a == b,
        (None, Some(composer)) => {
            let requested_composers = requested_credits
                .iter()
                .filter(|credit| is_known_composer(credit))
                .chain(declared_composers)
                .collect::<Vec<_>>();
            requested_composers.is_empty()
                || requested_composers
                    .iter()
                    .any(|credit| credit_name_matches(credit, composer))
        }
        _ => true,
    };
    identified
        && keys_match
        && composers_match
        && wanted.form == found.form
        && wanted.numbers == found.numbers
        && wanted.instruments == found.instruments
        && wanted.rest == found.rest
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANTED: &str = "Ballade n° 3 en la bémol majeur op. 47";

    fn same(wanted: &str, observed: &str) -> bool {
        work_titles_equivalent(wanted, observed, &["Claudio Arrau".into()], &[])
    }

    #[test]
    fn the_same_work_is_named_in_five_languages() {
        for observed in [
            "Ballade No. 3 in A-flat major, Op. 47",
            "Chopin: Ballade Nr. 3 As-Dur op. 47",
            "Chopin - Ballata n. 3 in la bemolle maggiore, Op. 47",
            "Chopin: Balada Nº 3 en la bemol mayor, opus 47",
            "Frédéric Chopin: Ballade N°3 en La♭ majeur, op.47 (Official Audio)",
            "Ballade No. 3 in A♭ Major, Op. 47 - Chopin",
        ] {
            assert!(same(WANTED, observed), "{observed}");
        }
        assert!(same(
            "Piano Sonata No. 14 in C-sharp minor, Op. 27 No. 2: I. Adagio sostenuto",
            "Beethoven: Klaviersonate Nr. 14 cis-Moll op. 27 Nr. 2 - 1. Adagio sostenuto",
        ));
    }

    #[test]
    fn a_tempo_marking_is_not_a_version_and_releases_compare_across_languages() {
        assert!(same(
            WANTED,
            "Ballade No. 3 in A-Flat Major, Op. 47 (Allegretto)"
        ));
        assert_eq!(
            work_search_title(WANTED, &[]).as_deref(),
            Some("Ballade No. 3 Op. 47")
        );
        let wanted = "Préludes op. 28 / Ballades nos 3 et 4";
        assert!(release_titles_agree(
            wanted,
            "Chopin: 24 Preludes Op. 28, Ballades Nos. 3 & 4 (Les indispensables de Diapason)"
        ));
        for other in [
            "Chopin: 4 Ballades; 4 Scherzi",
            "Piano Recitals 1954, 1960 & 1963",
            "Chopin: Ballades",
        ] {
            assert!(!release_titles_agree(wanted, other), "{other}");
        }
        assert!(!release_titles_agree("4 Ballades", "4 Ballades; 4 Scherzi"));
    }

    #[test]
    fn only_classical_works_on_a_release_get_extra_searches() {
        let mut track = crate::models::Track {
            title: WANTED.into(),
            artist: "Claudio Arrau".into(),
            album: Some("Préludes op. 28 / Ballades nos 3 et 4".into()),
            ..Default::default()
        };
        assert_eq!(
            release_search_queries(&track),
            [
                "Claudio Arrau Préludes op. 28 / Ballades nos 3 et 4",
                "Claudio Arrau Ballade No. 3 Op. 47",
            ]
        );
        track.album = None;
        assert!(release_search_queries(&track).is_empty());
        track.title = "Play Right".into();
        track.album = Some("Play Right".into());
        assert!(release_search_queries(&track).is_empty());
    }

    #[test]
    fn another_work_movement_or_performer_is_not_the_same() {
        for observed in [
            "Chopin: Ballade No. 2 in A-flat major, Op. 47",
            "Chopin: Ballade No. 3 in A major, Op. 47",
            "Chopin: Ballade No. 3 in A-flat minor, Op. 47",
            "Chopin: Ballade No. 3 in A-flat major, Op. 38",
            "Chopin: Nocturne No. 3 in A-flat major, Op. 47",
            "Chopin: Ballade in A-flat major, Op. 47",
            "Chopin: Ballade No. 3 in A-flat major, Op. 47 - Simon Bürki",
            "Chopin: Ballade No. 3 in A-flat major, Op. 47 - Martha Arrau",
            "Krystian Zimerman - Chopin - Ballade No. 3 in A flat major, Op. 47",
            "Chopin: Ballade No. 3 in A-flat major, Op. 47 (Live)",
            "Chopin: Ballade No. 3 in A-flat major, Op. 47 (arr. for violin)",
            "Chopin: Ballade No. 3 for violin in A-flat major, Op. 47",
            "Ballade No. 3",
        ] {
            assert!(!same(WANTED, observed), "{observed}");
        }
        let movement = "Sonata No. 2 in B-flat minor, Op. 35: III. Marche funèbre";
        assert!(same(
            movement,
            "Chopin: Sonate Nr. 2 b-Moll op. 35 - 3. Marche funèbre",
        ));
        for observed in [
            "Chopin: Sonata No. 2 in B-flat minor, Op. 35: IV. Finale",
            "Chopin: Sonata No. 2 in B-flat minor, Op. 35",
            "Chopin: Sonata No. 2 in B major, Op. 35: III. Marche funèbre",
        ] {
            assert!(!same(movement, observed), "{observed}");
        }
        assert!(!same("Etude Op. 10 No. 3", "Chopin: Etude Op. 10 No. 4"));
        assert!(!same("Nocturne Op. 9 No. 2", "Chopin: Nocturne Op. 9"));
    }
}
