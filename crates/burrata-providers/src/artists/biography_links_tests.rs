use super::*;
use serde_json::{json, Value};
use std::sync::Arc;

const MBID: &str = "b10bbbfc-cf9e-42e0-be17-e2c3e1d2600d";

#[test]
fn only_english_wikipedia_article_addresses_are_read() {
    assert_eq!(
        article_title("https://en.wikipedia.org/wiki/Example_%26_the_%C3%91+1").as_deref(),
        Some("Example & the Ñ+1")
    );
    for url in [
        "http://en.wikipedia.org/wiki/A",
        "https://en.wikipedia.org.evil.test/wiki/A",
        "https://user@en.wikipedia.org/wiki/A",
        "https://en.wikipedia.org/w/api.php",
        "https://en.wikipedia.org/wiki/A?action=edit",
        "https://en.wikipedia.org/wiki/A%7CB",
        "https://en.wikipedia.org/wiki/",
    ] {
        assert!(article_title(url).is_none(), "{url}");
    }
}

#[test]
fn lead_links_skip_templates_references_files_and_section_targets() {
    let text = "{{Infobox|members=[[Box Member]] {{small|[[Nested]]}}}}\n[[File:A.jpg|thumb]]\n\
        <!-- [[Hidden]] --><ref name=a>[[Cited]]</ref><ref name=b />The '''Band''' had \
        [[Ana Ruiz]], [[Bo Diaz (singer)|Bo Diaz]] and [[Other#Part|part]].";
    assert_eq!(
        lead_links(text),
        [
            ("Ana Ruiz".to_owned(), "Ana Ruiz".to_owned()),
            ("Bo Diaz (singer)".to_owned(), "Bo Diaz".to_owned()),
        ]
    );
}

fn item(kind: &str, occupations: &[&str], mbids: &[&str], discogs: &[&str]) -> Value {
    let claim = |value: Value| json!({"rank":"normal","mainsnak":{"datavalue":{"value":value}}});
    let items = |ids: &[&str]| {
        ids.iter()
            .map(|id| claim(json!({"id":id})))
            .collect::<Vec<_>>()
    };
    let strings = |ids: &[&str]| ids.iter().map(|id| claim(json!(id))).collect::<Vec<_>>();
    json!({"claims":{"P31":items(&[kind]),"P106":items(occupations),
        "P434":strings(mbids),"P1953":strings(discogs)}})
}

#[test]
fn only_identified_musical_artists_get_a_catalog_artist() {
    let artist = |entity: Value| musical_artist(&entity).map(|artist| (artist.provider, artist.id));
    let mbid = Some(("musicbrainz".to_owned(), MBID.to_owned()));
    let discogs = Some(("discogs".to_owned(), "42".to_owned()));
    assert_eq!(
        artist(item("Q5", &["Q33999", "Q177220"], &[MBID], &["42"])),
        mbid
    );
    assert_eq!(artist(item("Q215380", &[], &[], &["42"])), discogs);
    // Two MusicBrainz ids are ambiguous; the single Discogs id still identifies.
    let other = "db4da9ba-c52b-4df9-876f-7c6db3582256";
    assert_eq!(
        artist(item("Q5", &["Q639669"], &[MBID, other], &["42"])),
        discogs
    );
    // An actor with a MusicBrainz id, a musician without ids, a place.
    assert_eq!(artist(item("Q5", &["Q33999"], &[MBID], &["42"])), None);
    assert_eq!(artist(item("Q5", &["Q639669"], &[], &[])), None);
    assert_eq!(artist(item("Q515", &[], &[], &[])), None);
    assert_eq!(artist(json!(null)), None);
}

#[test]
fn a_link_must_name_the_article_it_opens() {
    let links = [
        ("Ana Ruiz", "Ana Ruiz"),
        ("bo diaz", "Bo Diaz"),
        ("Ed Ray", "Ed Ray"),
        ("Cy Moss", "Cy Moss"),
        ("Big Label", "their label"),
        ("The Band", "The Band"),
    ]
    .map(|(target, label)| (target.to_owned(), label.to_owned()));
    let page = |title: &str, item: &str| json!({"title":title,"pageprops":{"wikibase_item":item}});
    let pages = json!({"query":{
        "normalized":[{"from":"bo diaz","to":"Bo diaz"}],
        "redirects":[{"from":"Bo diaz","to":"Bo Diaz (singer)"},
            // A member redirected to their band must not open the band.
            {"from":"Ed Ray","to":"The Rays"},
            {"from":"Cy Moss","to":"Cy Moss Trio","tofragment":"Cy"}],
        "pages":[page("Ana Ruiz", "Q1"), page("Bo Diaz (singer)", "Q2"), page("The Rays", "Q3"),
            page("Cy Moss Trio", "Q4"), page("Big Label", "Q5"), page("The Band", "Q6")]}});
    let found: Vec<_> = link_targets(&links, "The Band", &pages)
        .into_iter()
        .map(|target| (target.text, target.name, target.item))
        .collect();
    assert_eq!(
        found,
        [("Ana Ruiz", "Ana Ruiz", "Q1"), ("Bo Diaz", "Bo Diaz", "Q2")].map(|(text, name, item)| (
            text.to_owned(),
            name.to_owned(),
            item.to_owned()
        ))
    );
}

#[tokio::test]
async fn a_cached_result_needs_no_request() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::test_support::open_store(&directory.path().join("db")).unwrap());
    let service = ArtistService::new(store.clone()).unwrap();
    let cached =
        json!([{"text":"Ana","name":"Ana Ruiz","artist":{"provider":"discogs","id":"42"}}]);
    store
        .set_provider_cache(CACHE, &cache_key("The Band\0Ana sang."), &cached, 60)
        .unwrap();
    let links = service
        .resolve_artist_biography_links("https://en.wikipedia.org/wiki/The_Band", "Ana sang.")
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(links).unwrap(), cached);
}
