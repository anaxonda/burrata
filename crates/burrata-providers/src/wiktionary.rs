//! One word in English Wiktionary online: what it means, and the base word a form is of.
//! It gives the same answer as an installed dictionary (`dictionaries::Found`), without
//! tables of forms. Only the word is sent.
use crate::dictionaries::{
    korean_nouns, language, lower, normalized, page_address, Entry, Example, Found, Sense,
};
use reqwest::{Client, StatusCode};
use scraper::{ElementRef, Html, Node, Selector};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use url::Url;

const SOURCE: &str = "https://en.wiktionary.org/api/rest_v1/page/definition/";
const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_TRIES: usize = 6;
const MAX_BASES: usize = 2;
const MAX_ENTRIES: usize = 16;
const MAX_MEANINGS: usize = 12;
const MAX_EXAMPLES: usize = 4;
const MAX_TEXT: usize = 180;
const RETRY_AFTER: Duration = Duration::from_millis(700);
/// After "too many requests" nothing is asked for this long.
const REST: Duration = Duration::from_secs(60);
const BUSY: &str = "Wiktionary is busy. Try again shortly.";
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const CACHE_LIMIT: usize = 256;

/// Forms of a base word, or meanings of the word itself.
#[derive(Debug, Clone, Default, PartialEq)]
struct Part {
    kind: String,
    base: Option<String>,
    texts: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Page {
    parts: Vec<Part>,
    examples: Vec<Example>,
}

fn select(selector: &str) -> Selector {
    Selector::parse(selector).expect("a constant selector")
}

/// The text of an element, cut into plain and bold pieces, without nested lists and notes.
fn pieces(element: ElementRef<'_>, bold: bool, out: &mut Vec<(bool, String)>) {
    for child in element.children() {
        match child.value() {
            Node::Text(text) => match out.last_mut() {
                Some((same, last)) if *same == bold => last.push_str(text),
                _ => out.push((bold, text.to_string())),
            },
            Node::Element(tag) => {
                let Some(inner) = ElementRef::wrap(child) else {
                    continue;
                };
                let left_out = matches!(
                    tag.name(),
                    "sup" | "ol" | "ul" | "dl" | "style" | "link" | "script"
                ) || tag
                    .classes()
                    .any(|class| matches!(class, "reference" | "mw-ref" | "maintenance-line"));
                // "(Can we verify this sense?)" is a note to Wiktionary's editors.
                let note = (tag.name() == "i" || tag.attr("about").is_some())
                    && inner
                        .select(&select("a"))
                        .any(|a| a.attr("href").unwrap_or_default().contains("Template:rf"));
                if !left_out && !note {
                    pieces(inner, bold || tag.name() == "b", out);
                }
            }
            _ => {}
        }
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn plain(html: &Html) -> String {
    let mut parts = Vec::new();
    pieces(html.root_element(), false, &mut parts);
    let text = one_line(&parts.into_iter().map(|(_, text)| text).collect::<String>());
    if text.chars().count() <= MAX_TEXT {
        return text;
    }
    let cut: String = text.chars().take(MAX_TEXT).collect();
    format!(
        "{}…",
        cut.rsplit_once(' ').map_or(&*cut, |(start, _)| start)
    )
}

/// An example as an installed dictionary has it: every second piece is the word itself.
fn marked(html: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    pieces(Html::parse_fragment(html).root_element(), false, &mut parts);
    let length: usize = parts.iter().map(|(_, text)| text.len()).sum();
    if length == 0 || length > 600 {
        return None;
    }
    if parts[0].0 {
        parts.insert(0, (false, String::new()));
    }
    Some(
        parts
            .into_iter()
            .map(|(_, text)| text.replace(char::is_control, " "))
            .collect(),
    )
}

fn decoded(path: &str) -> String {
    let query = format!("t={}", path.replace('+', "%2B").replace('&', "%26"));
    url::form_urlencoded::parse(query.as_bytes())
        .next()
        .map(|(_, title)| title.into_owned())
        .unwrap_or_default()
}

/// The word that a form is of, from the link in its definition.
fn base_of(html: &Html) -> Option<String> {
    let title = |a: ElementRef<'_>| {
        let path = a.attr("href")?.strip_prefix("/wiki/")?;
        let path = path.split(['#', '?']).next()?;
        let title = decoded(path).replace('_', " ");
        (!title.is_empty() && !title.contains(':') && title.len() <= 200).then_some(title)
    };
    html.select(&select(".form-of-definition-link a"))
        .find_map(title)
        .or_else(|| {
            html.select(&select(".form-of-definition a"))
                .filter_map(title)
                .last()
        })
}

/// Notes on spelling and usage that also link to a word, but are not forms of it.
fn is_note(text: &str) -> bool {
    let first = text.split([' ', ',']).next().unwrap_or_default();
    matches!(
        first.to_lowercase().as_str(),
        "misspelling"
            | "ellipsis"
            | "eye"
            | "nonstandard"
            | "obsolete"
            | "archaic"
            | "dated"
            | "rare"
            | "pronunciation"
            | "abbreviation"
            | "initialism"
            | "acronym"
            | "clipping"
            | "contraction"
            | "synonym"
    )
}

fn parse(value: &Value, code: &str) -> Page {
    let mut page = Page::default();
    let is_form = select(".form-of-definition");
    for entry in value[code].as_array().into_iter().flatten() {
        // Symbols and codes.
        if entry["language"] == "Translingual" || page.parts.len() >= MAX_ENTRIES {
            continue;
        }
        let kind = one_line(entry["partOfSpeech"].as_str().unwrap_or_default());
        let mut own = Part {
            kind: kind.clone(),
            ..Part::default()
        };
        let mut forms: Vec<Part> = Vec::new();
        for definition in entry["definitions"].as_array().into_iter().flatten() {
            let html = Html::parse_fragment(definition["definition"].as_str().unwrap_or_default());
            let text = plain(&html);
            if text.is_empty() {
                continue;
            }
            if html.select(&is_form).next().is_some() && !is_note(&text) {
                let base = base_of(&html);
                match (base, forms.last_mut()) {
                    // "inflection of aimer:" is followed by which ones, without a link.
                    (None, Some(last)) => last.texts.push(text),
                    (Some(base), _) => {
                        let texts = if text.ends_with(':') {
                            vec![]
                        } else {
                            vec![text]
                        };
                        match forms
                            .iter_mut()
                            .find(|part| part.base.as_ref() == Some(&base))
                        {
                            Some(part) => part.texts.extend(texts),
                            None => forms.push(Part {
                                kind: kind.clone(),
                                base: Some(base),
                                texts,
                            }),
                        }
                    }
                    (None, None) => own.texts.push(text),
                }
            } else if own.texts.len() < MAX_MEANINGS {
                own.texts.push(text);
            }
            for example in definition["parsedExamples"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if page.examples.len() < MAX_EXAMPLES {
                    if let Some(text) = example["example"].as_str().and_then(marked) {
                        page.examples.push(Example {
                            kind: kind.clone(),
                            text,
                            translation: example["translation"].as_str().and_then(marked),
                        });
                    }
                }
            }
        }
        page.parts.extend(forms);
        if !own.texts.is_empty() {
            page.parts.push(own);
        }
    }
    page
}

/// What to ask for, most likely first: "homme" for "l'homme", "사랑" for "사랑을".
fn titles(code: &str, word: &str, longer: &[String], starts_line: bool) -> Vec<String> {
    let word = normalized(word);
    let mut out: Vec<String> = longer.iter().take(2).map(|one| normalized(one)).collect();
    let mut add = |text: &str| {
        let small = lower(text, code);
        if starts_line {
            out.extend([small, text.to_owned()]);
        } else {
            out.extend([text.to_owned(), small]);
        }
    };
    let parts = word
        .split_once('\'')
        .filter(|(before, after)| !before.is_empty() && after.chars().count() > 1);
    match parts {
        Some((before, after)) if before.chars().count() <= 2 && code != "en" => {
            add(after);
            add(&word);
        }
        Some((_, after)) => {
            add(&word);
            add(after);
        }
        None => add(&word),
    }
    if code == "ko" {
        out.extend(korean_nouns(&word));
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|title| {
        !title.is_empty()
            && title.len() <= 200
            && !title.chars().any(char::is_control)
            && seen.insert(title.clone())
    });
    out.truncate(MAX_TRIES);
    out
}

/// Count actual page requests, including base words and retries. Owners bypass
/// guest limits, but recent owner activity reduces the room left for guests.
#[derive(Default)]
struct Traffic {
    // Keep each page, including misses, so a retry can finish a long lookup.
    kept: HashMap<String, (Instant, Option<Page>)>,
    recent: Vec<(Instant, Option<String>)>,
    resting: Option<Instant>,
}

impl Traffic {
    fn admit(&mut self, guest: Option<&str>) -> Result<(), Trouble> {
        let now = Instant::now();
        if self.resting.is_some_and(|until| now < until) {
            return Err(Trouble::Busy);
        }
        self.recent.retain(|(at, _)| now.duration_since(*at) < REST);
        if let Some(id) = guest {
            let guests = self.recent.iter().filter_map(|(_, who)| who.as_deref());
            if self.recent.len() >= 10
                || guests.clone().count() >= 6
                || guests.filter(|who| *who == id).count() >= 4
            {
                return Err(Trouble::Busy);
            }
        }
        if self.recent.len() == 10 {
            self.recent.remove(0);
        }
        self.recent.push((now, guest.map(str::to_owned)));
        Ok(())
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    Some(
        (date.to_utc() - chrono::Utc::now())
            .to_std()
            .unwrap_or_default(),
    )
}

enum Trouble {
    Busy,
    Other(String),
}
impl<T: Into<String>> From<T> for Trouble {
    fn from(message: T) -> Self {
        Self::Other(message.into())
    }
}

struct Source {
    client: Client,
    address: Url,
    traffic: &'static Mutex<Traffic>,
    guest: Option<String>,
}

impl Source {
    /// `None` when there is no such page. A failure is tried once more, then told; it never
    /// counts as "no such page".
    async fn page(&self, title: &str, code: &str) -> Result<Option<Page>, String> {
        let key = format!("{code}\0{title}");
        if let Ok(mut traffic) = self.traffic.lock() {
            traffic.kept.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
            if let Some((_, page)) = traffic.kept.get(&key) {
                return Ok(page.clone());
            }
        }
        let mut address = self.address.clone();
        address
            .path_segments_mut()
            .map_err(|()| "Invalid Wiktionary address")?
            .pop_if_empty()
            .push(&title.replace(' ', "_"));
        let mut answer = self.once(address.clone()).await;
        // Again once, unless it says that this is too soon.
        if matches!(&answer, Err(Trouble::Other(_))) {
            tokio::time::sleep(RETRY_AFTER).await;
            answer = self.once(address).await;
        }
        let page = match answer {
            Ok(value) => value.map(|value| parse(&value, code)),
            Err(Trouble::Other(message)) => return Err(message),
            Err(Trouble::Busy) => return Err(BUSY.into()),
        };
        if let Ok(mut traffic) = self.traffic.lock() {
            let kept = &mut traffic.kept;
            if kept.len() >= CACHE_LIMIT {
                let oldest = kept.iter().min_by_key(|(_, (at, _))| *at);
                if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                    kept.remove(&oldest);
                }
            }
            kept.insert(key, (Instant::now(), page.clone()));
        }
        Ok(page)
    }

    async fn once(&self, address: Url) -> Result<Option<Value>, Trouble> {
        self.traffic
            .lock()
            .map_err(|_| Trouble::Busy)?
            .admit(self.guest.as_deref())?;
        let mut response = self
            .client
            .get(address)
            .send()
            .await
            .map_err(|_| "Wiktionary request failed; check the network")?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => return Ok(None),
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                let wait = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| retry_after(value.to_str().ok()?))
                    .unwrap_or(REST);
                let now = Instant::now();
                let until = now.checked_add(wait).unwrap_or(now + REST);
                let mut traffic = self.traffic.lock().map_err(|_| Trouble::Busy)?;
                traffic.resting = traffic.resting.max(Some(until));
                return Err(Trouble::Busy);
            }
            status => {
                return Err(format!("Wiktionary returned HTTP {}", status.as_u16()).into());
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Wiktionary request failed; check the network")?
        {
            if bytes.len() + chunk.len() > MAX_PAGE_BYTES {
                return Err("Wiktionary's answer is too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "Wiktionary's answer could not be read".into())
    }

    async fn find(
        &self,
        code: &str,
        language: &str,
        titles: Vec<String>,
    ) -> Result<Option<Found>, String> {
        for title in titles {
            let Some(page) = self.page(&title, code).await? else {
                continue;
            };
            if page.parts.is_empty() {
                continue;
            }
            let mut found = Found {
                page: page_address(&title, language),
                word: title.clone(),
                examples: page.examples,
                ..Found::default()
            };
            let mut bases: HashMap<String, Vec<Part>> = HashMap::new();
            for part in page.parts {
                let Some(base) = part.base.filter(|base| *base != title) else {
                    if part.texts.is_empty() {
                        continue;
                    }
                    found.entries.push(entry(&title, &part.kind, None, vec![]));
                    found
                        .senses
                        .push(sense(&title, part.kind, part.texts, None));
                    continue;
                };
                found
                    .entries
                    .push(entry(&title, &part.kind, Some(&base), part.texts));
                if !bases.contains_key(&base) && bases.len() < MAX_BASES {
                    let parts = self.page(&base, code).await?.unwrap_or_default().parts;
                    bases.insert(base.clone(), parts);
                }
                let own = |kind: Option<&str>| {
                    bases
                        .get(&base)
                        .into_iter()
                        .flatten()
                        .filter(|of| of.base.is_none() && kind.is_none_or(|kind| of.kind == kind))
                        .map(|of| sense(&base, of.kind.clone(), of.texts.clone(), Some(&base)))
                        .collect::<Vec<_>>()
                };
                let mut senses = own(Some(&part.kind));
                if senses.is_empty() {
                    senses = own(None);
                }
                for one in senses {
                    if !found.senses.contains(&one) {
                        found.senses.push(one);
                    }
                }
            }
            return Ok(Some(found));
        }
        Ok(None)
    }
}

fn entry(word: &str, kind: &str, base: Option<&str>, forms: Vec<String>) -> Entry {
    Entry {
        word: word.into(),
        kind: kind.into(),
        gender: None,
        base: base.map(str::to_owned),
        forms,
    }
}

fn sense(word: &str, kind: String, meanings: Vec<String>, of: Option<&str>) -> Sense {
    Sense {
        word: word.into(),
        kind,
        gender: None,
        meanings,
        of: of.map(str::to_owned),
    }
}

/// `longer`: what is written together with the word, tried first (see `Dictionaries::lookup`).
pub async fn lookup(
    code: &str,
    word: &str,
    longer: &[String],
    starts_line: bool,
    guest: Option<String>,
) -> Result<Option<Found>, String> {
    let (code, name, _) = language(code).ok_or("Wiktionary is not asked in this language")?;
    let titles = titles(code, word, longer, starts_line);
    // Kept, so that one connection serves a word and its base words.
    static CLIENT: OnceLock<Client> = OnceLock::new();
    let client = match CLIENT.get() {
        Some(client) => client.clone(),
        None => {
            let new = client()?;
            CLIENT.get_or_init(|| new).clone()
        }
    };
    static TRAFFIC: OnceLock<Mutex<Traffic>> = OnceLock::new();
    let source = Source {
        client,
        address: Url::parse(SOURCE).expect("a constant address"),
        traffic: TRAFFIC.get_or_init(Mutex::default),
        guest,
    };
    source.find(code, name, titles).await
}

fn client() -> Result<Client, String> {
    Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let before = attempt.previous().last().map(Url::origin);
            if attempt.previous().len() < 3 && before == Some(attempt.url().origin()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .user_agent(crate::env::user_agent(crate::tools::app_version()))
        .build()
        .map_err(|_| "Could not prepare the Wiktionary request".into())
}

#[cfg(test)]
#[path = "wiktionary_tests.rs"]
mod tests;
