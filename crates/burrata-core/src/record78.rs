//! Catalogue fields of one transferred 78 rpm side (the Great 78 Project's
//! George Blood records), from the public item metadata alone. Nothing is
//! guessed: a field the metadata does not state stays empty.

/// The item metadata as archive.org's search returns it.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecordMetadata<'a> {
    pub identifier: &'a str,
    pub title: &'a str,
    pub creators: &'a [&'a str],
    pub description: &'a str,
    pub publisher: &'a str,
    pub year: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordSide {
    pub title: Option<String>,
    pub performer: Option<String>,
    pub composer: Option<String>,
    pub label: Option<String>,
    pub catalogue_number: Option<String>,
    /// The stamper's number: transfers with the same one are the same take.
    pub matrix_number: Option<String>,
    /// `A` or `B`, from the order of the record's two files.
    pub side: Option<char>,
    /// Often the pressing's or the upload's year: show it only with the label.
    pub year: Option<u16>,
}

pub fn record_side(metadata: &RecordMetadata<'_>) -> RecordSide {
    let description = metadata.description;
    // Everything after this is about the transfer, not the record.
    let head = before(description, "Digitized");
    let (performing, writing) = head.split_once("Writer:").unwrap_or((head, ""));
    let performing = performing
        .split_once("Performer:")
        .map_or("", |(_, names)| names);
    let mut performers = named_in(metadata.creators, performing);
    let writers = named_in(metadata.creators, writing);
    if performers.is_empty() {
        performers.extend(
            metadata
                .creators
                .iter()
                .map(|name| name.trim())
                .find(|name| !name.is_empty() && !writers.contains(name)),
        );
    }
    let label = stated(metadata.publisher);
    RecordSide {
        title: stated(unquoted(metadata.title)).map(|title| normal_case(&title, false)),
        performer: joined(&performers),
        composer: joined(&writers),
        catalogue_number: stated(before(after(description, "Catalog number:"), "Other IDs")),
        matrix_number: stated(before(
            after(description, "Matrix number:"),
            "Catalog number:",
        )),
        side: side(metadata.identifier),
        year: metadata
            .year
            .and_then(|year| u16::try_from(year).ok())
            .filter(|year| (1889..=1965).contains(year)),
        label,
    }
}

fn before<'a>(text: &'a str, marker: &str) -> &'a str {
    text.split_once(marker).map_or(text, |(head, _)| head)
}

fn after<'a>(text: &'a str, marker: &str) -> &'a str {
    text.split_once(marker).map_or("", |(_, tail)| tail)
}

fn stated(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let missing = [
        "",
        "none",
        "none listed",
        "none legible",
        "unknown",
        "n/a",
        "not listed",
    ];
    (!missing.contains(&text.to_lowercase().as_str())).then_some(text)
}

/// The creators this part of the description names, in its order. The creator
/// list gives clean names; the description also runs dance names, tempo marks
/// and remarks into them.
fn named_in<'a>(creators: &[&'a str], segment: &str) -> Vec<&'a str> {
    let mut segment = segment.to_lowercase();
    let mut names = creators
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    // Longest first, each taking its words: a leader's name inside the name of
    // their band is not a second credit.
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let mut found = Vec::new();
    for name in names {
        let wanted = name.to_lowercase();
        if let Some(at) = segment.find(&wanted) {
            segment.replace_range(at..at + wanted.len(), &"\0".repeat(wanted.len()));
            found.push((at, name));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, name)| name).collect()
}

fn joined(names: &[&str]) -> Option<String> {
    let mut seen = Vec::new();
    let names = names
        .iter()
        .filter_map(|name| stated(name))
        .map(|name| normal_case(&name, true))
        // Uploaders sometimes list one name twice, once in capitals.
        .filter(|name| {
            let key = name.to_lowercase();
            let first = !seen.contains(&key);
            seen.push(key);
            first
        })
        .collect::<Vec<_>>();
    (!names.is_empty()).then(|| names.join(", "))
}

fn unquoted(title: &str) -> &str {
    let title = title.trim();
    title
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .filter(|inner| !inner.contains('"'))
        .unwrap_or(title)
}

/// Text written all in capitals, in normal case. Anything with a small letter
/// was typed that way on purpose.
fn normal_case(text: &str, name: bool) -> String {
    if text.chars().any(char::is_lowercase) {
        return text.to_owned();
    }
    text.split(' ')
        .enumerate()
        .map(|(index, word)| {
            let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
            if bare.len() > 1 && bare.chars().all(|c| matches!(c, 'I' | 'V' | 'X')) {
                return word.to_owned();
            }
            let lower = word.to_lowercase();
            if name && index > 0 && ["and", "his", "her", "the", "of"].contains(&lower.as_str()) {
                return lower;
            }
            capitalized(&lower)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn capitalized(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut start = true;
    // Letters since the last break: an apostrophe starts a name only after one
    // letter (O'Farrell), not in God's.
    let mut run = 0;
    for c in word.chars() {
        if start && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.push(c);
        }
        if c.is_alphanumeric() {
            start = false;
            run += 1;
        } else {
            start = matches!(c, '(' | '"' | '-' | '/') || (matches!(c, '\'' | '’') && run == 1);
            run = 0;
        }
    }
    out
}

/// The record's files are named `..._gbia<number>a` and `...b`. Other letters
/// belong to sets of several discs.
fn side(identifier: &str) -> Option<char> {
    let (_, tail) = identifier.rsplit_once("_gbia")?;
    let letter = tail.trim_start_matches(|c: char| c.is_ascii_digit());
    match (tail.len() > letter.len(), letter) {
        (true, "a") => Some('A'),
        (true, "b") => Some('B'),
        _ => None,
    }
}

#[cfg(test)]
#[path = "record78_tests.rs"]
mod tests;
