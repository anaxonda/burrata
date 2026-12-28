//! Offline dictionaries for looking up words in lyrics.
//!
//! One file per language, made from Wiktionary data (CC BY-SA 4.0) and published at
//! <https://github.com/anaxonda/bitextual-dictionaries>. Nothing is bundled: a file is
//! downloaded when somebody asks for it and stays in the host's data folder. A file is
//! data from the network, so every length, offset and inflated size is limited, and a
//! damaged file gives an error, never a crash or a large allocation.
//!
//! ```text
//! "BTDICT1\n", index length (u32, little-endian), index (raw deflate, JSON), parts
//! index  {"lang", "parts": [[first word, start, length], ...]}
//! part   raw deflate; lines sorted by the word's UTF-8 bytes:
//!        word TAB kind TAB base TAB meaning US meaning ... [TAB gender]
//!        word TAB #kind TAB TAB name=key:form,form;key:form US ...     its forms
//!        word TAB !kind TAB TAB example [RS translation] US ...        its examples
//! ```
//! A base that ends in "+" says the line also has meanings of its own, after the first.
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

/// Where the files are published; the name of a file is always one of [`LANGUAGES`].
pub const SOURCE: &str = "https://raw.githubusercontent.com/anaxonda/bitextual-dictionaries/main/";

/// Code, English name (also Wiktionary's section name) and download size in bytes.
pub const LANGUAGES: &[(&str, &str, u64)] = &[
    ("grc", "Ancient Greek", 6_864_520),
    ("ar", "Arabic", 8_374_996),
    ("ca", "Catalan", 2_830_469),
    ("zh", "Chinese", 7_261_257),
    ("cs", "Czech", 3_777_223),
    ("da", "Danish", 1_732_265),
    ("nl", "Dutch", 4_004_128),
    ("en", "English", 38_732_230),
    ("fr", "French", 6_198_933),
    ("de", "German", 9_061_449),
    ("el", "Greek", 4_014_109),
    ("he", "Hebrew", 1_989_151),
    ("hi", "Hindi", 1_928_639),
    ("hu", "Hungarian", 9_126_733),
    ("it", "Italian", 10_163_982),
    ("ja", "Japanese", 8_040_904),
    ("ko", "Korean", 4_087_023),
    ("la", "Latin", 13_510_463),
    ("fa", "Persian", 994_193),
    ("pl", "Polish", 9_665_810),
    ("pt", "Portuguese", 6_699_334),
    ("ro", "Romanian", 5_031_149),
    ("ru", "Russian", 11_840_466),
    ("es", "Spanish", 10_616_231),
    ("sv", "Swedish", 5_688_135),
    ("tr", "Turkish", 7_005_831),
    ("uk", "Ukrainian", 4_804_224),
];

const MAGIC: &[u8; 8] = b"BTDICT1\n";
const HEAD: u64 = 12;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_INDEX: u64 = 1024 * 1024;
const MAX_INDEX_INFLATED: u64 = 4 * 1024 * 1024;
const MAX_PART: u64 = 1024 * 1024;
const MAX_PART_INFLATED: u64 = 2 * 1024 * 1024;
const MAX_PARTS: usize = 20_000;
/// Longest word looked up, in bytes; also the longest base word followed.
const MAX_WORD: usize = 200;
const MAX_ENTRIES: usize = 30;
const MAX_SENSES: usize = 30;
const MAX_MEANINGS: usize = 40;
const MAX_TEXT: usize = 2000;
const MAX_EXAMPLES: usize = 6;
const MAX_TABLES: usize = 3;
const MAX_GROUPS: usize = 200;
const MAX_FORMS: usize = 2000;
/// Parts kept while one word is looked up; a form and its base are often close together.
const KEPT_PARTS: usize = 4;
const MAX_DOWNLOADS: usize = 3;

const DAMAGED: &str = "The dictionary file is damaged. Remove it and download it again";

fn damaged<T>(_: T) -> String {
    DAMAGED.into()
}

pub fn language(code: &str) -> Option<&'static (&'static str, &'static str, u64)> {
    LANGUAGES.iter().find(|(known, _, _)| *known == code)
}

// ---- the file

/// Inflates at most `limit` bytes; more is an error, found before it is kept.
fn inflate(data: &[u8], limit: u64) -> Result<String, String> {
    let mut out = Vec::new();
    let read = flate2::read::DeflateDecoder::new(data)
        .take(limit + 1)
        .read_to_end(&mut out)
        .map_err(damaged)?;
    if read as u64 > limit {
        return Err(DAMAGED.into());
    }
    String::from_utf8(out).map_err(damaged)
}

#[derive(Deserialize)]
struct Index {
    lang: String,
    parts: Vec<(String, u64, u64)>,
}

struct Dictionary {
    file: File,
    index: Index,
    /// Where the parts begin.
    base: u64,
    near: Vec<(usize, String)>,
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    kind: String,
    base: Option<String>,
    /// What form of its base word this is.
    forms: Vec<String>,
    /// Meanings of its own.
    meanings: Vec<String>,
    gender: Option<String>,
}

fn cut(text: &str) -> String {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

impl Dictionary {
    fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|_| "The dictionary could not be opened")?;
        let size = file.metadata().map_err(damaged)?.len();
        let mut head = [0; HEAD as usize];
        file.read_exact(&mut head).map_err(damaged)?;
        let length = u64::from(u32::from_le_bytes([head[8], head[9], head[10], head[11]]));
        if &head[..8] != MAGIC
            || size > MAX_FILE
            || length > MAX_INDEX
            || length > size.saturating_sub(HEAD)
        {
            return Err(DAMAGED.into());
        }
        let mut index = vec![0; length as usize];
        file.read_exact(&mut index).map_err(damaged)?;
        let index: Index =
            serde_json::from_str(&inflate(&index, MAX_INDEX_INFLATED)?).map_err(damaged)?;
        let base = HEAD + length;
        let room = size - base;
        let fits = |(_, start, length): &(String, u64, u64)| {
            *length <= MAX_PART && start.checked_add(*length).is_some_and(|end| end <= room)
        };
        if index.parts.is_empty()
            || index.parts.len() > MAX_PARTS
            || !index.parts.iter().all(fits)
            || !index.parts.is_sorted_by(|a, b| a.0 <= b.0)
        {
            return Err(DAMAGED.into());
        }
        Ok(Self {
            file,
            index,
            base,
            near: Vec::new(),
        })
    }

    fn read_part(&mut self, at: usize) -> Result<String, String> {
        let (_, start, length) = self.index.parts[at];
        self.file
            .seek(SeekFrom::Start(self.base + start))
            .map_err(damaged)?;
        let mut data = vec![0; length as usize];
        self.file.read_exact(&mut data).map_err(damaged)?;
        inflate(&data, MAX_PART_INFLATED)
    }

    /// Reads all of it, as a check after a download.
    fn verify(&mut self, code: &str) -> Result<(), String> {
        if self.index.lang != code {
            return Err(DAMAGED.into());
        }
        for at in 0..self.index.parts.len() {
            self.read_part(at)?;
        }
        Ok(())
    }

    /// The part a word would be in.
    fn part(&mut self, word: &str) -> Result<&str, String> {
        let at = self
            .index
            .parts
            .partition_point(|part| part.0.as_str() <= word);
        let Some(at) = at.checked_sub(1) else {
            return Ok("");
        };
        match self.near.iter().position(|(kept, _)| *kept == at) {
            Some(place) => self.near[..=place].rotate_right(1),
            None => {
                let text = self.read_part(at)?;
                self.near.insert(0, (at, text));
                self.near.truncate(KEPT_PARTS);
            }
        }
        Ok(&self.near[0].1)
    }

    /// What follows the word on each of its lines.
    fn raw(&mut self, word: &str) -> Result<Vec<&str>, String> {
        if word.is_empty() || word.len() > MAX_WORD || word.contains(char::is_control) {
            return Ok(Vec::new());
        }
        Ok(self
            .part(word)?
            .split('\n')
            .filter_map(|line| line.strip_prefix(word)?.strip_prefix('\t'))
            .take(MAX_ENTRIES * 3)
            .collect())
    }

    fn lines(&mut self, word: &str) -> Result<Vec<Line>, String> {
        Ok(self
            .raw(word)?
            .into_iter()
            .filter(|line| !line.starts_with(['#', '!']))
            .take(MAX_ENTRIES)
            .map(|line| {
                let mut fields = line.split('\t').map(|field| field.trim_end_matches('\r'));
                let mut next = || fields.next().unwrap_or_default();
                let (kind, base, texts, gender) = (next(), next(), next(), next());
                let mut texts = texts
                    .split('\x1f')
                    .filter(|text| !text.is_empty())
                    .take(MAX_MEANINGS)
                    .map(cut);
                let (forms, meanings) = if base.is_empty() {
                    (Vec::new(), texts.collect())
                } else if base.ends_with('+') {
                    (texts.next().into_iter().collect(), texts.collect())
                } else {
                    (texts.collect(), Vec::new())
                };
                Line {
                    kind: cut(kind),
                    base: Some(base.strip_suffix('+').unwrap_or(base))
                        .filter(|base| !base.is_empty())
                        .map(str::to_owned),
                    forms,
                    meanings,
                    gender: Some(gender).filter(|text| !text.is_empty()).map(cut),
                }
            })
            .collect())
    }

    /// Meanings of a base word: of this kind when it has any. A base that is itself only a
    /// form ("female equivalent of ...") is followed a few steps.
    fn base_senses(&mut self, base: &str, kind: &str) -> Result<Vec<Sense>, String> {
        let mut word = base.to_owned();
        for _ in 0..3 {
            let lines = self.lines(&word)?;
            let next = lines
                .iter()
                .filter(|line| line.meanings.is_empty())
                .find_map(|line| line.base.clone().filter(|next| *next != word));
            let (same, others): (Vec<_>, Vec<_>) = lines
                .into_iter()
                .filter(|line| !line.meanings.is_empty())
                .partition(|line| line.kind == kind);
            let lines = if same.is_empty() { others } else { same };
            if !lines.is_empty() {
                return Ok(lines
                    .into_iter()
                    .map(|line| Sense {
                        word: word.clone(),
                        kind: line.kind,
                        gender: line.gender,
                        meanings: line.meanings,
                        of: Some(base.to_owned()),
                    })
                    .collect());
            }
            match next {
                Some(next) => word = next,
                None => break,
            }
        }
        Ok(Vec::new())
    }

    /// The table of a word's forms; of two words spelled the same, the one with the form met.
    fn table(&mut self, word: &str, kind: &str, met: &str) -> Result<Option<Table>, String> {
        let key = format!("#{kind}\t\t");
        let code = self.index.lang.clone();
        let mut first = None;
        for line in self.raw(word)? {
            let Some(text) = line.strip_prefix(&key) else {
                continue;
            };
            let table = expand_table(text, word, kind, met, &code);
            if !table.met.is_empty() {
                return Ok(Some(table));
            }
            first = first.or(Some(table));
        }
        Ok(first.filter(|table| !table.tenses.is_empty() || !table.others.is_empty()))
    }

    fn examples(&mut self, word: &str) -> Result<Vec<Example>, String> {
        Ok(self
            .raw(word)?
            .into_iter()
            .filter_map(|line| line.strip_prefix('!')?.split_once("\t\t"))
            .flat_map(|(kind, texts)| texts.split('\x1f').map(move |text| (kind, text)))
            .filter(|(_, text)| !text.is_empty())
            .take(MAX_EXAMPLES)
            .map(|(kind, text)| {
                let (text, translation) = match text.split_once('\x1e') {
                    Some((text, translation)) => (text, Some(translation)),
                    None => (text, None),
                };
                Example {
                    kind: cut(kind),
                    text: cut(text).split('\x02').map(str::to_owned).collect(),
                    translation: translation
                        .map(|text| cut(text).split('\x02').map(str::to_owned).collect()),
                }
            })
            .collect())
    }
}

// ---- tables of forms

/// A word's forms: `tenses` are by person (three cells each), `others` are not.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    pub word: String,
    pub kind: String,
    pub tenses: Vec<Group>,
    pub others: Vec<Group>,
    /// The forms in it that are the looked-up word.
    pub met: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub name: String,
    /// The looked-up form is in it.
    pub met: bool,
    /// Of a tense: first, second and third person. Else one cell, or none.
    pub singular: Vec<Vec<String>>,
    pub plural: Vec<Vec<String>>,
    /// Forms that are neither singular nor plural, such as an infinitive.
    pub any: Vec<String>,
}

fn drop_last(word: &str, count: usize) -> &str {
    match count.checked_sub(1) {
        None => word,
        Some(last) => word
            .char_indices()
            .rev()
            .nth(last)
            .map_or("", |(at, _)| &word[..at]),
    }
}

/// How two spellings are compared: without case, and without the marks that tables show but
/// texts do not print (stress, vowel length, vowel points).
fn same_key(word: &str, code: &str) -> String {
    let word = lower(word, code);
    let mark: fn(char) -> bool = match code {
        "ru" | "uk" => |c| matches!(c, '\u{300}' | '\u{301}'),
        "la" => |c| matches!(c, '\u{304}' | '\u{306}'),
        "he" => |c| matches!(c, '\u{591}'..='\u{5c7}'),
        "ar" | "fa" => |c| matches!(c, '\u{64b}'..='\u{652}' | '\u{670}'),
        _ => return word,
    };
    let bare: String = DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&word)
        .chars()
        .filter(|c| !mark(*c))
        .collect();
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(&bare)
        .into_owned()
}

/// A stored form: "2ons" is the word without two letters and "ons", "!suis" is itself.
fn expand_form(form: &str, word: &str) -> Option<String> {
    let digits = form.bytes().take_while(u8::is_ascii_digit).count();
    let text = if digits > 0 {
        let count = form[..digits].parse().unwrap_or(usize::MAX);
        format!("{}{}", drop_last(word, count), &form[digits..])
    } else {
        let mut letters = form.chars();
        letters.next()?;
        letters.as_str().to_owned()
    };
    Some(cut(&text)).filter(|text| !text.is_empty())
}

/// Some tables also hold how a form is said: "ɛm" beside "aime", "/e.tɛj.ʁe/".
fn is_pronunciation(form: &str) -> bool {
    form.starts_with(['/', '['])
        || form.contains(|c| "ɛɔəɪʊʌɑɐɒɜɨʉɯɤʏʃʒʂʐɕʑɲɳŋɾɹʁɽʎʋɣʔɸðɡːˈˌ".contains(c))
}

fn expand_table(text: &str, word: &str, kind: &str, met: &str, code: &str) -> Table {
    let met = same_key(met, code);
    let mut left = MAX_FORMS;
    let mut table = Table {
        word: word.into(),
        kind: kind.into(),
        ..Table::default()
    };
    for group in text.split('\x1f').take(MAX_GROUPS) {
        let Some((name, cells)) = group.split_once('=') else {
            continue;
        };
        let mut found = Group {
            name: cut(name),
            ..Group::default()
        };
        // Singular and plural: three persons, and what is said of no person.
        let mut persons: [[Vec<String>; 4]; 2] = Default::default();
        let mut tense = false;
        for cell in cells.split(';') {
            let Some((key, forms)) = cell.split_once(':') else {
                continue;
            };
            let person = key
                .chars()
                .next()
                .and_then(|c| c.to_digit(10))
                .filter(|p| (1..=3).contains(p));
            let number = key.chars().find(|c| matches!(c, 's' | 'p' | 'd'));
            if number == Some('d') {
                continue;
            }
            tense |= person.is_some();
            let target = match (number, person) {
                (None, None) => &mut found.any,
                (number, person) => {
                    let plural = usize::from(number == Some('p'));
                    &mut persons[plural][person.map_or(3, |p| p as usize - 1)]
                }
            };
            for form in forms.split(',').filter_map(|form| expand_form(form, word)) {
                if left == 0 {
                    break;
                }
                left -= 1;
                if is_pronunciation(&form) {
                    continue;
                }
                if same_key(&form, code) == met {
                    found.met = true;
                    if !table.met.contains(&form) {
                        table.met.push(form.clone());
                    }
                }
                if !target.contains(&form) {
                    target.push(form);
                }
            }
        }
        let [singular, plural] = persons.map(|cells| {
            let [first, second, third, all] = cells;
            if !tense {
                return if all.is_empty() { vec![] } else { vec![all] };
            }
            // "we, you, they went" is one form in the file.
            let cells = [first, second, third].map(|cell| match cell.is_empty() {
                true => all.clone(),
                false => cell,
            });
            match cells.iter().all(Vec::is_empty) {
                true => vec![],
                false => cells.to_vec(),
            }
        });
        found.singular = singular;
        found.plural = plural;
        if tense {
            found.any.clear();
        } else if name.is_empty() && !found.plural.is_empty() && found.singular.is_empty() {
            // The plural of a noun alone is shown beside the word itself.
            found.singular = vec![vec![word.to_owned()]];
        }
        if found.singular.is_empty() && found.plural.is_empty() && found.any.is_empty() {
            continue;
        }
        match tense {
            true => table.tenses.push(found),
            false => table.others.push(found),
        }
    }
    for groups in [&mut table.tenses, &mut table.others] {
        if let Some(at) = groups.iter().position(|group| group.met) {
            groups[..=at].rotate_right(1);
        }
    }
    table
}

// ---- looking a word up

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub word: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// What form of the base word it is ("plural of maison").
    pub forms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sense {
    pub word: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    pub meanings: Vec<String>,
    /// The base word it was found through.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
}

/// Every second piece of the texts is the word itself.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Example {
    pub kind: String,
    pub text: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// The spelling the dictionary has.
    pub word: String,
    pub entries: Vec<Entry>,
    pub senses: Vec<Sense>,
    pub tables: Vec<Table>,
    pub examples: Vec<Example>,
    /// Its page on Wiktionary.
    pub page: String,
}

/// Typographic apostrophes, soft hyphens and split accents, as the files spell them.
pub(crate) fn normalized(word: &str) -> String {
    let word: String = word
        .trim()
        .chars()
        .filter(|c| *c != '\u{ad}')
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{2bc}' | '\u{ff07}' => '\'',
            c => c,
        })
        .collect();
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(&word)
        .into_owned()
}

pub(crate) fn lower(word: &str, code: &str) -> String {
    if code == "tr" {
        return word.replace('I', "ı").replace('İ', "i").to_lowercase();
    }
    word.to_lowercase()
}

fn without_accents(word: &str) -> String {
    let plain: String = DecomposingNormalizerBorrowed::new_nfd()
        .normalize(word)
        .chars()
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}'))
        .collect();
    // Letters of other scripts that were taken apart, such as Hangul.
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(&plain)
        .into_owned()
}

/// Korean writes these after a noun without a space. Longest first.
const KOREAN_PARTICLES: &[&str] = &[
    "에게서",
    "한테서",
    "이라도",
    "으로",
    "에서",
    "에게",
    "한테",
    "까지",
    "부터",
    "처럼",
    "보다",
    "마저",
    "조차",
    "밖에",
    "이나",
    "이랑",
    "하고",
    "라도",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "의",
    "에",
    "로",
    "와",
    "과",
    "도",
    "만",
    "께",
    "나",
    "랑",
    "야",
    "아",
];

/// Kinds of words that particles follow.
fn is_nominal(kind: &str) -> bool {
    matches!(
        kind,
        "Noun" | "Proper noun" | "Pronoun" | "Numeral" | "Determiner" | "Adverb"
    )
}

pub(crate) fn korean_nouns(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = word;
    // "너에게만" has two.
    for _ in 0..2 {
        let Some(shorter) = KOREAN_PARTICLES
            .iter()
            .find_map(|particle| rest.strip_suffix(particle))
            .filter(|shorter| !shorter.is_empty())
        else {
            break;
        };
        out.push(shorter.to_owned());
        rest = shorter;
    }
    out
}

pub(crate) fn page_address(word: &str, language: &str) -> String {
    let mut url = url::Url::parse("https://en.wiktionary.org/wiki/").expect("a constant address");
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop().push(&word.replace(' ', "_"));
    }
    url.set_fragment(Some(&language.replace(' ', "_")));
    url.into()
}

struct Lookup<'a> {
    dictionary: &'a mut Dictionary,
    code: &'a str,
    entries: Vec<(Entry, Vec<String>)>,
}

impl Lookup<'_> {
    fn add(&mut self, word: &str, nouns_only: bool) -> Result<(), String> {
        if self.entries.iter().any(|(entry, _)| entry.word == word) {
            return Ok(());
        }
        for line in self.dictionary.lines(word)? {
            if nouns_only && !is_nominal(&line.kind) {
                continue;
            }
            self.entries.push((
                Entry {
                    word: word.to_owned(),
                    kind: line.kind,
                    gender: line.gender,
                    base: line.base,
                    forms: line.forms,
                },
                line.meanings,
            ));
        }
        Ok(())
    }

    /// As written and in lower case; without accents when neither is there.
    fn spellings(&mut self, word: &str, starts_line: bool) -> Result<bool, String> {
        let small = lower(word, self.code);
        // A capital that only comes from the place in the line says nothing.
        let (first, second) = if starts_line {
            (small.as_str(), word)
        } else {
            (word, small.as_str())
        };
        self.add(first, false)?;
        self.add(second, false)?;
        if self.entries.is_empty() {
            self.add(&without_accents(&small), false)?;
        }
        Ok(!self.entries.is_empty())
    }

    fn word(&mut self, word: &str, starts_line: bool) -> Result<bool, String> {
        // "j'aime" is rather "aime" than the noun "j'aime"; "c'est" and "aujourd'hui" are whole.
        if let Some((before, after)) = word.split_once('\'').filter(|_| self.code == "fr") {
            if matches!(lower(before, "fr").as_str(), "j" | "m" | "t" | "s" | "n") {
                self.spellings(after, false)?;
            }
        }
        if self.entries.is_empty() {
            self.spellings(word, starts_line)?;
        } else {
            self.add(&lower(word, self.code), false)?;
        }
        // Also when the whole is some form: "너를" is rather "너" than "너르다". Not for a noun
        // that only ends like a particle: "사랑".
        if self.code == "ko"
            && !self
                .entries
                .iter()
                .any(|(entry, _)| is_nominal(&entry.kind))
        {
            let before = self.entries.len();
            for noun in korean_nouns(word) {
                self.add(&noun, true)?;
                // The first noun is it: "사랑을" is "사랑", not also "사".
                if self.entries.len() > before {
                    break;
                }
            }
        }
        if !self.entries.is_empty() {
            return Ok(true);
        }
        // "dell'acqua": what follows the apostrophe, then what is before it.
        if let Some((before, after)) = word.rsplit_once('\'') {
            return Ok(self.spellings(after, false)?
                || self.spellings(&format!("{before}'"), starts_line)?
                || self.spellings(before, starts_line)?);
        }
        Ok(false)
    }
}

/// Looks up `longer` (the word with what is written together with it, longest first) and
/// then the word. `None` when the dictionary has none of them.
fn find(
    dictionary: &mut Dictionary,
    code: &str,
    language: &str,
    word: &str,
    longer: &[String],
    starts_line: bool,
) -> Result<Option<Found>, String> {
    let word = normalized(word);
    let mut lookup = Lookup {
        dictionary,
        code,
        entries: Vec::new(),
    };
    let mut found = false;
    for whole in longer {
        found = lookup.spellings(&normalized(whole), starts_line)?;
        if found {
            break;
        }
    }
    if !found && !lookup.word(&word, starts_line)? {
        return Ok(None);
    }
    let entries: Vec<_> = lookup.entries.drain(..).take(MAX_ENTRIES).collect();
    let met = entries[0].0.word.clone();

    let mut senses: Vec<Sense> = Vec::new();
    let mut add = |sense: Sense| {
        let known = senses.iter().any(|s| {
            s.word == sense.word
                && s.kind == sense.kind
                && s.meanings.first() == sense.meanings.first()
        });
        if !sense.meanings.is_empty() && !known && senses.len() < MAX_SENSES {
            senses.push(sense);
        }
    };
    // Whose forms and examples to show.
    let mut heads: Vec<(String, String, String)> = Vec::new();
    for (entry, meanings) in &entries {
        let mut head = (entry.word.clone(), entry.kind.clone());
        add(Sense {
            word: entry.word.clone(),
            kind: entry.kind.clone(),
            gender: entry.gender.clone(),
            meanings: meanings.clone(),
            of: None,
        });
        if let Some(base) = &entry.base {
            head.0.clone_from(base);
            let of_base = dictionary.base_senses(base, &entry.kind)?;
            if let Some(sense) = of_base.first() {
                head = (sense.word.clone(), sense.kind.clone());
            }
            of_base.into_iter().for_each(&mut add);
        }
        if !heads
            .iter()
            .any(|(word, kind, _)| (word, kind) == (&head.0, &head.1))
        {
            heads.push((head.0, head.1, entry.word.clone()));
        }
    }

    let mut tables = Vec::new();
    for (word, kind, met) in &heads {
        if tables.len() < MAX_TABLES {
            tables.extend(dictionary.table(word, kind, met)?);
        }
    }
    let mut examples: Vec<Example> = Vec::new();
    let mut read: Vec<&String> = Vec::new();
    for word in std::iter::once(&met).chain(heads.iter().map(|head| &head.0)) {
        if examples.len() < MAX_EXAMPLES && !read.contains(&word) {
            read.push(word);
            examples.extend(dictionary.examples(word)?);
        }
    }
    examples.truncate(MAX_EXAMPLES);
    let page = page_address(&met, language);
    Ok(Some(Found {
        word: met,
        entries: entries.into_iter().map(|(entry, _)| entry).collect(),
        senses,
        tables,
        examples,
        page,
    }))
}

// ---- the folder

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub language: &'static str,
    pub name: &'static str,
    /// What a download takes, or what the installed file has.
    pub bytes: u64,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<Progress>,
}

/// A download that runs, or why the last one failed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub received: u64,
    pub total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Downloads of this process, by their file.
fn downloads() -> &'static Mutex<HashMap<PathBuf, Progress>> {
    static DOWNLOADS: OnceLock<Mutex<HashMap<PathBuf, Progress>>> = OnceLock::new();
    DOWNLOADS.get_or_init(Default::default)
}

fn with_downloads<T>(run: impl FnOnce(&mut HashMap<PathBuf, Progress>) -> T) -> T {
    run(&mut downloads()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// The dictionaries of one host.
#[derive(Clone)]
pub struct Dictionaries {
    folder: PathBuf,
    source: String,
}

impl Dictionaries {
    pub fn new(data_directory: &Path) -> Self {
        Self::with_source(data_directory, SOURCE)
    }

    fn with_source(data_directory: &Path, source: &str) -> Self {
        Self {
            folder: data_directory.join("dictionaries"),
            source: source.into(),
        }
    }

    /// The file of a known language: a name from outside never becomes part of a path.
    fn file(
        &self,
        code: &str,
    ) -> Result<(PathBuf, &'static (&'static str, &'static str, u64)), String> {
        let known = language(code).ok_or("There is no dictionary for this language")?;
        Ok((self.folder.join(format!("{}.dict", known.0)), known))
    }

    pub fn list(&self) -> Vec<Listed> {
        LANGUAGES
            .iter()
            .map(|&(language, name, bytes)| {
                let path = self.folder.join(format!("{language}.dict"));
                let size = std::fs::metadata(&path)
                    .ok()
                    .filter(|file| file.is_file())
                    .map(|file| file.len());
                Listed {
                    language,
                    name,
                    bytes: size.unwrap_or(bytes),
                    installed: size.is_some(),
                    download: with_downloads(|all| all.get(&path).cloned()),
                }
            })
            .collect()
    }

    pub fn installed(&self, code: &str) -> bool {
        self.file(code).is_ok_and(|(path, _)| path.is_file())
    }

    /// Reads the index and the few parts the word and its base are in; nothing is kept.
    pub fn lookup(
        &self,
        code: &str,
        word: &str,
        longer: &[String],
        starts_line: bool,
    ) -> Result<Option<Found>, String> {
        let (path, known) = self.file(code)?;
        find(
            &mut Dictionary::open(&path)?,
            known.0,
            known.1,
            word,
            longer,
            starts_line,
        )
    }

    /// Removes the file; false when there was none.
    pub fn remove(&self, code: &str) -> Result<bool, String> {
        let (path, _) = self.file(code)?;
        with_downloads(|all| match all.get(&path) {
            Some(Progress { error: None, .. }) => {
                Err("This dictionary is being downloaded".to_owned())
            }
            _ => {
                all.remove(&path);
                Ok(())
            }
        })?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err("The dictionary could not be removed".into()),
        }
    }

    /// Starts a download that goes on by itself; `list` tells how far it is. False when the
    /// dictionary is there or on its way already.
    pub fn start_download(&self, code: &str) -> Result<bool, String> {
        let (path, known) = self.file(code)?;
        if path.is_file() {
            return Ok(false);
        }
        let started = with_downloads(|all| {
            let running = |progress: &Progress| progress.error.is_none();
            if all.get(&path).is_some_and(running) {
                return Ok(false);
            }
            if all.values().filter(|progress| running(progress)).count() >= MAX_DOWNLOADS {
                return Err("Wait for the other dictionaries to finish downloading".to_owned());
            }
            all.insert(
                path.clone(),
                Progress {
                    total: known.2,
                    ..Progress::default()
                },
            );
            Ok(true)
        })?;
        if started {
            let this = self.clone();
            tokio::spawn(async move {
                // Forgets the download even if its task is dropped.
                struct Done(PathBuf, Option<String>);
                impl Drop for Done {
                    fn drop(&mut self) {
                        with_downloads(|all| match self.1.take() {
                            Some(error) => {
                                all.entry(self.0.clone()).or_default().error = Some(error);
                            }
                            None => {
                                all.remove(&self.0);
                            }
                        });
                    }
                }
                let mut done = Done(path.clone(), None);
                done.1 = this.fetch(known.0, &path).await.err();
            });
        }
        Ok(started)
    }

    async fn fetch(&self, code: &'static str, path: &Path) -> Result<(), String> {
        const FAILED: &str = "The dictionary could not be downloaded. Check the connection";
        const NO_ROOM: &str = "The dictionary could not be saved on this device";
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(60 * 60))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Burrata")
            .build()
            .map_err(|_| FAILED)?;
        let mut response = client
            .get(format!("{}{code}.dict", self.source))
            .send()
            .await
            .map_err(|_| FAILED)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!(
                "The dictionary could not be downloaded (the server answered {})",
                response.status().as_u16()
            ));
        }
        const TOO_LARGE: &str = "The dictionary is larger than expected and was not saved";
        if let Some(total) = response.content_length() {
            if total > MAX_FILE {
                return Err(TOO_LARGE.into());
            }
            with_downloads(|all| {
                if let Some(progress) = all.get_mut(path) {
                    progress.total = total;
                }
            });
        }
        std::fs::create_dir_all(&self.folder).map_err(|_| NO_ROOM)?;
        self.remove_leftovers();
        let mut file = tempfile::Builder::new()
            .prefix(PARTIAL)
            .tempfile_in(&self.folder)
            .map_err(|_| NO_ROOM)?;
        let mut received = 0;
        while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
            if received == 0 && !chunk.starts_with(&MAGIC[..chunk.len().min(MAGIC.len())]) {
                return Err("The download is not a dictionary and was not saved".into());
            }
            received += chunk.len() as u64;
            if received > MAX_FILE {
                return Err(TOO_LARGE.into());
            }
            file.write_all(&chunk).map_err(|_| NO_ROOM)?;
            with_downloads(|all| {
                if let Some(progress) = all.get_mut(path) {
                    progress.received = received;
                }
            });
        }
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            Dictionary::open(file.path())
                .and_then(|mut dictionary| dictionary.verify(code))
                .map_err(|_| "The download is damaged and was not saved")?;
            file.as_file().sync_all().map_err(|_| NO_ROOM)?;
            // The finished file takes its name in one step.
            file.persist(&path).map_err(|_| NO_ROOM)?;
            Ok(())
        })
        .await
        .map_err(|_| FAILED)?
    }

    /// Unfinished files of a run that was stopped. Those of running downloads are newer.
    fn remove_leftovers(&self) {
        let old = |entry: &std::fs::DirEntry| {
            entry.file_name().to_string_lossy().starts_with(PARTIAL)
                && entry
                    .metadata()
                    .and_then(|file| file.modified())
                    .is_ok_and(|at| {
                        at.elapsed()
                            .is_ok_and(|age| age > Duration::from_secs(3600))
                    })
        };
        for entry in std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
        {
            if old(&entry) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

const PARTIAL: &str = ".download-";

/// A small dictionary for tests: `parts` are the texts, each sorted.
#[cfg(test)]
fn sample_file(lang: &str, parts: &[&str]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut index = Vec::new();
    for part in parts {
        let data = deflated(part.as_bytes());
        let first = part.split('\t').next().unwrap_or_default();
        index.push(serde_json::json!([first, body.len(), data.len()]));
        body.extend(data);
    }
    let index = serde_json::json!({"lang": lang, "name": lang, "parts": index});
    file_of(&index.to_string(), &body)
}

#[cfg(test)]
fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[cfg(test)]
fn file_of(index: &str, body: &[u8]) -> Vec<u8> {
    let index = deflated(index.as_bytes());
    [
        MAGIC.as_slice(),
        &(index.len() as u32).to_le_bytes(),
        &index,
        body,
    ]
    .concat()
}

#[cfg(test)]
#[path = "dictionaries_tests.rs"]
mod tests;
