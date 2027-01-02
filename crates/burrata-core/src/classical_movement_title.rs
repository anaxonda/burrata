use regex::Regex;
use std::sync::LazyLock;

// ---------------------------------------------------------------------------
// Catalogue numbers and the composers they imply
// ---------------------------------------------------------------------------

/// A composer whose thematic catalogue prefix identifies them unambiguously.
/// Names are compared on accent-folded tokens: a credit matches when it ends
/// (or starts, as in "Bach, J.S.") with a surname and every other token is
/// one of the composer's given names or their initials.
#[derive(Debug, PartialEq, Eq)]
pub struct CatalogueComposer {
    pub id: &'static str,
    pub name: &'static str,
    surnames: &'static [&'static str],
    given: &'static [&'static str],
}

static CATALOGUE_COMPOSERS: &[(&str, CatalogueComposer)] = &[
    (
        "bwv",
        CatalogueComposer {
            id: "bach",
            name: "Johann Sebastian Bach",
            surnames: &["bach"],
            given: &["johann", "sebastian"],
        },
    ),
    (
        "k",
        CatalogueComposer {
            id: "mozart",
            name: "Wolfgang Amadeus Mozart",
            surnames: &["mozart"],
            given: &["wolfgang", "amadeus", "amade"],
        },
    ),
    (
        "rv",
        CatalogueComposer {
            id: "vivaldi",
            name: "Antonio Vivaldi",
            surnames: &["vivaldi"],
            given: &["antonio", "lucio"],
        },
    ),
    (
        "hwv",
        CatalogueComposer {
            id: "handel",
            name: "George Frideric Handel",
            surnames: &["handel", "haendel", "hendel"],
            given: &[
                "george",
                "georg",
                "frideric",
                "friedrich",
                "frederic",
                "frederick",
            ],
        },
    ),
    (
        "d",
        CatalogueComposer {
            id: "schubert",
            name: "Franz Schubert",
            surnames: &["schubert"],
            given: &["franz", "peter"],
        },
    ),
    (
        "hob",
        CatalogueComposer {
            id: "haydn",
            name: "Joseph Haydn",
            surnames: &["haydn"],
            given: &["joseph", "franz"],
        },
    ),
    (
        "buxwv",
        CatalogueComposer {
            id: "buxtehude",
            name: "Dieterich Buxtehude",
            surnames: &["buxtehude"],
            given: &["dieterich", "dietrich"],
        },
    ),
    (
        "mwv",
        CatalogueComposer {
            id: "mendelssohn",
            name: "Felix Mendelssohn",
            surnames: &["mendelssohn bartholdy", "mendelssohn"],
            given: &["felix", "jakob", "ludwig"],
        },
    ),
    (
        "twv",
        CatalogueComposer {
            id: "telemann",
            name: "Georg Philipp Telemann",
            surnames: &["telemann"],
            given: &["georg", "philipp"],
        },
    ),
    (
        "l",
        CatalogueComposer {
            id: "debussy",
            name: "Claude Debussy",
            surnames: &["debussy"],
            given: &["claude", "achille"],
        },
    ),
    (
        "swv",
        CatalogueComposer {
            id: "schutz",
            name: "Heinrich Schütz",
            surnames: &["schutz", "schuetz"],
            given: &["heinrich"],
        },
    ),
];

/// "Op." is deliberately included as a catalogue number for title comparison,
/// but it never implies a composer.
static CATALOGUE_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:",
        r"(?<hob>hob)\.? *(?<hobgroup>[ivxl]+[a-z]?) *[:/.]? *(?<hobnum>[0-9]{1,3}[a-z]?)",
        r"|(?<mwv>mwv) *(?<mwvgroup>[a-z]) *(?<mwvnum>[0-9]{1,3})",
        r"|(?<prefix>buxwv|bwv +anh|bwv|hwv|twv|swv|woo|rv|k\. ?v|kv|k|d|l\.|opus|op)\.? *",
        r"(?<number>[0-9]{1,4}[a-z]?)",
        r"(?: */ *(?<sub>[0-9]{1,3}))?",
        r"(?:[-–](?<range>[0-9]{1,4}))?",
        r")"
    ))
    .expect("catalogue number regex")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueNumber {
    pub prefix: &'static str,
    pub number: String,
    pub sub: Option<String>,
    start: usize,
    end: usize,
}

impl CatalogueNumber {
    /// Byte range of the number in the parsed title.
    pub(crate) fn span(&self) -> (usize, usize) {
        (self.start, self.end)
    }

    pub fn composer(&self) -> Option<&'static CatalogueComposer> {
        composer_for_prefix(self.prefix)
    }

    /// The work key without a sub-number, e.g. "bwv 846" for "BWV 846/1".
    pub fn key(&self) -> String {
        format!("{} {}", self.prefix, self.number)
    }
}

fn composer_for_prefix(prefix: &str) -> Option<&'static CatalogueComposer> {
    CATALOGUE_COMPOSERS
        .iter()
        .find(|(known, _)| *known == prefix)
        .map(|(_, composer)| composer)
}

fn canonical_prefix(raw: &str) -> Option<&'static str> {
    let compact = raw
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    Some(match compact.as_str() {
        "buxwv" => "buxwv",
        "bwv" => "bwv",
        "hwv" => "hwv",
        "twv" => "twv",
        "swv" => "swv",
        "rv" => "rv",
        "k" | "kv" => "k",
        "d" => "d",
        "op" | "opus" => "op",
        "woo" => "woo",
        "l" => "l",
        "bwvanh" => "bwv",
        "hob" => "hob",
        "mwv" => "mwv",
        _ => return None,
    })
}

/// Catalogue numbers in title order. Bounded and conservative: a "D" number
/// directly after "in" is a key ("in D 960" is not parsed as Deutsch).
pub fn catalogue_numbers(title: &str) -> Vec<CatalogueNumber> {
    if title.len() > 1024 || title.chars().any(char::is_control) {
        return Vec::new();
    }
    let mut numbers = Vec::new();
    for captures in CATALOGUE_NUMBER.captures_iter(title) {
        let whole = captures.get(0).expect("whole match");
        if title[whole.end()..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric)
        {
            continue;
        }
        let (prefix, number, sub) = if captures.name("hob").is_some() {
            (
                "hob",
                format!(
                    "{} {}",
                    captures["hobgroup"].to_lowercase(),
                    captures["hobnum"].to_lowercase()
                ),
                None,
            )
        } else if captures.name("mwv").is_some() {
            (
                "mwv",
                format!(
                    "{}{}",
                    captures["mwvgroup"].to_lowercase(),
                    &captures["mwvnum"]
                ),
                None,
            )
        } else {
            let Some(prefix) = captures
                .name("prefix")
                .and_then(|m| canonical_prefix(m.as_str()))
            else {
                continue;
            };
            if prefix == "d" {
                let before = title[..whole.start()].trim_end().to_lowercase();
                if before.ends_with(" in") || before == "in" {
                    continue;
                }
            }
            let mut number = captures["number"].to_lowercase();
            if captures["prefix"].to_lowercase().replace(' ', "") == "bwvanh" {
                number = format!("anh {number}");
            }
            if let Some(range) = captures.name("range") {
                number.push('-');
                number.push_str(range.as_str());
            }
            (
                prefix,
                number,
                captures.name("sub").map(|sub| sub.as_str().to_owned()),
            )
        };
        numbers.push(CatalogueNumber {
            prefix,
            number,
            sub,
            start: whole.start(),
            end: whole.end(),
        });
    }
    numbers
}

/// The single composer implied by every composer-bearing catalogue number in
/// the title (BWV, K./KV, RV, HWV, D., Hob., BuxWV, MWV, TWV, SWV).
pub fn implied_composer(title: &str) -> Option<&'static CatalogueComposer> {
    let mut found: Option<&'static CatalogueComposer> = None;
    for number in catalogue_numbers(title) {
        if let Some(composer) = number.composer() {
            match found {
                Some(existing) if existing.id != composer.id => return None,
                _ => found = Some(composer),
            }
        }
    }
    found
}

pub fn composer_credit_matches(composer: &CatalogueComposer, credit: &str) -> bool {
    if credit.len() > 256 {
        return false;
    }
    let folded = crate::recording_identity::title_search_fold(credit);
    let tokens = folded.split_whitespace().collect::<Vec<_>>();
    if tokens.is_empty() || tokens.len() > 8 {
        return false;
    }
    let given_token = |token: &str| {
        composer.given.contains(&token)
            || token.chars().count() <= composer.given.len()
                && token
                    .chars()
                    .all(|c| composer.given.iter().any(|given| given.starts_with(c)))
    };
    composer.surnames.iter().any(|surname| {
        let surname = surname.split(' ').collect::<Vec<_>>();
        let rest = if tokens.ends_with(&surname) {
            &tokens[..tokens.len() - surname.len()]
        } else if tokens.starts_with(&surname) {
            &tokens[surname.len()..]
        } else {
            return false;
        };
        rest.iter().all(|token| given_token(token))
    })
}

/// True when `credit` names the composer implied by the title's catalogue
/// number ("Johann Sebastian Bach" for a BWV title).
pub fn catalogue_composer_credit(title: &str, credit: &str) -> bool {
    implied_composer(title).is_some_and(|composer| composer_credit_matches(composer, credit))
}

/// Remove the catalogue-implied composer from a requested credit list (and
/// from the observed list) so only performers are compared. Returns `None`
/// (keep the ordinary comparison) unless the request names that composer and
/// at least one other credit, and the observed side keeps at least one
/// credit that is not the composer. A composer-only request therefore never
/// matches arbitrary performers.
pub fn split_catalogue_composer_credits(
    title: &str,
    requested: &[String],
    observed: &[String],
) -> Option<(Vec<String>, Vec<String>)> {
    split_classical_composer_credits(title, "", requested, observed, &[])
}

fn without_article(value: &str) -> String {
    let folded = fold(value);
    folded
        .strip_prefix("the ")
        .map(str::to_owned)
        .unwrap_or(folded)
}

/// Separate composer credits from performer credits for comparison only.
/// A requested credit is the composer when it is implied by the title's
/// catalogue number (any position), declared by the source (`declared`,
/// e.g. Subsonic/Jellyfin composer tags), or — as the first credit, the way
/// Spotify bills classical tracks — a well-known composer or the "Name: "
/// prefix of the observed caption. Observed names that differ from a
/// requested performer only by a leading "The" are projected onto it.
/// Returns `None` unless at least one composer and one performer remain on
/// the requested side and one non-composer name remains on the observed
/// side, so a composer-only request never matches arbitrary performers.
pub fn split_classical_composer_credits(
    requested_title: &str,
    observed_title: &str,
    requested: &[String],
    observed: &[String],
    declared: &[String],
) -> Option<(Vec<String>, Vec<String>)> {
    if requested.len() < 2 || requested.len() > 16 {
        return None;
    }
    let implied = implied_composer(requested_title);
    let observed_prefix = prefix_segment(observed_title)
        .filter(|(_, _, colon)| *colon)
        .map(|(segment, _, _)| segment);
    let mut composers = Vec::new();
    let mut performers = Vec::new();
    for (index, credit) in requested.iter().enumerate() {
        let composer = implied.is_some_and(|composer| composer_credit_matches(composer, credit))
            || declared
                .iter()
                .any(|name| fold(name) == fold(credit) || credit_name_matches(credit, name))
            || index == 0
                && (is_known_composer(credit)
                    || observed_prefix.is_some_and(|segment| credit_name_matches(credit, segment)));
        if composer {
            composers.push(credit.clone());
        } else {
            performers.push(credit.clone());
        }
    }
    if composers.is_empty() || performers.is_empty() {
        return None;
    }
    let is_composer = |name: &str| {
        composers
            .iter()
            .any(|composer| fold(composer) == fold(name) || credit_name_matches(composer, name))
    };
    let observed_performers = observed
        .iter()
        .filter(|name| !is_composer(name))
        .map(|name| {
            performers
                .iter()
                .find(|performer| without_article(performer) == without_article(name))
                .cloned()
                .unwrap_or_else(|| name.clone())
        })
        .collect::<Vec<_>>();
    if observed_performers.is_empty() {
        return None;
    }
    Some((performers, observed_performers))
}

/// The first "Name: " / "Name - " segment of a caption and the text after it.
fn prefix_segment(title: &str) -> Option<(&str, &str, bool)> {
    let (index, length, colon) = [":", " - ", " – ", " — ", " | "]
        .iter()
        .filter_map(|separator| {
            title
                .find(separator)
                .map(|index| (index, separator.len(), *separator == ":"))
        })
        .min_by_key(|(index, _, _)| *index)?;
    let segment = title[..index].trim();
    (!segment.is_empty() && segment.chars().count() <= 80)
        .then(|| (segment, title[index + length..].trim_start(), colon))
}

fn fold(value: &str) -> String {
    crate::recording_identity::title_search_fold(value)
}

/// "Bach", "J.S. Bach", "Bach, JS" and "L. van Beethoven" name the credit
/// "Johann Sebastian Bach" / "Ludwig van Beethoven": the segment contains the
/// credit's surname (last word) and every other word is one of the credit's
/// words or initials.
pub fn credit_name_matches(credit: &str, segment: &str) -> bool {
    let credit = fold(credit);
    let segment = fold(segment);
    let words = credit.split_whitespace().collect::<Vec<_>>();
    let tokens = segment.split_whitespace().collect::<Vec<_>>();
    let Some(surname) = words.last() else {
        return false;
    };
    !tokens.is_empty()
        && tokens.len() <= 6
        && words.len() <= 8
        && tokens.contains(surname)
        && tokens.iter().all(|token| {
            words.contains(token)
                || token.chars().count() <= 3
                    && token
                        .chars()
                        .all(|c| words.iter().any(|word| word.starts_with(c)))
        })
}

/// Composers whose name, credited first, is the work's composer rather than
/// a performer. Conductor-composers (Britten, Bernstein, Previn, Boulez…)
/// are intentionally absent: they are usually credited as performers.
static KNOWN_COMPOSERS: &[&str] = &[
    "Johann Sebastian Bach",
    "Wolfgang Amadeus Mozart",
    "Ludwig van Beethoven",
    "Frédéric Chopin",
    "Fryderyk Chopin",
    "Claude Debussy",
    "Igor Stravinsky",
    "Gustav Holst",
    "Felix Mendelssohn",
    "Antonio Vivaldi",
    "Pyotr Ilyich Tchaikovsky",
    "Peter Tchaikovsky",
    "Johannes Brahms",
    "Franz Schubert",
    "Robert Schumann",
    "Clara Schumann",
    "Joseph Haydn",
    "George Frideric Handel",
    "Georg Friedrich Händel",
    "Franz Liszt",
    "Maurice Ravel",
    "Sergei Rachmaninoff",
    "Sergei Rachmaninov",
    "Sergei Prokofiev",
    "Dmitri Shostakovich",
    "Gustav Mahler",
    "Anton Bruckner",
    "Antonín Dvořák",
    "Edvard Grieg",
    "Jean Sibelius",
    "Edward Elgar",
    "Giuseppe Verdi",
    "Giacomo Puccini",
    "Gioachino Rossini",
    "Richard Wagner",
    "Richard Strauss",
    "Erik Satie",
    "Gabriel Fauré",
    "Camille Saint-Saëns",
    "Hector Berlioz",
    "Georges Bizet",
    "Modest Mussorgsky",
    "Nikolai Rimsky-Korsakov",
    "Béla Bartók",
    "Henry Purcell",
    "Claudio Monteverdi",
    "Georg Philipp Telemann",
    "Johann Pachelbel",
    "Tomaso Albinoni",
    "Arcangelo Corelli",
    "Domenico Scarlatti",
    "Niccolò Paganini",
    "Ralph Vaughan Williams",
    "Samuel Barber",
    "Aaron Copland",
    "Dieterich Buxtehude",
    "Jean-Philippe Rameau",
    "François Couperin",
    "Christoph Willibald Gluck",
    "Carl Maria von Weber",
    "Gaetano Donizetti",
    "Vincenzo Bellini",
    "César Franck",
    "Jules Massenet",
    "Leoš Janáček",
    "Bedřich Smetana",
    "Alexander Borodin",
    "Alexander Scriabin",
    "Arnold Schoenberg",
    "Alban Berg",
    "Anton Webern",
    "Olivier Messiaen",
    "Francis Poulenc",
    "Manuel de Falla",
    "Isaac Albéniz",
    "Enrique Granados",
    "Heinrich Schütz",
];

pub fn is_known_composer(credit: &str) -> bool {
    KNOWN_COMPOSERS
        .iter()
        .any(|known| credit_name_matches(known, credit))
}

/// Remove a leading composer segment ("Bach: ", "J.S. Bach - ", "Bach, JS: ",
/// "Holst: ") when it names the catalogue's composer, a requested credit, or
/// a well-known composer. Returns whether a prefix was removed.
fn strip_credit_prefix<'a>(
    title: &'a str,
    composer: Option<&CatalogueComposer>,
    names: &[String],
) -> (&'a str, bool) {
    let Some((segment, rest, _)) = prefix_segment(title) else {
        return (title, false);
    };
    let strip = match composer {
        // A catalogue fixes the composer: another composer's name ("C.P.E.
        // Bach" on a BWV title) is part of the caption, not a prefix.
        Some(composer) => {
            composer_credit_matches(composer, segment)
                || !is_known_composer(segment)
                    && names.iter().any(|name| credit_name_matches(name, segment))
        }
        None => {
            names.iter().any(|name| credit_name_matches(name, segment))
                || is_known_composer(segment)
        }
    };
    if strip {
        (rest, true)
    } else {
        (title, false)
    }
}

fn roman_ordinal(token: &str) -> Option<u8> {
    const ROMAN: [&str; 20] = [
        "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii", "xiii", "xiv",
        "xv", "xvi", "xvii", "xviii", "xix", "xx",
    ];
    ROMAN
        .iter()
        .position(|roman| roman.eq_ignore_ascii_case(token))
        .map(|index| index as u8 + 1)
}

fn ordinal_value(token: &str) -> Option<u8> {
    if token.bytes().all(|b| b.is_ascii_digit()) {
        return token
            .parse::<u8>()
            .ok()
            .filter(|value| (1..=99).contains(value));
    }
    roman_ordinal(token).filter(|value| *value <= 20)
}

fn german_note(token: &str) -> Option<&'static str> {
    Some(match token {
        "c" => "c",
        "d" => "d",
        "e" => "e",
        "f" => "f",
        "g" => "g",
        "a" => "a",
        "h" => "b",
        "b" => "b flat",
        "cis" => "c sharp",
        "dis" => "d sharp",
        "eis" => "e sharp",
        "fis" => "f sharp",
        "gis" => "g sharp",
        "ais" => "a sharp",
        "his" => "b sharp",
        "ces" => "c flat",
        "des" => "d flat",
        "es" => "e flat",
        "fes" => "f flat",
        "ges" => "g flat",
        "as" => "a flat",
        _ => return None,
    })
}

/// Language- and punctuation-neutral tokens for catalogue caption comparison.
/// Movement numerals (I./1./[1]) become digits; "No."/"Nr." markers and
/// conjunctions are dropped; German keys and work types become English.
fn canonical_tokens(text: &str) -> Vec<String> {
    let text = text
        .replace('♭', " flat ")
        .replace('♯', " sharp ")
        .replace('#', " sharp ");
    let folded = crate::recording_identity::title_search_fold(&text);
    let raw = folded.split_whitespace().collect::<Vec<_>>();
    let mut tokens = Vec::new();
    for (index, token) in raw.iter().enumerate() {
        let german_key = raw
            .get(index + 1)
            .is_some_and(|next| matches!(*next, "dur" | "moll"));
        if german_key {
            if let Some(note) = german_note(token) {
                tokens.extend(note.split(' ').map(str::to_owned));
                continue;
            }
        }
        let mapped = match *token {
            // "in" too: German keys omit it ("Sinfonie Nr. 40 g-Moll").
            "no" | "nr" | "n" | "nos" | "num" | "and" | "und" | "in" => continue,
            "dur" => "major",
            "moll" => "minor",
            "symphonie" | "sinfonie" => "symphony",
            "konzert" => "concerto",
            "klavierkonzert" => "piano concerto",
            "violinkonzert" => "violin concerto",
            "cellokonzert" => "cello concerto",
            "streichquartett" => "string quartet",
            "messe" => "mass",
            "kantate" => "cantata",
            "variationen" => "variations",
            "sonate" => "sonata",
            "klaviersonate" => "piano sonata",
            "fur" => "for",
            "buch" => "book",
            "praludium" | "praeludium" | "preludium" | "preludio" => "prelude",
            "fuga" => "fugue",
            other => {
                if let Some(value) = ordinal_value(other) {
                    tokens.push(value.to_string());
                    continue;
                }
                if other.bytes().all(|b| b.is_ascii_digit()) {
                    let trimmed = other.trim_start_matches('0');
                    tokens.push(if trimmed.is_empty() { "0" } else { trimmed }.to_owned());
                    continue;
                }
                other
            }
        };
        tokens.extend(mapped.split(' ').map(str::to_owned));
    }
    tokens
}

const VERSION_WORDS: [&str; 19] = [
    "live",
    "remaster",
    "version",
    "mix",
    "edit",
    "arr",
    "mono",
    "stereo",
    "demo",
    "take",
    "instrumental",
    "excerpt",
    "bonus",
    "transcr",
    "orchestrat",
    "recorded",
    "rehearsal",
    "reprise",
    "synth",
];

fn is_nickname(inner: &str) -> bool {
    let folded = crate::recording_identity::title_search_fold(inner);
    let words = folded.split_whitespace().collect::<Vec<_>>();
    !words.is_empty()
        && words.len() <= 5
        && inner.chars().all(|c| !c.is_ascii_digit())
        && !words.iter().any(|word| {
            VERSION_WORDS
                .iter()
                .any(|version| word.starts_with(version))
        })
}

/// Strip a work nickname placed directly after the catalogue number:
/// `(Jupiter)`, `"Jupiter"`, `'L'estate'`.
fn strip_leading_nickname(tail: &str) -> &str {
    let trimmed = tail.trim_start();
    let mut chars = trimmed.char_indices();
    let Some((_, open)) = chars.next() else {
        return trimmed;
    };
    let close = match open {
        '(' => ')',
        '"' => '"',
        '“' => '”',
        '\'' | '‘' => '\'',
        _ => return trimmed,
    };
    let body = &trimmed[open.len_utf8()..];
    for (index, c) in body.char_indices() {
        let closes = c == close || close == '\'' && c == '’';
        if !closes {
            continue;
        }
        let after = &body[index + c.len_utf8()..];
        // An apostrophe inside a name ("L'estate") is followed by a letter.
        if matches!(open, '\'' | '‘') && after.chars().next().is_some_and(char::is_alphabetic) {
            continue;
        }
        return if is_nickname(&body[..index]) {
            after
        } else {
            trimmed
        };
    }
    trimmed
}

/// "(Arr. Ottensamer for Clarinet & Strings)", "[arranged by …]".
static ARRANGEMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[(\[] *(?:arranged|arrangement|arr\.|arr\b)(?<inner>[^()\[\]]{0,160})[)\]]")
        .expect("arrangement annotation regex")
});

/// The musical key named in canonical work tokens: ("b flat", Some("major"))
/// for "in B-flat Major" and German "B-Dur" alike, ("d", None) for "in D".
fn head_key(tokens: &[String]) -> Option<(String, Option<String>)> {
    fn is_note(token: &str) -> bool {
        token.len() == 1 && matches!(token.as_bytes()[0], b'a'..=b'h')
    }
    fn is_accidental(token: &str) -> bool {
        matches!(token, "flat" | "sharp")
    }
    for (index, token) in tokens.iter().enumerate() {
        if !matches!(token.as_str(), "major" | "minor") {
            continue;
        }
        if index >= 2 && is_accidental(&tokens[index - 1]) && is_note(&tokens[index - 2]) {
            return Some((
                format!("{} {}", tokens[index - 2], tokens[index - 1]),
                Some(token.clone()),
            ));
        }
        if index >= 1 && is_note(&tokens[index - 1]) {
            return Some((tokens[index - 1].clone(), Some(token.clone())));
        }
    }
    // "… in D" / "… in B flat" at the end of the work part ("in" is dropped).
    match tokens {
        [.., note, accidental] if is_note(note.as_str()) && is_accidental(accidental.as_str()) => {
            Some((format!("{note} {accidental}"), None))
        }
        [.., note] if is_note(note.as_str()) => Some((note.clone(), None)),
        _ => None,
    }
}

/// Keys conflict when both sides name a different note/accidental or a
/// different mode. A side that names no key does not conflict.
fn keys_agree(requested: &[String], observed: &[String]) -> bool {
    match (head_key(requested), head_key(observed)) {
        (Some((note, mode)), Some((other_note, other_mode))) => {
            note == other_note
                && match (mode, other_mode) {
                    (Some(mode), Some(other_mode)) => mode == other_mode,
                    _ => true,
                }
        }
        _ => true,
    }
}

fn version_words(tokens: &[String]) -> Vec<String> {
    tokens
        .iter()
        .filter(|token| {
            VERSION_WORDS
                .iter()
                .any(|version| token.starts_with(version))
        })
        .cloned()
        .collect()
}

/// A movement numeral after a separator: "…: IV. Jupiter", "… - 1. Allegro".
static MOVEMENT_NUMERAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[:,]|\s[-–—])\s*\[?(?:[ivx]{1,5}|[0-9]{1,2})(?:\.|\])\s+\p{L}")
        .expect("movement numeral regex")
});

/// A caption without a catalogue number ("The Planets: Jupiter", "Clair de
/// lune"). Compared only when a composer/credit prefix was removed or both
/// sides carry a movement numeral; otherwise the ordinary title key decides.
struct PlainCaption {
    tokens: Vec<String>,
    arrangement: Option<Arrangement>,
    /// The removed prefix names a composer of this request: a requested
    /// credit that is a known or declared composer, or (on the request's own
    /// caption) a known composer. Stripping a pop artist's name ("The
    /// Beatles - My Life") is not classical evidence.
    composer_stripped: bool,
    numbered: bool,
}

impl PlainCaption {
    fn parse(
        title: &str,
        credits: &ClassicalRequestCredits<'_>,
        request_side: bool,
    ) -> Option<Self> {
        let title = title.trim();
        if title.len() > 1024 || title.chars().any(char::is_control) {
            return None;
        }
        let (body, stripped) = strip_credit_prefix(title, None, credits.credits);
        let composer_stripped = stripped
            && prefix_segment(title).is_some_and(|(segment, _, _)| {
                credits.names_composer(segment) || request_side && is_known_composer(segment)
            });
        let mut arrangements = ARRANGEMENT
            .captures_iter(body)
            .map(|captures| Arrangement::parse(&captures[0], &captures["inner"]))
            .collect::<Vec<_>>();
        if arrangements.len() > 1 {
            return None;
        }
        let without_arrangement = ARRANGEMENT.replace_all(body, " ");
        let tokens = canonical_tokens(&without_arrangement);
        (!tokens.is_empty()).then(|| Self {
            tokens,
            arrangement: arrangements.pop(),
            composer_stripped,
            numbered: MOVEMENT_NUMERAL.is_match(body),
        })
    }

    fn compatible(&self, other: &Self, observed_credits: &[String]) -> bool {
        let arrangement = match (&self.arrangement, &other.arrangement) {
            (Some(requested), Some(observed)) => requested.tokens == observed.tokens,
            (None, None) => true,
            (Some(requested), None) => requested.credited_by(observed_credits),
            (None, Some(_)) => false,
        };
        arrangement
            && self.tokens == other.tokens
            // Canonical-token equality (numerals, dropped "in/no/and") is a
            // classical caption rule: only a request shown to be classical
            // (a composer prefix removed, or numbered movements on both
            // sides) may use it.
            && (self.composer_stripped || other.composer_stripped || self.numbered && other.numbered)
    }
}

/// The request's credits for classical caption comparison. `composers` are
/// the credits known to be composers (well-known composer names and
/// source-declared composer credits).
struct ClassicalRequestCredits<'a> {
    credits: &'a [String],
    composers: Vec<&'a str>,
}

impl<'a> ClassicalRequestCredits<'a> {
    fn new(credits: &'a [String], declared_composers: &'a [String]) -> Self {
        let composers = credits
            .iter()
            .filter(|credit| is_known_composer(credit))
            .chain(declared_composers)
            .map(String::as_str)
            .collect();
        Self { credits, composers }
    }

    fn names_composer(&self, segment: &str) -> bool {
        self.composers
            .iter()
            .any(|composer| credit_name_matches(composer, segment))
    }
}

static QUOTED_NICKNAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""[^"]{1,80}"|“[^”]{1,80}”"#).expect("quoted nickname regex"));

#[derive(Debug, PartialEq, Eq)]
struct Arrangement {
    tokens: Vec<String>,
    arranger: Vec<String>,
}

impl Arrangement {
    fn parse(annotation: &str, inner: &str) -> Self {
        let words = canonical_tokens(inner);
        let arranger = if let Some(by) = words.iter().position(|word| word == "by") {
            words[by + 1..]
                .iter()
                .take_while(|word| *word != "for")
                .cloned()
                .collect()
        } else {
            words
                .iter()
                .skip_while(|word| *word == "arr")
                .take_while(|word| *word != "for")
                .cloned()
                .collect()
        };
        Self {
            tokens: canonical_tokens(annotation),
            arranger,
        }
    }

    /// The arranger is named by one observed credit (uploader/artist).
    fn credited_by(&self, credits: &[String]) -> bool {
        !self.arranger.is_empty()
            && credits.iter().any(|credit| {
                let folded = crate::recording_identity::title_search_fold(credit);
                let tokens = folded.split_whitespace().collect::<Vec<_>>();
                self.arranger
                    .iter()
                    .all(|word| tokens.contains(&word.as_str()))
            })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CatalogueCaption {
    catalogues: Vec<(String, Option<String>)>,
    head: Vec<String>,
    ordinal: Option<String>,
    tail: Vec<String>,
    arrangement: Option<Arrangement>,
    /// The first catalogue number names one work of one composer (BWV, K.,
    /// RV, Hob., D. …), unlike Op./WoO numbers that every composer reuses.
    unique_catalogue: bool,
    /// Version words in the work part ("live", "remaster" …).
    head_versions: Vec<String>,
}

impl CatalogueCaption {
    fn parse(title: &str, names: &[String]) -> Option<Self> {
        let title = title.trim();
        if title.len() > 1024 || title.chars().any(char::is_control) {
            return None;
        }
        let (stripped, _) = strip_credit_prefix(title, implied_composer(title), names);
        let numbers = catalogue_numbers(stripped);
        let first = numbers.first()?;
        // A nickname may follow any catalogue number ("Op. 102: V. Allegro
        // vivace, MWV U194 'The Joyous Peasant'").
        let mut tail = String::new();
        for (index, number) in numbers.iter().enumerate() {
            let segment_end = numbers
                .get(index + 1)
                .map_or(stripped.len(), |next| next.start);
            tail.push_str(strip_leading_nickname(&stripped[number.end..segment_end]));
            tail.push(' ');
        }
        let mut arrangements = ARRANGEMENT
            .captures_iter(&tail)
            .map(|captures| Arrangement::parse(&captures[0], &captures["inner"]))
            .collect::<Vec<_>>();
        if arrangements.len() > 1 {
            return None;
        }
        let arrangement = arrangements.pop();
        let tail = ARRANGEMENT.replace_all(&tail, " ").into_owned();
        let tail = QUOTED_NICKNAME
            .replace_all(&tail, |captures: &regex::Captures| {
                if is_nickname(captures[0].trim_matches(['"', '“', '”'])) {
                    " ".to_owned()
                } else {
                    captures[0].to_owned()
                }
            })
            .into_owned();
        let head = canonical_tokens(&stripped[..first.start]);
        let mut tail = canonical_tokens(&tail);
        let ordinal = tail
            .first()
            .filter(|token| token.bytes().all(|b| b.is_ascii_digit()) && !token.is_empty())
            .cloned();
        if ordinal.is_some() {
            tail.remove(0);
        }
        if head.is_empty() && tail.is_empty() {
            return None;
        }
        Some(Self {
            catalogues: numbers
                .iter()
                .map(|number| (number.key(), number.sub.clone()))
                .collect(),
            head_versions: version_words(&head),
            head,
            ordinal,
            tail,
            arrangement,
            unique_catalogue: first.composer().is_some(),
        })
    }

    /// `observed_credits` (uploader, artists) may name the requested
    /// arranger when the observed caption omits the arrangement annotation.
    /// `shared_prefixes_only`: one side adds a composer catalogue the other
    /// omits ("Op. 64" against "Op. 64, MWV O14"); compare only catalogue
    /// systems both sides use, and require at least one.
    fn compatible(
        &self,
        other: &Self,
        observed_credits: &[String],
        shared_prefixes_only: bool,
    ) -> bool {
        let arrangement = match (&self.arrangement, &other.arrangement) {
            (Some(requested), Some(observed)) => requested.tokens == observed.tokens,
            (None, None) => true,
            (Some(requested), None) => requested.credited_by(observed_credits),
            (None, Some(_)) => false,
        };
        let prefix = |key: &String| key.split(' ').next().unwrap_or_default().to_owned();
        let prefixes = |catalogues: &[(String, Option<String>)]| {
            catalogues
                .iter()
                .map(|(key, _)| prefix(key))
                .collect::<std::collections::HashSet<_>>()
        };
        let (mine, theirs) = if shared_prefixes_only {
            let (own, others) = (
                prefixes(self.catalogues.as_slice()),
                prefixes(other.catalogues.as_slice()),
            );
            (
                self.catalogues
                    .iter()
                    .filter(|(key, _)| others.contains(&prefix(key)))
                    .collect::<Vec<_>>(),
                other
                    .catalogues
                    .iter()
                    .filter(|(key, _)| own.contains(&prefix(key)))
                    .collect::<Vec<_>>(),
            )
        } else {
            (
                self.catalogues.iter().collect::<Vec<_>>(),
                other.catalogues.iter().collect::<Vec<_>>(),
            )
        };
        arrangement
            && !mine.is_empty()
            && mine.len() == theirs.len()
            && mine
                .iter()
                .zip(&theirs)
                .all(|((key, sub), (other_key, other_sub))| {
                    key == other_key
                        && match (sub, other_sub) {
                            (Some(sub), Some(other_sub)) => sub == other_sub,
                            _ => true,
                        }
                })
            && (self.head == other.head
                // A unique catalogue number names the work in any language
                // ("Brandenburgisches Konzert Nr. 5" / "Brandenburg Concerto
                // No. 5", "Le quattro stagioni" / "The Four Seasons") when
                // the same numbered movement is named identically.
                || self.unique_catalogue
                    && other.unique_catalogue
                    && self.ordinal.is_some()
                    && self.ordinal == other.ordinal
                    && !self.tail.is_empty()
                    && self.head_versions == other.head_versions
                    && keys_agree(&self.head, &other.head))
            && self.tail == other.tail
            && match (&self.ordinal, &other.ordinal) {
                (Some(a), Some(b)) => a == b,
                (None, None) => true,
                // An omitted movement numeral is tolerated only when the
                // movement is still named on both sides.
                _ => !self.tail.is_empty(),
            }
    }
}

/// Compare two classical captions that carry a catalogue number. Equivalent
/// formats: composer prefixes ("J.S. Bach: "), catalogue sub-numbers
/// ("BWV 846/1" against "BWV 846"), movement numerals (I./1./[1]/"- 4."),
/// "No."/"Nr.", work nicknames, German keys/work types and accents. A
/// different catalogue number, sub-number, movement or movement name, or any
/// extra version text, is not equivalent. This verifies only the caption.
pub fn classical_catalogue_titles_equivalent(requested: &str, observed: &str) -> bool {
    classical_catalogue_titles_equivalent_with_credits(requested, observed, &[])
}

/// As [`classical_catalogue_titles_equivalent`], but a requested arrangement
/// annotation ("(Arr. Ottensamer for Clarinet & Strings)") that the observed
/// caption omits is accepted when an observed credit names the arranger. A
/// different observed arrangement is never equivalent.
pub fn classical_catalogue_titles_equivalent_with_credits(
    requested: &str,
    observed: &str,
    observed_credits: &[String],
) -> bool {
    classical_titles_equivalent(requested, observed, &[], observed_credits)
}

/// The classical caption gate used by recording matching.
/// `requested_credits` (the request's artist credits, composer included) may
/// appear as a caption prefix ("Holst: The Planets…"); `observed_credits`
/// (uploader/artist rows) may name a requested arranger.
/// Generic movement and form words: a bare request made only of these
/// ("Aria", "Allegro molto", "Prelude") names no particular piece.
const GENERIC_MOVEMENT_WORDS: &[&str] = &[
    "allegro",
    "allegretto",
    "andante",
    "andantino",
    "adagio",
    "adagietto",
    "largo",
    "larghetto",
    "lento",
    "presto",
    "prestissimo",
    "vivace",
    "moderato",
    "grave",
    "maestoso",
    "molto",
    "ma",
    "non",
    "troppo",
    "con",
    "brio",
    "assai",
    "poco",
    "piu",
    "più",
    "cantabile",
    "sostenuto",
    "scherzo",
    "menuetto",
    "minuet",
    "menuet",
    "trio",
    "finale",
    "rondo",
    "aria",
    "prelude",
    "prélude",
    "praeludium",
    "fugue",
    "fuga",
    "allemande",
    "courante",
    "sarabande",
    "gigue",
    "gavotte",
    "bourrée",
    "bourree",
    "air",
    "intermezzo",
    "variation",
    "variations",
    "theme",
    "overture",
    "introduction",
    "coda",
    "recitative",
    "recitativo",
    "chorus",
    "chorale",
    "i",
    "ii",
    "iii",
    "iv",
    "v",
];

static TRAILING_ARRANGEMENT_GROUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:arr\.?|arranged(?:\s+by)?|arrangement(?:\s+by)?|transcr\.?|transcribed(?:\s+by)?|transcription(?:\s+by)?|orch\.?|orchestrated(?:\s+by)?)\s+(?<who>[^()\[\]]{1,120})$",
    )
    .expect("trailing arrangement group regex")
});

fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b) = (a.chars().collect::<Vec<_>>(), b.chars().collect::<Vec<_>>());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (mut i, mut j, mut edits) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            i += 1;
            j += 1;
            continue;
        }
        edits += 1;
        if edits > 1 {
            return false;
        }
        match a.len().cmp(&b.len()) {
            std::cmp::Ordering::Greater => i += 1,
            std::cmp::Ordering::Less => j += 1,
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
        }
    }
    edits + (a.len() - i) + (b.len() - j) <= 1
}

/// A bare movement title ("Clair de lune") names the same piece as a label
/// caption that spells out its parent work and movement number ("Suite
/// bergamasque, L. 75: III. Clair de lune"), just as the parent-work rule
/// treats "Clair de lune (From Suite Bergamasque)". The caption must carry
/// exactly one composer-unique catalogue number (so the work is pinned), a
/// movement number, and a movement title equal to the whole request; the
/// request must be two or more words that are not only tempo/form words.
/// An arrangement or transcription named only by the caption must be
/// corroborated by the request's own release context (title, version or
/// album naming the arranger, one spelling edit allowed); otherwise the
/// caption stays a different arrangement.
pub fn movement_subtitle_matches(
    requested: &str,
    observed: &str,
    observed_credits: &[String],
    requested_context: &[&str],
) -> bool {
    if requested.len() > 512
        || observed.len() > 1024
        || requested.contains(':')
        || !catalogue_numbers(requested).is_empty()
    {
        return false;
    }
    let wanted = canonical_tokens(requested);
    if wanted.len() < 2
        || wanted.iter().all(|token| {
            GENERIC_MOVEMENT_WORDS.contains(&token.as_str())
                || token.bytes().all(|b| b.is_ascii_digit())
        })
    {
        return false;
    }
    let mut caption = observed.trim();
    let mut arranger: Option<Vec<String>> = None;
    for _ in 0..4 {
        let Some((base, label)) = crate::matching::split_balanced_trailing_parenthetical(caption)
            .or_else(|| crate::matching::split_balanced_trailing_square_group(caption))
        else {
            break;
        };
        if crate::recording_identity::is_presentation_label(label) {
            caption = base.trim_end();
        } else if let Some(found) = TRAILING_ARRANGEMENT_GROUP.captures(label) {
            if arranger.is_some() {
                return false;
            }
            arranger = Some(
                crate::recording_identity::title_search_fold(&found["who"])
                    .split_whitespace()
                    .filter(|word| word.chars().count() >= 3)
                    .map(str::to_owned)
                    .collect(),
            );
            caption = base.trim_end();
        } else {
            break;
        }
    }
    let Some(parsed) = CatalogueCaption::parse(caption, observed_credits) else {
        return false;
    };
    if parsed.catalogues.len() != 1
        || !parsed.unique_catalogue
        || parsed.ordinal.is_none()
        || parsed.head.is_empty()
        || parsed.arrangement.is_some()
        || !parsed.head_versions.is_empty()
        || parsed.tail != wanted
    {
        return false;
    }
    match arranger {
        None => true,
        Some(names) if names.is_empty() => false,
        Some(names) => {
            let context = requested_context
                .iter()
                .flat_map(|text| {
                    crate::recording_identity::title_search_fold(text)
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            names.iter().any(|name| {
                name.chars().count() >= 5 && context.iter().any(|word| within_one_edit(word, name))
            })
        }
    }
}

pub fn classical_titles_equivalent(
    requested: &str,
    observed: &str,
    requested_credits: &[String],
    observed_credits: &[String],
) -> bool {
    classical_titles_equivalent_with_composers(
        requested,
        observed,
        requested_credits,
        &[],
        observed_credits,
    )
}

/// As [`classical_titles_equivalent`], with the request's source-declared
/// composer credits (composer-role rows, server composer tags). Composer
/// credits decide whether a plain caption (no catalogue number) is a
/// classical caption at all: without a composer prefix or numbered
/// movements, the ordinary title key decides.
pub fn classical_titles_equivalent_with_composers(
    requested: &str,
    observed: &str,
    requested_credits: &[String],
    declared_composers: &[String],
    observed_credits: &[String],
) -> bool {
    if crate::classical_work_title::work_titles_equivalent(
        requested,
        observed,
        requested_credits,
        declared_composers,
    ) {
        return true;
    }
    let credits = ClassicalRequestCredits::new(requested_credits, declared_composers);
    let requested_credits = &credits;
    if classical_titles_equivalent_exact(requested, observed, requested_credits, observed_credits) {
        return true;
    }
    // A parent-work annotation ("Clair de Lune (From Suite Bergamasque)")
    // names the work a piece belongs to, not a different recording. Compare
    // without it when only one side carries it, or both name the same work.
    let (requested_base, requested_parent) = split_parent_work(requested);
    let (observed_base, observed_parent) = split_parent_work(observed);
    let parents_compatible = match (&requested_parent, &observed_parent) {
        (Some(requested), Some(observed)) => {
            canonical_tokens(requested) == canonical_tokens(observed)
        }
        _ => true,
    };
    if !parents_compatible {
        return false;
    }
    if (requested_parent.is_some() || observed_parent.is_some())
        && classical_titles_equivalent_exact(
            requested_base,
            observed_base,
            requested_credits,
            observed_credits,
        )
    {
        return true;
    }
    // Oratorio/opera number captions ('Messiah, Pt. 2: 45. Chorus
    // "Hallelujah"') name the same piece as "Messiah: Hallelujah"; edition
    // numbering differs, so the part and number labels are not compared.
    let requested_number = vocal_number_caption(requested_base);
    let observed_number = vocal_number_caption(observed_base);
    (requested_number.is_some() || observed_number.is_some())
        && classical_titles_equivalent_exact(
            requested_number.as_deref().unwrap_or(requested_base),
            observed_number.as_deref().unwrap_or(observed_base),
            requested_credits,
            observed_credits,
        )
}

/// Deezer names some classical tracks "Work : Composer: Work: Movement". The
/// part after the separator is the whole title; the part before only repeats
/// its work. Anything not repeated word for word is left alone.
pub fn without_repeated_work(title: &str) -> Option<&str> {
    let (work, full) = title.split_once(" : ")?;
    let (composer, rest) = full.split_once(": ")?;
    let work = work.trim();
    let movement = rest.strip_prefix(work)?.strip_prefix(": ")?;
    (!work.is_empty() && !composer.trim().is_empty() && !movement.trim().is_empty()).then_some(full)
}

/// A trailing "(From …)" / "[from the …]" parent-work annotation.
static PARENT_WORK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[(\[]\s*from\s+(?:the\s+)?(?<work>[^()\[\]]{1,120})[)\]]\s*$")
        .expect("parent work regex")
});

fn split_parent_work(title: &str) -> (&str, Option<String>) {
    match PARENT_WORK.captures(title) {
        Some(captures) => {
            let whole = captures.get(0).expect("whole match");
            let base = title[..whole.start()].trim_end();
            if base.is_empty() {
                (title, None)
            } else {
                (base, Some(captures["work"].to_owned()))
            }
        }
        None => (title, None),
    }
}

/// "<prefix: >Work[, Pt. N]: [NN.] <Chorus|Aria|Air|Recit…> "Name"" →
/// "<prefix: >Work: Name". Only a quoted number name after a vocal number
/// type is rewritten; anything else keeps its caption.
static VOCAL_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)^(?<prefix>[^:"“]{1,80}:\s*)??(?<work>[^:"“,]{1,120}?)"#,
        r"(?:,\s*(?:pt|part|act)\.?\s*(?:[ivx]{1,4}|[0-9]{1,2}))?\s*:\s*",
        r"(?:(?:no\.?\s*)?[0-9]{1,3}[a-z]?\.?\s+)?",
        r"(?:(?:soli|solo|duet|trio|quartet)\s+(?:and|&)\s+)?",
        r"(?:chorus|aria|air|recit(?:ative)?\.?|accompagnato|arioso|duet|trio|coro|chorale)\.?\s*",
        r#"["“](?<name>[^"”]{1,80})["”]\s*$"#,
    ))
    .expect("vocal number regex")
});

fn vocal_number_caption(title: &str) -> Option<String> {
    let title = title.trim();
    if title.len() > 1024 {
        return None;
    }
    let captures = VOCAL_NUMBER.captures(title)?;
    Some(format!(
        "{}{}: {}",
        captures.name("prefix").map_or("", |prefix| prefix.as_str()),
        captures["work"].trim(),
        captures["name"].trim()
    ))
}

/// A caption without a catalogue number against one with a single
/// composer-unique catalogue number ("Mozart: Eine Kleine Nachtmusik (I)"
/// against "Mozart: Eine kleine Nachtmusik, K. 525: I. Allegro"). The plain
/// caption must name that composer (prefix) or the request must credit them;
/// the work words must be identical and the plain caption must name the same
/// movement numeral, optionally with the same movement name.
fn catalogue_free_caption_matches(
    plain: &str,
    catalogued: &str,
    composer_id: &str,
    requested_credits: &[String],
) -> bool {
    let Some((_, composer)) = CATALOGUE_COMPOSERS
        .iter()
        .find(|(_, composer)| composer.id == composer_id)
    else {
        return false;
    };
    let plain = plain.trim();
    if plain.len() > 1024 || plain.chars().any(char::is_control) {
        return false;
    }
    let (body, named) = match prefix_segment(plain) {
        Some((segment, rest, _)) if composer_credit_matches(composer, segment) => (rest, true),
        _ => (plain, false),
    };
    if !named
        && !requested_credits
            .iter()
            .any(|credit| composer_credit_matches(composer, credit))
    {
        return false;
    }
    if ARRANGEMENT.is_match(body) || ARRANGEMENT.is_match(catalogued) {
        return false;
    }
    let Some(caption) = CatalogueCaption::parse(catalogued, requested_credits) else {
        return false;
    };
    if caption.catalogues.len() != 1 || !caption.unique_catalogue || caption.head.is_empty() {
        return false;
    }
    let tokens = canonical_tokens(body);
    let mut expected = caption.head.clone();
    match &caption.ordinal {
        Some(ordinal) => {
            expected.push(ordinal.clone());
            if tokens == expected {
                return true;
            }
            expected.extend(caption.tail.iter().cloned());
            tokens == expected
        }
        None => {
            expected.extend(caption.tail.iter().cloned());
            tokens == expected
        }
    }
}

fn classical_titles_equivalent_exact(
    requested: &str,
    observed: &str,
    credits: &ClassicalRequestCredits<'_>,
    observed_credits: &[String],
) -> bool {
    if numbered_movement_titles_equivalent(requested, observed) {
        return true;
    }
    let requested_credits = credits.credits;
    match (
        catalogue_composer_identity(requested),
        catalogue_composer_identity(observed),
    ) {
        (Some(requested_composer), Some(observed_composer)) => {
            let shared_prefixes_only = requested_composer != observed_composer;
            if shared_prefixes_only {
                // Exactly one side names a composer catalogue; the request
                // must credit that composer.
                let implied = if requested_composer.is_empty() {
                    observed_composer
                } else {
                    requested_composer
                };
                let credited = (requested_composer.is_empty() || observed_composer.is_empty())
                    && CATALOGUE_COMPOSERS
                        .iter()
                        .find(|(_, composer)| composer.id == implied)
                        .is_some_and(|(_, composer)| {
                            requested_credits
                                .iter()
                                .any(|credit| composer_credit_matches(composer, credit))
                        });
                if !credited {
                    return false;
                }
            }
            CatalogueCaption::parse(requested, requested_credits)
                .zip(CatalogueCaption::parse(observed, requested_credits))
                .is_some_and(|(requested, observed)| {
                    requested.compatible(&observed, observed_credits, shared_prefixes_only)
                })
        }
        (None, None) => PlainCaption::parse(requested, credits, true)
            .zip(PlainCaption::parse(observed, credits, false))
            .is_some_and(|(requested, observed)| requested.compatible(&observed, observed_credits)),
        // One side names a composer-unique catalogue number the other omits:
        // only the same work words and movement numeral are equivalent.
        (None, Some(composer)) if !composer.is_empty() => {
            catalogue_free_caption_matches(requested, observed, composer, requested_credits)
        }
        (Some(composer), None) if !composer.is_empty() => {
            catalogue_free_caption_matches(observed, requested, composer, requested_credits)
        }
        _ => false,
    }
}

/// `Some("")` for Op.-only titles, `Some(id)` for a single implied composer,
/// `None` for no catalogue or contradictory catalogues.
fn catalogue_composer_identity(title: &str) -> Option<&'static str> {
    let numbers = catalogue_numbers(title);
    if numbers.is_empty() {
        return None;
    }
    if numbers.iter().all(|number| number.composer().is_none()) {
        return Some("");
    }
    implied_composer(title).map(|composer| composer.id)
}

// ---------------------------------------------------------------------------
// Numbered movement captions ("Work No. n in Key, CAT n: I. Tempo")
// ---------------------------------------------------------------------------

static NUMBERED_MOVEMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\A",
        r"(?:(?<composer>[\p{L}\p{M}.]+(?: +[\p{L}\p{M}.'’\-]+)*): +)?",
        r"(?<work>\p{L}[\p{L}\p{M}'’\-]*(?: +\p{L}[\p{L}\p{M}'’\-]*){0,6}?)",
        r"(?: +(?:no|nr|n°|№)(?:\. *| +)(?<number>[1-9][0-9]{0,2}))?",
        r"(?: +in +(?<note>[a-h])(?<accidental>[#♯♭]|[- ](?:sharp|flat)|is|es|s)?",
        r"(?:(?: +|-)(?<mode>major|minor|dur|moll))?)?",
        r"(?: *, *| +)(?<catprefix>buxwv|bwv|hwv|twv|swv|rv|k\. ?v\.?|kv|k\.?|d\.?|op\.?) *",
        r"(?<catalog>[1-9][0-9]{0,3})",
        r#"(?: *(?:\([^()\[\]]*\)|"[^"]*"|“[^”]*”))?"#,
        r"(?: *: *| +[-–—] +)",
        r"\[?(?<ordinal>[1-9][0-9]?|[ivxl]+)(?:\.|\]) *",
        r"(?<tempo>[^\r\n]+)\z"
    ))
    .expect("numbered movement caption regex")
});

const WORK_TYPES: [&str; 28] = [
    "suite",
    "partita",
    "sonata",
    "concerto",
    "symphony",
    "quartet",
    "quintet",
    "trio",
    "variations",
    "mass",
    "passion",
    "cantata",
    "serenade",
    "divertimento",
    "overture",
    "ouverture",
    "sinfonia",
    "toccata",
    "fantasia",
    "prelude",
    "fugue",
    "invention",
    "motet",
    "oratorio",
    "requiem",
    "magnificat",
    "concerti",
    "sonatina",
];

#[derive(Debug, PartialEq, Eq)]
enum Accidental {
    Natural,
    Sharp,
    Flat,
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Major,
    Minor,
}

#[derive(Debug, PartialEq, Eq)]
struct NumberedMovement {
    composer: Option<String>,
    work: String,
    number: Option<u16>,
    key: Option<(char, Accidental, Mode)>,
    catalogue_prefix: &'static str,
    catalog: u16,
    ordinal: u8,
    tempo: String,
}

impl NumberedMovement {
    fn parse(title: &str) -> Option<Self> {
        if title.len() > 512 || title.chars().any(char::is_control) {
            return None;
        }
        let captures = NUMBERED_MOVEMENT.captures(title.trim())?;
        let work_tokens = canonical_tokens(&captures["work"]);
        if !work_tokens
            .iter()
            .any(|token| WORK_TYPES.contains(&token.as_str()))
            || captures["work"]
                .split_whitespace()
                .any(|word| word.eq_ignore_ascii_case("in"))
        {
            return None;
        }
        let work = work_tokens.join(" ");
        let key = match captures.name("note") {
            None => None,
            Some(note) => {
                let raw_note = note.as_str().chars().next()?;
                let mode_text = captures
                    .name("mode")
                    .map(|m| m.as_str().to_ascii_lowercase());
                let german = matches!(mode_text.as_deref(), Some("dur" | "moll"));
                let accidental_text = captures
                    .name("accidental")
                    .map(|value| {
                        value
                            .as_str()
                            .trim_start_matches([' ', '-'])
                            .to_ascii_lowercase()
                    })
                    .unwrap_or_default();
                let lower = raw_note.to_ascii_lowercase();
                let (note, accidental) = match (german, lower, accidental_text.as_str()) {
                    (true, 'h', "") => ('B', Accidental::Natural),
                    (true, 'b', "") => ('B', Accidental::Flat),
                    (_, 'h', _) => return None,
                    (_, note, "") => (note.to_ascii_uppercase(), Accidental::Natural),
                    (_, note, "sharp" | "#" | "♯") => {
                        (note.to_ascii_uppercase(), Accidental::Sharp)
                    }
                    (_, note, "flat" | "♭") => (note.to_ascii_uppercase(), Accidental::Flat),
                    (true, note, "is") => (note.to_ascii_uppercase(), Accidental::Sharp),
                    (true, note, "es" | "s") => (note.to_ascii_uppercase(), Accidental::Flat),
                    _ => return None,
                };
                let mode = match mode_text.as_deref() {
                    None if raw_note.is_ascii_uppercase() => Mode::Major,
                    Some("major" | "dur") => Mode::Major,
                    Some("minor" | "moll") => Mode::Minor,
                    _ => return None,
                };
                Some((note, accidental, mode))
            }
        };
        let ordinal = ordinal_value(&captures["ordinal"])?;
        let tempo = captures["tempo"].trim();
        let tempo = if let Some(inner) = tempo.strip_prefix('(') {
            inner.strip_suffix(')')?
        } else if let Some(inner) = tempo.strip_prefix('[') {
            inner.strip_suffix(']')?
        } else {
            tempo
        };
        if !tempo.chars().any(char::is_alphabetic)
            || !tempo.chars().all(|c| {
                c.is_alphabetic() || matches!(c, ' ' | '-' | '&' | ',' | '/' | '.' | '\'' | '’')
            })
        {
            return None;
        }
        Some(Self {
            composer: captures
                .name("composer")
                .map(|composer| crate::matching::normalize(composer.as_str())),
            work,
            number: match captures.name("number") {
                Some(number) => Some(number.as_str().parse().ok()?),
                None => None,
            },
            key,
            catalogue_prefix: canonical_prefix(&captures["catprefix"])?,
            catalog: captures["catalog"].parse().ok()?,
            ordinal,
            tempo: crate::recording_identity::title_search_fold(tempo),
        })
    }

    fn same_movement_ignoring_composer(&self, other: &Self) -> bool {
        self.work == other.work
            && self.number == other.number
            && self.key == other.key
            && self.catalogue_prefix == other.catalogue_prefix
            && self.catalog == other.catalog
            && self.ordinal == other.ordinal
            && self.tempo == other.tempo
    }
}

/// Composer prefixes may be omitted or spelled differently ("Bach" against
/// "J.S. Bach") as long as both name the catalogue's composer.
fn numbered_movement_titles_equivalent(requested: &str, observed: &str) -> bool {
    let (Some(requested), Some(observed)) = (
        NumberedMovement::parse(requested),
        NumberedMovement::parse(observed),
    ) else {
        return false;
    };
    if !requested.same_movement_ignoring_composer(&observed) {
        return false;
    }
    match (&requested.composer, &observed.composer) {
        (Some(a), Some(b)) => {
            a == b
                || composer_for_prefix(requested.catalogue_prefix).is_some_and(|composer| {
                    composer_credit_matches(composer, a) && composer_credit_matches(composer, b)
                })
        }
        _ => true,
    }
}

/// This compares only a work and movement caption. A matching caption does
/// not verify the performers, release, version, duration, or recording.
pub fn bwv_movement_titles_equivalent(requested: &str, observed: &str) -> bool {
    NumberedMovement::parse(requested)
        .zip(NumberedMovement::parse(observed))
        .is_some_and(|(requested, observed)| {
            requested.catalogue_prefix == "bwv" && requested == observed
        })
}

/// An independently bound catalog occurrence may omit the composer prefix.
pub fn bwv_catalog_movement_titles_equivalent(requested: &str, observed: &str) -> bool {
    NumberedMovement::parse(requested)
        .zip(NumberedMovement::parse(observed))
        .is_some_and(|(requested, mut observed)| {
            if observed.composer.is_none() {
                observed.composer.clone_from(&requested.composer);
            }
            requested.catalogue_prefix == "bwv" && requested == observed
        })
}

pub fn bwv_composer_credit_matches(caption: &str, credit: &str) -> bool {
    let is_bach = |name: &str| {
        matches!(
            crate::matching::normalize(name).as_str(),
            "j s bach" | "johann sebastian bach"
        )
    };
    NumberedMovement::parse(caption)
        .filter(|movement| movement.catalogue_prefix == "bwv")
        .and_then(|movement| movement.composer)
        .is_some_and(|composer| is_bach(&composer) && is_bach(credit))
}

#[cfg(test)]
mod catalogue_title_tests {
    use super::*;

    #[test]
    fn bare_movement_title_matches_parent_work_caption_only_with_pinned_work() {
        let uploader = names(&["Erich Kunzel"]);
        let caption =
            "Erich Kunzel - Suite bergamasque, L. 75: III. Clair de lune (Official Audio)";
        assert!(movement_subtitle_matches(
            "Clair de lune",
            caption,
            &uploader,
            &[]
        ));
        // A transcription named only by the caption needs the request's
        // release context to name the arranger (one spelling edit allowed).
        let transcribed = "Erich Kunzel - Suite bergamasque, L. 75: III. Clair de lune (Transcr. L. Stokowsky) (Official Audio)";
        assert!(!movement_subtitle_matches(
            "Clair de lune",
            transcribed,
            &uploader,
            &["Clair de lune", "", "Greatest Hits"]
        ));
        assert!(movement_subtitle_matches(
            "Clair de lune",
            transcribed,
            &uploader,
            &["Clair de lune", "", "The Stokowski Sound"]
        ));
        // Another movement, a generic tempo-only request, an Op. number that
        // pins no work, or a caption without a movement number never match.
        assert!(!movement_subtitle_matches(
            "Clair de lune",
            "Suite bergamasque, L. 75: IV. Passepied",
            &uploader,
            &[]
        ));
        assert!(!movement_subtitle_matches(
            "Allegro molto",
            "Symphony No. 40 in G minor, K. 550: IV. Allegro molto",
            &uploader,
            &[]
        ));
        assert!(!movement_subtitle_matches(
            "Clair de lune",
            "Suite, Op. 46: III. Clair de lune",
            &uploader,
            &[]
        ));
        assert!(!movement_subtitle_matches(
            "Clair de lune",
            "Suite bergamasque, L. 75 - Clair de lune",
            &uploader,
            &[]
        ));
        // A pop title never reaches this path.
        assert!(!movement_subtitle_matches(
            "Clair de lune",
            "Flight Facilities - Clair de Lune (Official Video)",
            &uploader,
            &[]
        ));
    }

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn catalogue_prefixes_imply_their_composers_and_op_implies_none() {
        for (title, composer) in [
            ("Cello Suite No. 1 in G Major, BWV 1007: I. Prélude", "bach"),
            (
                "Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro",
                "mozart",
            ),
            ("Eine kleine Nachtmusik, K. 525: I. Allegro", "mozart"),
            (
                "Concerto for Violin in F Minor, RV 297 'L'inverno': I. Allegro non molto",
                "vivaldi",
            ),
            ("Messiah, HWV 56: Hallelujah", "handel"),
            (
                "Piano Sonata in B-flat Major, D. 960: I. Molto moderato",
                "schubert",
            ),
            ("Piano Sonata in C Major, Hob. XVI:50: I. Allegro", "haydn"),
            ("Praeludium in G Minor, BuxWV 149", "buxtehude"),
            (
                "Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194",
                "mendelssohn",
            ),
        ] {
            assert_eq!(
                implied_composer(title).map(|c| c.id),
                Some(composer),
                "{title}"
            );
        }
        assert!(implied_composer("Violin Concerto in D major, Op. 35: III. Finale").is_none());
        assert!(implied_composer("Symphony No. 9 in D 960 style").is_none());
        assert!(implied_composer("Mixed BWV 1007 and K. 525").is_none());
        let numbers =
            catalogue_numbers("The Well-Tempered Clavier, Book 1: Prelude No. 1, BWV 846/1");
        assert_eq!(numbers.len(), 1);
        assert_eq!(numbers[0].key(), "bwv 846");
        assert_eq!(numbers[0].sub.as_deref(), Some("1"));
        assert_eq!(
            catalogue_numbers("Book 1, BWV 846-869: Fuga 21")[0].key(),
            "bwv 846-869"
        );
    }

    #[test]
    fn musicbrainz_classical_captions_match_their_live_uploads() {
        let equivalent = |requested: &str, observed: &str, credits: &[&str]| {
            classical_titles_equivalent(requested, observed, &names(credits), &[])
        };
        // Parent-work annotation on one side only.
        assert!(equivalent(
            "Debussy: Clair de Lune",
            "Clair de Lune (From Suite Bergamasque)",
            &["Earl Wild"]
        ));
        assert!(equivalent(
            "Debussy: Clair de Lune (from Suite bergamasque)",
            "Clair de Lune (From Suite Bergamasque)",
            &["Earl Wild"]
        ));
        assert!(!equivalent(
            "Debussy: Clair de Lune",
            "Passepied (From Suite Bergamasque)",
            &["Earl Wild"]
        ));
        assert!(!equivalent(
            "Mascagni: Intermezzo (From Cavalleria rusticana)",
            "Intermezzo (From Manon Lescaut)",
            &["Berliner Philharmoniker"]
        ));
        assert!(!equivalent(
            "Clair de Lune",
            "Clair de Lune (From Suite Bergamasque)",
            &["Earl Wild"]
        ));
        // A movement numeral without the catalogue number the upload adds.
        let mozart = ["Academy of St Martin in the Fields", "Sir Neville Marriner"];
        assert!(equivalent(
            "Mozart: Eine Kleine Nachtmusik (I)",
            "Mozart: Eine kleine Nachtmusik, K. 525: I. Allegro",
            &mozart
        ));
        assert!(equivalent(
            "Mozart: Eine Kleine Nachtmusik (I)",
            "Eine kleine Nachtmusik, K. 525: I. Allegro",
            &mozart
        ));
        assert!(equivalent(
            "Mozart: Eine kleine Nachtmusik: I. Allegro",
            "Eine kleine Nachtmusik, K. 525: I. Allegro",
            &mozart
        ));
        for wrong in [
            "Mozart: Eine kleine Nachtmusik, K. 525: II. Romance. Andante",
            "Mozart: Eine kleine Nachtmusik, K. 525: IV. Rondo. Allegro",
            "Mozart: Eine kleine Nachtmusik, K. 525: I. Allegro (Arr. for Guitar)",
            "Mozart: Divertimento in D, K. 136: I. Allegro",
            "Mozart: Eine kleine Nachtmusik, K. 525",
        ] {
            assert!(
                !equivalent("Mozart: Eine Kleine Nachtmusik (I)", wrong, &mozart),
                "{wrong}"
            );
        }
        // The catalogue fixes the composer: another composer's prefix is not it.
        assert!(!equivalent(
            "Haydn: Eine Kleine Nachtmusik (I)",
            "Eine kleine Nachtmusik, K. 525: I. Allegro",
            &mozart
        ));
        assert!(!equivalent(
            "Eine Kleine Nachtmusik (I)",
            "Eine kleine Nachtmusik, K. 525: I. Allegro",
            &mozart
        ));
        // Oratorio number captions.
        let handel = ["John Butt", "Dunedin Consort"];
        assert!(equivalent(
            "Handel: Messiah: Hallelujah",
            "Messiah, Pt. 2: 45. Chorus \"Hallelujah\"",
            &handel
        ));
        assert!(equivalent(
            "Handel: Messiah: Hallelujah",
            "Messiah, Part II: No. 44 Chorus \"Hallelujah\"",
            &handel
        ));
        for wrong in [
            "Messiah, Pt. 2: 41. Soli and Chorus \"How Beautiful Are the Feet\"",
            "Messiah, Pt. 1: 2. Recit \"Comfort Ye\"",
            "Judas Maccabaeus, Pt. 3: 58. Chorus \"Hallelujah\"",
        ] {
            assert!(
                !equivalent("Handel: Messiah: Hallelujah", wrong, &handel),
                "{wrong}"
            );
        }
    }

    #[test]
    fn composer_credits_accept_spellings_but_not_relatives() {
        let bach = implied_composer("BWV 1007").unwrap();
        for credit in [
            "Johann Sebastian Bach",
            "J.S. Bach",
            "JS Bach",
            "Bach",
            "Bach, J.S.",
            "Bach, Johann Sebastian",
        ] {
            assert!(composer_credit_matches(bach, credit), "{credit}");
        }
        for credit in [
            "Carl Philipp Emanuel Bach",
            "C.P.E. Bach",
            "W.F. Bach",
            "Johann Christian Bach",
            "Yo-Yo Ma",
            "Bachman",
        ] {
            assert!(!composer_credit_matches(bach, credit), "{credit}");
        }
        let handel = implied_composer("HWV 56").unwrap();
        assert!(composer_credit_matches(handel, "Georg Friedrich Händel"));
        assert!(composer_credit_matches(handel, "G.F. Handel"));
        assert!(catalogue_composer_credit(
            "Symphony No. 41, K. 551",
            "W. A. Mozart"
        ));
        assert!(!catalogue_composer_credit(
            "Symphony No. 41, K. 551",
            "Leopold Mozart"
        ));
    }

    #[test]
    fn composer_split_keeps_performers_and_refuses_composer_only_requests() {
        let title = "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude";
        let requested = names(&["Johann Sebastian Bach", "Yo-Yo Ma"]);
        assert_eq!(
            split_catalogue_composer_credits(title, &requested, &names(&["Yo-Yo Ma"])),
            Some((names(&["Yo-Yo Ma"]), names(&["Yo-Yo Ma"])))
        );
        assert_eq!(
            split_catalogue_composer_credits(
                title,
                &requested,
                &names(&["J.S. Bach", "Mischa Maisky"])
            ),
            Some((names(&["Yo-Yo Ma"]), names(&["Mischa Maisky"])))
        );
        assert_eq!(
            split_catalogue_composer_credits(
                title,
                &names(&["Johann Sebastian Bach"]),
                &names(&["Yo-Yo Ma"])
            ),
            None
        );
        assert_eq!(
            split_catalogue_composer_credits(title, &requested, &names(&["Johann Sebastian Bach"])),
            None
        );
        // Without a catalogue number the composer must be recognisable.
        assert_eq!(
            split_catalogue_composer_credits(
                "Cello Sonata, Op. 72",
                &names(&["Yo-Yo Ma", "Kathryn Stott"]),
                &names(&["Kathryn Stott"])
            ),
            None
        );
    }

    #[test]
    fn catalogue_captions_ignore_composer_prefix_sub_numbers_and_numeral_formats() {
        let requested = "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1";
        for observed in [
            "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1",
            "Bach: The Well-Tempered Clavier, Book I: Prelude No.1 in C Major, BWV 846/1",
            "J.S. Bach - The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846",
            "Bach, JS: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C major, BWV 846/1",
        ] {
            assert!(
                classical_catalogue_titles_equivalent(requested, observed),
                "{observed}"
            );
            assert!(
                classical_catalogue_titles_equivalent(observed, requested),
                "{observed}"
            );
        }
        let suite = "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude";
        for observed in [
            "Bach: Cello Suite No. 1 in G Major, BWV 1007: 1. Prelude",
            "Cello Suite No. 1 in G Major, BWV 1007 - [1] Prélude",
            "Cello Suite No. 1 in G Major, BWV 1007: Prélude",
        ] {
            assert!(
                classical_catalogue_titles_equivalent(suite, observed),
                "{observed}"
            );
        }
        assert!(classical_catalogue_titles_equivalent(
            "Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro",
            "Mozart: Symphony No. 41 in C Major, K. 551 \"Jupiter\": IV. Molto allegro",
        ));
        assert!(classical_catalogue_titles_equivalent(
            "Concerto for Violin in G Minor, RV 315 'L'estate': III. Presto",
            "Vivaldi: Concerto for Violin in G minor, RV 315: III. Presto",
        ));
    }

    #[test]
    fn catalogue_captions_still_reject_other_works_movements_and_versions() {
        let requested = "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1";
        for observed in [
            "J.S. Bach: The Well-Tempered Clavier, Book 1: Fugue No. 1 in C Major, BWV 846/2",
            "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/2",
            "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 2 in C Minor, BWV 847/1",
            "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1 (Live)",
            "C.P.E. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1",
            "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, Op. 846",
            "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major",
        ] {
            assert!(!classical_catalogue_titles_equivalent(requested, observed), "{observed}");
        }
        let suite = "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude";
        for observed in [
            "Cello Suite No. 1 in G Major, BWV 1007: II. Allemande",
            "Cello Suite No. 1 in G Major, BWV 1007: II. Prélude",
            "Cello Suite No. 2 in D Minor, BWV 1008: I. Prélude",
            "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude (arr. for guitar)",
            "Cello Suite No. 1 in G Major, BWV 1007",
        ] {
            assert!(
                !classical_catalogue_titles_equivalent(suite, observed),
                "{observed}"
            );
        }
        assert!(!classical_catalogue_titles_equivalent(
            "Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro",
            "Symphony No. 41 in C Major, K. 551: III. Menuetto. Allegretto",
        ));
        assert!(!classical_catalogue_titles_equivalent(
            "Symphony No. 40 in G Minor, K. 550: I. Molto allegro",
            "Symphony No. 41 in C Major, K. 551: I. Molto allegro",
        ));
    }

    #[test]
    fn retest_captions_for_correct_recordings_are_equivalent() {
        // Spotify request titles and the YouTube captions of the same
        // recordings that were rejected with titleConflict.
        assert!(classical_catalogue_titles_equivalent(
            "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1",
            "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1",
        ));
        let brandenburg = "Brandenburg Concerto No. 5 in D, BWV 1050: 1. Allegro";
        assert!(classical_catalogue_titles_equivalent(
            brandenburg,
            "J.S. Bach: Brandenburg Concerto No. 5 in D, BWV 1050: 1. Allegro",
        ));
        for wrong in [
            "J.S. Bach: Brandenburg Concerto No. 5 in D, BWV 1050: 3. Allegro",
            "J.S. Bach: Brandenburg Concerto No. 5 in D Major, BWV 1050a: 1. Allegro",
            "J.S. Bach: Brandenburg Concerto No. 5 in D major, BWV 1050 - 1. Allegro (Synthesized)",
            "Johann Sebastian Bach: Brandenburg Concerto No. 5 in D major, BWV 1050: iii. Allegro",
            "Brandenburg Concerto No. 2 in F major, BWV 1047 - Allegro moderato",
        ] {
            assert!(
                !classical_catalogue_titles_equivalent(brandenburg, wrong),
                "{wrong}"
            );
        }

        let ottensamer = names(&["Andreas Ottensamer"]);
        let observed = "Mendelssohn: Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 \"The Joyous Peasant\"...";
        for requested in [
            "Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 'The Joyous Peasant' (Arr. Ottensamer for Clarinet & Strings)",
            "Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 \"The Joyous Peasant\" (Arr. Ottensamer for Clarinet & Strings)",
        ] {
            assert!(
                classical_catalogue_titles_equivalent_with_credits(requested, observed, &ottensamer),
                "{requested}"
            );
            // Without the arranger's credit the omitted arrangement stays unproven.
            assert!(!classical_catalogue_titles_equivalent(requested, observed));
            assert!(!classical_catalogue_titles_equivalent_with_credits(
                requested,
                observed,
                &names(&["Daniel Barenboim"])
            ));
            for wrong in [
                "Mendelssohn: Lieder ohne Worte VIII, Op. 102: IV. Andante (Arr. Ottensamer for Clarinet & Strings)",
                "Mendelssohn: Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 (Arr. Smith for Piano Trio)",
                "Mendelssohn: Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U195 \"The Joyous Peasant\"",
                "Mendelssohn: Lieder ohne Worte VII, Op. 85: V. Allegro vivace, MWV U194 \"The Joyous Peasant\"",
            ] {
                assert!(
                    !classical_catalogue_titles_equivalent_with_credits(requested, wrong, &ottensamer),
                    "{wrong}"
                );
            }
            // The same arrangement on both sides needs no credit.
            assert!(classical_catalogue_titles_equivalent(
                requested,
                "Mendelssohn: Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 (Arr. Ottensamer for Clarinet & Strings)",
            ));
        }
    }

    #[test]
    fn cross_composer_caption_table() {
        // (requested, observed, requested credits, observed credits, equivalent)
        let table: &[(&str, &str, &[&str], &[&str], bool)] = &[
            // Bach
            ("Brandenburg Concerto No. 3 in G Major, BWV 1048: I. Allegro", "Bach: Brandenburgisches Konzert Nr. 3 G-Dur, BWV 1048: 1. Allegro", &["Johann Sebastian Bach", "Trevor Pinnock"], &[], true),
            ("Brandenburg Concerto No. 3 in G Major, BWV 1048: I. Allegro", "Bach: Brandenburgisches Konzert Nr. 3 G-Dur, BWV 1048: 3. Allegro", &["Johann Sebastian Bach"], &[], false),
            ("Minuet in G Major, BWV Anh. 114", "J.S. Bach: Minuet in G Major, BWV Anh. 114", &["Johann Sebastian Bach"], &[], true),
            ("Minuet in G Major, BWV Anh. 114", "J.S. Bach: Minuet in G Major, BWV 114", &["Johann Sebastian Bach"], &[], false),
            ("Goldberg Variations, BWV 988: Aria", "Bach: Goldberg Variations, BWV 988 - Aria", &["Johann Sebastian Bach", "Glenn Gould"], &[], true),
            ("Goldberg Variations, BWV 988: Aria", "Goldberg Variations, BWV 988: Aria da capo", &["Johann Sebastian Bach"], &[], false),
            // Mozart
            ("Piano Sonata No. 11 in A Major, K. 331: III. Alla turca. Allegretto", "Mozart: Klaviersonate Nr. 11 A-Dur, KV 331: III. Alla turca. Allegretto", &["Wolfgang Amadeus Mozart"], &[], true),
            ("Piano Sonata No. 11 in A Major, K. 331: III. Alla turca. Allegretto", "Mozart: Piano Sonata No. 11 in A Major, K. 331: I. Andante grazioso", &["Wolfgang Amadeus Mozart"], &[], false),
            ("Requiem in D Minor, K. 626: III. Sequentia: Dies irae", "W.A. Mozart - Requiem in D minor, K. 626: 3. Sequentia: Dies irae", &[], &[], true),
            // Beethoven (Op., WoO)
            ("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio", "Beethoven: Symphony No. 5 in C Minor, Op. 67 - I. Allegro con brio", &["Ludwig van Beethoven", "Carlos Kleiber"], &[], true),
            ("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio", "L. van Beethoven: Symphony No. 5 in C Minor, Op. 67: 1. Allegro con brio", &["Ludwig van Beethoven"], &[], true),
            ("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio", "Beethoven: Symphony No. 7 in A Major, Op. 92: I. Poco sostenuto", &["Ludwig van Beethoven"], &[], false),
            ("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio", "Beethoven: Symphony No. 5 in C Minor, Op. 67: II. Andante con moto", &["Ludwig van Beethoven"], &[], false),
            ("Für Elise, WoO 59", "Beethoven: Für Elise, WoO 59", &["Ludwig van Beethoven", "Lang Lang"], &[], true),
            ("Für Elise, WoO 59", "Beethoven: Für Elise, WoO 59 (Live)", &["Ludwig van Beethoven"], &[], false),
            // Chopin
            ("Nocturne in E-Flat Major, Op. 9 No. 2", "Chopin: Nocturne in E-Flat Major, Op. 9 No. 2", &["Frédéric Chopin", "Arthur Rubinstein"], &[], true),
            ("Nocturne in E-Flat Major, Op. 9 No. 2", "Chopin: Nocturne in E-Flat Major, Op. 9 Nr. 2", &["Frédéric Chopin"], &[], true),
            ("Nocturne in E-Flat Major, Op. 9 No. 2", "Chopin: Nocturne in B Major, Op. 9 No. 3", &["Frédéric Chopin"], &[], false),
            // Debussy (no catalogue; L. numbers)
            ("Suite bergamasque, L. 75: III. Clair de lune", "Debussy: Suite bergamasque, L. 75: 3. Clair de lune", &["Claude Debussy", "Alexis Weissenberg"], &[], true),
            ("Suite bergamasque, L. 75: III. Clair de lune", "Debussy: Suite bergamasque, L. 75: IV. Passepied", &["Claude Debussy"], &[], false),
            ("Clair de lune", "Debussy: Clair de lune", &["Claude Debussy", "Isao Tomita"], &[], true),
            ("Clair de lune", "Debussy: Clair de lune (Arr. for Harp)", &["Claude Debussy"], &[], false),
            // Stravinsky / Holst / Tchaikovsky: suites and parts
            ("The Rite of Spring: Part I: The Adoration of the Earth: Introduction", "Stravinsky: The Rite of Spring: Part I: The Adoration of the Earth: Introduction", &["Igor Stravinsky", "Columbia Symphony Orchestra"], &[], true),
            ("The Planets, Op. 32: IV. Jupiter, the Bringer of Jollity", "Holst: The Planets, Op. 32 - 4. Jupiter, the Bringer of Jollity", &["Gustav Holst", "The London Symphony Orchestra", "André Previn"], &[], true),
            ("The Planets, Op. 32: IV. Jupiter, the Bringer of Jollity", "Holst: The Planets, Op. 32: I. Mars, the Bringer of War", &["Gustav Holst"], &[], false),
            ("The Planets: Jupiter", "Holst - The Planets: Jupiter", &["Gustav Holst", "London Symphony Orchestra"], &[], true),
            ("The Planets: Jupiter", "The Planets: Saturn", &["Gustav Holst"], &[], false),
            ("The Nutcracker, Op. 71: No. 14c Pas de deux: Variation II (Dance of the Sugar-Plum Fairy)", "Tchaikovsky: The Nutcracker, Op. 71: No. 14c Pas de deux: Variation II (Dance of the Sugar-Plum Fairy)", &["Pyotr Ilyich Tchaikovsky"], &[], true),
            ("Swan Lake, Op. 20, Act II: No. 10, Scene. Moderato", "Tchaikovsky: Swan Lake, Op. 20, Act II: No. 13, Dances of the Swans", &["Pyotr Ilyich Tchaikovsky"], &[], false),
            // Mendelssohn, Vivaldi (Italian/English), Haydn, Schubert, Handel
            ("Violin Concerto in E Minor, Op. 64: I. Allegro molto appassionato", "Mendelssohn: Violin Concerto in E Minor, Op. 64, MWV O14: I. Allegro molto appassionato", &["Felix Mendelssohn", "Hilary Hahn"], &[], true),
            ("Violin Concerto in E Minor, Op. 64: I. Allegro molto appassionato", "Mendelssohn: Violin Concerto in E Minor, Op. 64, MWV O14: I. Allegro molto appassionato", &["Hilary Hahn"], &[], false),
            ("Violin Concerto in E Minor, Op. 64, MWV O14: I. Allegro molto appassionato", "Mendelssohn: Violin Concerto in E Minor, Op. 64, MWV O15: I. Allegro molto appassionato", &["Felix Mendelssohn"], &[], false),
            ("Violin Concerto in E Minor, Op. 64: I. Allegro molto appassionato", "Mendelssohn: Violin Concerto in E Minor, Op. 64, MWV O14: II. Andante", &["Felix Mendelssohn"], &[], false),
            ("The Four Seasons, Violin Concerto No. 1 in E Major, RV 269 \"Spring\": I. Allegro", "Vivaldi: Le quattro stagioni, Concerto No. 1 in Mi maggiore, RV 269 \"La primavera\": I. Allegro", &["Antonio Vivaldi"], &[], true),
            ("The Four Seasons, Violin Concerto No. 1 in E Major, RV 269 \"Spring\": I. Allegro", "Vivaldi: Le quattro stagioni, Concerto No. 2 in Sol minore, RV 315 \"L'estate\": I. Allegro non molto", &["Antonio Vivaldi"], &[], false),
            ("The Four Seasons, Violin Concerto No. 1 in E Major, RV 269 \"Spring\": I. Allegro", "Vivaldi: Le quattro stagioni, RV 269: II. Largo", &["Antonio Vivaldi"], &[], false),
            ("Trumpet Concerto in E-Flat Major, Hob. VIIe:1: III. Allegro", "Haydn: Trumpet Concerto in E-Flat Major, Hob.VIIe:1 - 3. Allegro", &["Joseph Haydn"], &[], true),
            ("Piano Sonata No. 21 in B-Flat Major, D. 960: I. Molto moderato", "Schubert: Klaviersonate Nr. 21 B-Dur, D 960: I. Molto moderato", &["Franz Schubert"], &[], true),
            // German B = B-flat, H = B; a conflicting key rejects even with the same D. number.
            ("Piano Sonata No. 21 in B Major, D. 960: I. Molto moderato", "Schubert: Klaviersonate Nr. 21 B-Dur, D 960: I. Molto moderato", &["Franz Schubert"], &[], false),
            ("Piano Sonata No. 21 in B Major, D. 960: I. Molto moderato", "Schubert: Klaviersonate Nr. 21 H-Dur, D 960: I. Molto moderato", &["Franz Schubert"], &[], true),
            ("Piano Sonata No. 21 in B-Flat Major, D. 960: I. Molto moderato", "Schubert: Klaviersonate Nr. 21 b-moll, D 960: I. Molto moderato", &["Franz Schubert"], &[], false),
            ("Symphony No. 40 in G Minor, K. 550: I. Molto allegro", "Mozart: Sinfonie Nr. 40 g-Moll, KV 550: I. Molto allegro", &["Wolfgang Amadeus Mozart"], &[], true),
            ("Symphony No. 40 in G Minor, K. 550: I. Molto allegro", "Mozart: Sinfonie Nr. 40 G-Dur, KV 550: I. Molto allegro", &["Wolfgang Amadeus Mozart"], &[], false),
            ("Piano Concerto No. 5 in E-Flat Major, Op. 73: II. Adagio un poco mosso", "Beethoven: Klavierkonzert Nr. 5 Es-Dur, Op. 73: II. Adagio un poco mosso", &["Ludwig van Beethoven"], &[], true),
            ("Piano Concerto No. 5 in E-Flat Major, Op. 73: II. Adagio un poco mosso", "Beethoven: Klavierkonzert Nr. 5 E-Dur, Op. 73: II. Adagio un poco mosso", &["Ludwig van Beethoven"], &[], false),
            ("Messiah, HWV 56: Hallelujah", "Handel: Messiah, HWV 56: Hallelujah", &["George Frideric Handel"], &[], true),
            ("Messiah, HWV 56: Hallelujah", "Handel: Messiah, HWV 56: Hallelujah (Live)", &["George Frideric Handel"], &[], false),
            // Arrangement credits
            ("Gymnopédie No. 1 (Arr. for Guitar by John Williams)", "Satie: Gymnopédie No. 1", &["Erik Satie", "John Williams"], &["John Williams"], true),
            ("Gymnopédie No. 1 (Arr. for Guitar by John Williams)", "Satie: Gymnopédie No. 1", &["Erik Satie", "John Williams"], &["Someone Else"], false),
            ("Gymnopédie No. 1", "Satie: Gymnopédie No. 1 (Arr. for Guitar by John Williams)", &["Erik Satie"], &[], false),
            // Not a composer prefix: an unrelated caption prefix does not strip.
            ("Clair de lune", "Lofi Beats: Clair de lune", &["Claude Debussy"], &[], false),
        ];
        for (requested, observed, requested_credits, observed_credits, expected) in table {
            assert_eq!(
                classical_titles_equivalent(
                    requested,
                    observed,
                    &names(requested_credits),
                    &names(observed_credits)
                ),
                *expected,
                "{requested} | {observed}"
            );
        }
    }

    #[test]
    fn plain_caption_rules_apply_only_to_classical_requests() {
        let equivalent = |requested: &str, observed: &str, credits: &[&str], declared: &[&str]| {
            classical_titles_equivalent_with_composers(
                requested,
                observed,
                &names(credits),
                &names(declared),
                &[],
            )
        };
        // Pop requests: stripping the artist's own name must not enable the
        // canonical-token equivalence ("in" dropped, numerals folded).
        assert!(!equivalent(
            "In My Life",
            "The Beatles - My Life",
            &["The Beatles"],
            &[]
        ));
        assert!(!equivalent(
            "One",
            "Daft Punk - One More Time",
            &["Daft Punk"],
            &[]
        ));
        assert!(!equivalent(
            "2 Become 1",
            "Spice Girls - Two Become One",
            &["Spice Girls"],
            &[]
        ));
        assert!(!equivalent(
            "Love and Theft",
            "Bob Dylan - Love Theft",
            &["Bob Dylan"],
            &[]
        ));
        assert!(!equivalent(
            "Symphony No 9",
            "Big Thief - Symphony 9",
            &["Big Thief"],
            &[]
        ));
        assert!(!equivalent(
            "Track II",
            "Someone: Track 2",
            &["Someone"],
            &[]
        ));
        // An observed known-composer prefix the request does not credit is
        // not evidence that the request is classical.
        assert!(!equivalent(
            "In My Life",
            "Bach: My Life",
            &["The Beatles"],
            &[]
        ));
        // Classical requests keep the rules: a credited known composer, a
        // declared composer, the request's own composer prefix, or numbered
        // movements on both sides.
        assert!(equivalent(
            "Clair de lune",
            "Debussy: Clair de lune",
            &["Claude Debussy", "Isao Tomita"],
            &[]
        ));
        assert!(equivalent(
            "Spiegel im Spiegel",
            "Pärt: Spiegel im Spiegel",
            &["Tasmin Little", "Arvo Pärt"],
            &["Arvo Pärt"]
        ));
        assert!(!equivalent(
            "Spiegel im Spiegel",
            "Pärt: Spiegel im Spiegel",
            &["Tasmin Little", "Arvo Pärt"],
            &[]
        ));
        assert!(equivalent(
            "Debussy: Clair de lune",
            "Clair de lune",
            &["Earl Wild"],
            &[]
        ));
        assert!(equivalent(
            "Sonata in A: I. Allegro",
            "Sonata in A - 1. Allegro",
            &["Someone"],
            &[]
        ));
        // A classical request still rejects different works.
        assert!(!equivalent(
            "Clair de lune",
            "Debussy: Rêverie",
            &["Claude Debussy"],
            &[]
        ));
    }

    #[test]
    fn cross_composer_credit_split_table() {
        // (title, observed caption, requested credits, observed names, declared composers, expected)
        let table: &[(
            &str,
            &str,
            &[&str],
            &[&str],
            &[&str],
            Option<(&[&str], &[&str])>,
        )] = &[
            (
                "The Planets, Op. 32: IV. Jupiter",
                "",
                &[
                    "Gustav Holst",
                    "The London Symphony Orchestra",
                    "André Previn",
                ],
                &["London Symphony Orchestra", "André Previn"],
                &[],
                Some((
                    &["The London Symphony Orchestra", "André Previn"],
                    &["The London Symphony Orchestra", "André Previn"],
                )),
            ),
            (
                "Clair de lune",
                "",
                &["Claude Debussy", "Isao Tomita"],
                &["Isao Tomita"],
                &[],
                Some((&["Isao Tomita"], &["Isao Tomita"])),
            ),
            (
                "Nocturne in E-Flat Major, Op. 9 No. 2",
                "Chopin: Nocturne…",
                &["Frédéric Chopin", "Arthur Rubinstein"],
                &["Chopin", "Arthur Rubinstein"],
                &[],
                Some((&["Arthur Rubinstein"], &["Arthur Rubinstein"])),
            ),
            // An obscure composer is recognised from the observed "Name:" prefix when credited first.
            (
                "Spiegel im Spiegel",
                "Pärt: Spiegel im Spiegel",
                &["Arvo Pärt", "Tasmin Little"],
                &["Tasmin Little"],
                &[],
                Some((&["Tasmin Little"], &["Tasmin Little"])),
            ),
            // …or from a server's declared composer tags at any position.
            (
                "Spiegel im Spiegel",
                "",
                &["Tasmin Little", "Arvo Pärt"],
                &["Tasmin Little"],
                &["Arvo Pärt"],
                Some((&["Tasmin Little"], &["Tasmin Little"])),
            ),
            // A conductor-composer credited after the orchestra stays a performer.
            (
                "Brandenburg Concerto No. 5 in D, BWV 1050: 1. Allegro",
                "",
                &[
                    "Johann Sebastian Bach",
                    "English Chamber Orchestra",
                    "Benjamin Britten",
                ],
                &["English Chamber Orchestra"],
                &[],
                Some((
                    &["English Chamber Orchestra", "Benjamin Britten"],
                    &["English Chamber Orchestra"],
                )),
            ),
            // A performer named in a dash prefix is not taken for a composer.
            (
                "Prelude in C Major",
                "Lang Lang – Bach: Prelude",
                &["Lang Lang", "Berliner Philharmoniker"],
                &["Lang Lang"],
                &[],
                None,
            ),
            // Composer-only or performer-only requests keep the ordinary comparison.
            (
                "Clair de lune",
                "",
                &["Claude Debussy"],
                &["Isao Tomita"],
                &[],
                None,
            ),
            (
                "Clair de lune",
                "",
                &["Isao Tomita", "Someone"],
                &["Isao Tomita"],
                &[],
                None,
            ),
            (
                "Clair de lune",
                "",
                &["Claude Debussy", "Isao Tomita"],
                &["Debussy"],
                &[],
                None,
            ),
        ];
        for (title, observed_title, requested, observed, declared, expected) in table {
            let expected = expected.map(|(a, b)| (names(a), names(b)));
            assert_eq!(
                split_classical_composer_credits(
                    title,
                    observed_title,
                    &names(requested),
                    &names(observed),
                    &names(declared)
                ),
                expected,
                "{title} {requested:?}"
            );
        }
    }

    #[test]
    fn numbered_movements_cover_more_work_types_ordinals_tempo_text_and_german() {
        for (requested, observed) in [
            (
                "Suite for Cello Solo No. 1 in G Major, BWV 1007: I. Prélude",
                "Bach: Suite for Cello Solo No. 1 in G major, BWV 1007 - 1. Prelude",
            ),
            (
                "Partita No. 2 in D Minor, BWV 1004: V. Ciaccona",
                "Partita No.2 in D minor, BWV 1004: 5. Ciaccona",
            ),
            (
                "Violin Sonata No. 1 in G Minor, BWV 1001: II. Fuga, Allegro",
                "Violin Sonata No. 1 in G minor, BWV 1001 – 2. Fuga / Allegro",
            ),
            (
                "Unaccompanied Cello Suite No. 6 in D Major, BWV 1012: V. Gavotte I & II",
                "Unaccompanied Cello Suite No. 6 in D Major, BWV 1012: 5. Gavotte I & II",
            ),
            (
                "Symphonie Nr. 40 in g-moll KV 550: I. Molto allegro",
                "Symphony No. 40 in G Minor, K. 550: I. Molto allegro",
            ),
            (
                "Konzert Nr. 5 in Es-dur, Op. 73: II. Adagio un poco mosso",
                "Concerto No. 5 in E-flat Major, Op. 73: II. Adagio un poco mosso",
            ),
            (
                "Streichquartett Nr. 14 in d-moll, D. 810: II. Andante con moto",
                "String Quartet No. 14 in D Minor, D. 810: II. Andante con moto",
            ),
            (
                "Mass in B Minor, BWV 232: XIX. Et resurrexit",
                "Mass in B minor, BWV 232: 19. Et resurrexit",
            ),
            (
                "Goldberg Variations, BWV 988: XVI. Variatio 15",
                "Goldberg Variations, BWV 988 - 16. Variatio",
            ),
        ] {
            if requested.contains("Variatio 15") {
                // Different movement names stay different.
                assert!(!classical_catalogue_titles_equivalent(requested, observed));
                continue;
            }
            assert!(
                NumberedMovement::parse(requested).is_some(),
                "parse {requested}"
            );
            assert!(
                classical_catalogue_titles_equivalent(requested, observed),
                "{requested} | {observed}"
            );
        }
        assert_eq!(ordinal_value("XX"), Some(20));
        assert_eq!(ordinal_value("XXI"), None);
        let german =
            NumberedMovement::parse("Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro")
                .unwrap();
        assert_eq!(german.work, "symphony");
        assert_eq!(german.number, Some(41));
        assert_eq!(german.catalogue_prefix, "k");
        assert_eq!(german.ordinal, 4);
        assert_eq!(german.key, Some(('C', Accidental::Natural, Mode::Major)));
        let b_flat =
            NumberedMovement::parse("Klaviersonate Nr. 21 in B-dur, D. 960: I. Molto moderato")
                .unwrap();
        assert_eq!(b_flat.key, Some(('B', Accidental::Flat, Mode::Major)));
        assert!(!classical_catalogue_titles_equivalent(
            "Klaviersonate Nr. 21 in B-dur, D. 960: I. Molto moderato",
            "Piano Sonata No. 21 in B Major, D. 960: I. Molto moderato",
        ));
    }
}

#[cfg(test)]
mod bwv_movement_title_tests {
    use super::*;
    const REQUEST: &str = "J.S. Bach: Brandenburg Concerto No.3 in G, BWV 1048 - 1. (Allegro)";
    const OBSERVED: &str =
        "J.S. Bach: Brandenburg Concerto No. 3 in G Major, BWV 1048: I. [Allegro]";

    #[test]
    fn drops_only_a_work_repeated_word_for_word() {
        assert_eq!(
            without_repeated_work("Symphony No. 5 in C Minor, Op. 67 : Beethoven: Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio"),
            Some("Beethoven: Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio")
        );
        for title in [
            "Beethoven: Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio",
            "Symphony No. 6 : Beethoven: Symphony No. 5: I. Allegro con brio",
            "Symphony No. 5 : Beethoven: Symphony No. 5",
            "Symphony No. 5 : Symphony No. 5: I. Allegro con brio",
            "Song : Remix: Other",
        ] {
            assert_eq!(without_repeated_work(title), None, "{title}");
        }
    }

    #[test]
    fn normalizes_only_caption_format_of_the_same_numbered_bwv_movement() {
        assert!(bwv_movement_titles_equivalent(REQUEST, OBSERVED));
        assert!(bwv_movement_titles_equivalent(OBSERVED, REQUEST));
        let without_composer = OBSERVED.strip_prefix("J.S. Bach: ").unwrap();
        assert!(!bwv_movement_titles_equivalent(REQUEST, without_composer));
        assert!(bwv_catalog_movement_titles_equivalent(
            REQUEST,
            without_composer
        ));
        assert!(bwv_composer_credit_matches(
            OBSERVED,
            "Johann Sebastian Bach"
        ));
        assert!(!bwv_composer_credit_matches(
            OBSERVED,
            "Carl Philipp Emanuel Bach"
        ));
        assert!(bwv_movement_titles_equivalent(
            "Violin Concerto No. 1 in A Minor, BWV 1041 – 2. (Andante)",
            "Violin Concerto No.1 in A minor, BWV 1041: II. Andante",
        ));
        assert!(bwv_movement_titles_equivalent(
            "Concerto No. 1 in B-flat, BWV 1051: I. Allegro",
            "Concerto No.1 in B♭ Major, BWV 1051 – 1. [Allegro]",
        ));
    }

    #[test]
    fn preserves_work_key_movement_and_performance_discriminators() {
        for (from, to) in [
            ("G Major", "G Minor"),
            ("G Major", "g"),
            ("G Major", "E Minor"),
            ("G Major", "G-sharp Major"),
            ("No. 3", "No. 4"),
            ("BWV 1048", "BWV 1049"),
            ("BWV 1048", "Op. 1048"),
            ("BWV 1048", "BWV 1048a"),
            ("Brandenburg Concerto", "Violin Concerto"),
            ("I. [Allegro]", "II. [Allegro]"),
            ("I. [Allegro]", "I. [Adagio]"),
            ("[Allegro]", "[Allegro] (Live)"),
            ("[Allegro]", "[Allegro] (2010 Remaster)"),
            ("[Allegro]", "[Allegro] – 2010"),
            ("[Allegro]", "[Allegro (arr. Smith)]"),
            ("[Allegro]", "[Allegro)"),
            ("J.S. Bach", "C.P.E. Bach"),
        ] {
            let changed = OBSERVED.replace(from, to);
            assert_ne!(changed, OBSERVED);
            assert!(
                !bwv_movement_titles_equivalent(REQUEST, &changed),
                "{changed}"
            );
        }
    }
}
