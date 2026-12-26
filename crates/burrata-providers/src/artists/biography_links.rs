//! Musical artists that a Wikipedia article's lead section links to, so the
//! biography shown from that lead can open them in the app.
//!
//! Three requests: the lead's wikitext (link targets and their visible labels),
//! the Wikidata item numbers of the targets named in the shown text, and those
//! items' claims, which say who is a musician or group and give their catalog
//! ids. Only the result is cached. Anything that cannot be identified with
//! certainty is left out, so it stays plain text.

use super::{ArtistRef, ArtistService, PROFILE_TTL};
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{sync::OnceLock, time::Duration};

const API: &str = "https://en.wikipedia.org/w/api.php";
const WIKIDATA_API: &str = "https://www.wikidata.org/w/api.php";
const CACHE: &str = "artists.biography.links.v1";
/// Wikidata occupations that make a person a musical artist: musician, singer,
/// singer-songwriter, composer, songwriter, pianist, organist, keyboardist,
/// guitarist, bassist, banjoist, drummer, trumpeter, saxophonist, oboist,
/// flautist, violinist, cellist, multi-instrumentalist, rapper, disc jockey,
/// record producer, conductor, bandleader, vocalist, opera singer, jazz musician.
const MUSICIAN_OCCUPATIONS: [&str; 27] = [
    "Q639669",
    "Q177220",
    "Q488205",
    "Q36834",
    "Q753110",
    "Q486748",
    "Q765778",
    "Q1075651",
    "Q855091",
    "Q584301",
    "Q9648008",
    "Q386854",
    "Q12377274",
    "Q12800682",
    "Q16003954",
    "Q12902372",
    "Q1259917",
    "Q13219637",
    "Q1327329",
    "Q2252262",
    "Q130857",
    "Q183945",
    "Q158852",
    "Q806349",
    "Q2643890",
    "Q2865819",
    "Q15981151",
];
/// The MediaWiki limit for one `titles` batch.
const MAX_LINKS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BiographyArtistLink {
    /// The words the article links, as they read in its text.
    pub text: String,
    /// The linked article's title, without any disambiguator.
    pub name: String,
    pub artist: ArtistRef,
}

impl ArtistService {
    /// `shown` is the biography text on screen; only names in it are looked up.
    pub async fn resolve_artist_biography_links(
        &self,
        wikipedia_url: &str,
        shown: &str,
    ) -> Result<Vec<BiographyArtistLink>, String> {
        let title = article_title(wikipedia_url).ok_or("Invalid Wikipedia article address")?;
        let key = cache_key(&format!("{title}\0{shown}"));
        if let Some(cached) = self.store.get_provider_cache(CACHE, &key)? {
            if let Ok(links) = serde_json::from_value(cached) {
                return Ok(links);
            }
        }
        let links =
            tokio::time::timeout(Duration::from_secs(10), self.biography_links(&title, shown))
                .await
                .map_err(|_| "Catalog request timed out; try again".to_owned())??;
        let _ = self
            .store
            .set_provider_cache(CACHE, &key, &json!(links), PROFILE_TTL);
        Ok(links)
    }

    async fn biography_links(
        &self,
        title: &str,
        shown: &str,
    ) -> Result<Vec<BiographyArtistLink>, String> {
        let wikitext = self
            .biography_link_json(api_url(
                API,
                &[
                    ("action", "parse"),
                    ("page", title),
                    ("prop", "wikitext"),
                    ("section", "0"),
                    ("redirects", "1"),
                ],
            )?)
            .await?;
        let article = wikitext["parse"]["title"].as_str().unwrap_or(title);
        let mut links = lead_links(wikitext["parse"]["wikitext"].as_str().unwrap_or_default());
        links.retain(|(_, label)| shown.contains(label.as_str()));
        let titles = batch(links.iter().map(|(target, _)| target.as_str()));
        if titles.is_empty() {
            return Ok(Vec::new());
        }
        let pages = self
            .biography_link_json(api_url(
                API,
                &[
                    ("action", "query"),
                    ("prop", "pageprops"),
                    ("ppprop", "wikibase_item"),
                    ("redirects", "1"),
                    ("titles", &titles),
                ],
            )?)
            .await?;
        let targets = link_targets(&links, article, &pages);
        let items = batch(targets.iter().map(|target| target.item.as_str()));
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let entities = self
            .biography_link_json(api_url(
                WIKIDATA_API,
                &[
                    ("action", "wbgetentities"),
                    ("props", "claims"),
                    ("ids", &items),
                ],
            )?)
            .await?;
        Ok(targets
            .into_iter()
            .filter_map(|target| {
                Some(BiographyArtistLink {
                    artist: musical_artist(&entities["entities"][&target.item])?,
                    text: target.text,
                    name: target.name,
                })
            })
            .collect())
    }

    async fn biography_link_json(&self, url: Url) -> Result<Value, String> {
        self.send_json_with_status(None, url, false, None)
            .await
            .map_err(|(_, error)| error)
    }
}

/// Up to the MediaWiki limit of distinct values, as one `a|b|c` argument.
fn batch<'a>(values: impl Iterator<Item = &'a str>) -> String {
    let mut distinct: Vec<&str> = Vec::new();
    for value in values {
        if distinct.len() < MAX_LINKS && !distinct.contains(&value) {
            distinct.push(value);
        }
    }
    distinct.join("|")
}

fn cache_key(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn api_url(base: &str, query: &[(&str, &str)]) -> Result<Url, String> {
    let mut url = Url::parse(base).map_err(|error| error.to_string())?;
    url.query_pairs_mut()
        .extend_pairs(query)
        .append_pair("format", "json")
        .append_pair("formatversion", "2");
    Ok(url)
}

/// The title of an `https://en.wikipedia.org/wiki/…` article; nothing else is fetched.
fn article_title(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("en.wikipedia.org")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().strip_prefix("/wiki/")?;
    let escaped = format!("t={}", path.replace('&', "%26").replace('+', "%2B"));
    let title = url::form_urlencoded::parse(escaped.as_bytes())
        .next()?
        .1
        .replace('_', " ");
    valid_title(&title).then_some(title)
}

fn valid_title(title: &str) -> bool {
    !title.is_empty()
        && title.len() <= 256
        && !title
            .chars()
            .any(|c| c.is_control() || "|[]{}<>#".contains(c))
}

/// `(target, label)` pairs of the prose links, in reading order. Templates
/// (infoboxes), references, comments and files are not part of the shown text.
fn lead_links(wikitext: &str) -> Vec<(String, String)> {
    static HIDDEN: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    let hidden = HIDDEN.get_or_init(|| {
        Regex::new(r"(?s)<!--.*?-->|<ref[^>]*/>|<ref[^>]*>.*?</ref>").expect("static pattern")
    });
    let link = LINK.get_or_init(|| {
        Regex::new(r"\[\[([^\[\]|]+)(?:\|([^\[\]|]+))?\]\]").expect("static pattern")
    });
    let visible = hidden.replace_all(wikitext, " ");
    let mut prose = String::with_capacity(visible.len());
    let mut depth = 0usize;
    let mut rest = visible.as_ref();
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("{{") || rest.starts_with("{|") {
            depth += 1;
            rest = &rest[2..];
        } else if depth > 0 && (rest.starts_with("}}") || rest.starts_with("|}")) {
            depth -= 1;
            rest = &rest[2..];
        } else {
            if depth == 0 {
                prose.push(c);
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    let mut links: Vec<(String, String)> = Vec::new();
    for found in link.captures_iter(&prose) {
        let target = found[1].trim().replace('_', " ");
        // A colon prefix is a file, category or another wiki; a fragment is a
        // part of some other subject's article.
        if !valid_title(&target) || target.contains(':') {
            continue;
        }
        let label = found
            .get(2)
            .map_or(target.as_str(), |label| label.as_str())
            .trim()
            .to_owned();
        if label.chars().count() < 2 || label.chars().count() > 80 || label.contains("''") {
            continue;
        }
        let pair = (target, label);
        if !links.contains(&pair) {
            links.push(pair);
        }
    }
    links
}

fn words(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn without_disambiguator(title: &str) -> &str {
    title
        .rsplit_once(" (")
        .filter(|(_, tail)| tail.ends_with(')'))
        .map_or(title, |(head, _)| head)
}

struct Target {
    text: String,
    name: String,
    item: String,
}

/// Attach each link's Wikidata item, following redirects. The label must be made
/// of words from the final title: a redirect from a member to their band, or a
/// pipe such as "their label", would otherwise open a different subject.
fn link_targets(links: &[(String, String)], article: &str, pages: &Value) -> Vec<Target> {
    let step = |list: &str, from: &str| -> Option<(String, bool)> {
        pages["query"][list]
            .as_array()?
            .iter()
            .find(|entry| entry["from"].as_str() == Some(from))
            .and_then(|entry| {
                Some((
                    entry["to"].as_str()?.to_owned(),
                    entry["tofragment"].is_string(),
                ))
            })
    };
    links
        .iter()
        .filter_map(|(target, label)| {
            let mut title = step("normalized", target).map_or(target.clone(), |found| found.0);
            if let Some((to, fragment)) = step("redirects", &title) {
                if fragment {
                    return None;
                }
                title = to;
            }
            if title == article {
                return None;
            }
            let name = without_disambiguator(&title);
            let known = words(name);
            let label_words = words(label);
            if label_words.is_empty() || !label_words.iter().all(|word| known.contains(word)) {
                return None;
            }
            let item = pages["query"]["pages"]
                .as_array()?
                .iter()
                .find(|page| page["title"].as_str() == Some(title.as_str()))?["pageprops"]
                ["wikibase_item"]
                .as_str()?;
            valid_item(item).then(|| Target {
                text: label.clone(),
                name: name.to_owned(),
                item: item.to_owned(),
            })
        })
        .collect()
}

fn valid_item(item: &str) -> bool {
    item.len() <= 24
        && item
            .strip_prefix('Q')
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// The values of a property's statements, without deprecated ones.
fn claims<'a>(entity: &'a Value, property: &str) -> impl Iterator<Item = &'a Value> {
    entity["claims"][property]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|claim| claim["rank"].as_str() != Some("deprecated"))
        .map(|claim| &claim["mainsnak"]["datavalue"]["value"])
}

/// A catalog id only when the item has exactly one.
fn single_id<'a>(entity: &'a Value, property: &str) -> Option<&'a str> {
    let mut ids = claims(entity, property).filter_map(Value::as_str);
    let first = ids.next()?;
    ids.all(|other| other == first).then_some(first)
}

/// The catalog artist of a musician or group. A person needs a musical
/// occupation; anything else counts as a group because it has an artist id in
/// MusicBrainz or Discogs. Without an id there is no link: no name lookups.
fn musical_artist(entity: &Value) -> Option<ArtistRef> {
    let is = |property: &str, items: &[&str]| {
        claims(entity, property)
            .any(|value| value["id"].as_str().is_some_and(|id| items.contains(&id)))
    };
    if is("P31", &["Q5"]) && !is("P106", &MUSICIAN_OCCUPATIONS) {
        return None;
    }
    if let Some(id) = single_id(entity, "P434").filter(|id| super::valid_crosswalk_mbid(id)) {
        return Some(ArtistRef {
            provider: "musicbrainz".into(),
            id: id.to_ascii_lowercase(),
        });
    }
    let id = single_id(entity, "P1953")
        .filter(|id| !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()))?;
    Some(ArtistRef {
        provider: "discogs".into(),
        id: id.to_owned(),
    })
}

#[cfg(test)]
#[path = "biography_links_tests.rs"]
mod tests;
