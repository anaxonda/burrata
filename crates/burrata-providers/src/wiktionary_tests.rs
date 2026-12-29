use super::*;
use serde_json::json;
use std::io::{Read, Write};

fn form(text: &str, base: &str) -> Value {
    json!({"definition": format!("<span class=\"form-of-definition\"><a href=\"/wiki/Appendix:Glossary#x\">{text}</a> of <span class=\"form-of-definition-link\"><i lang=\"fr\"><a href=\"/wiki/{base}#French\">x</a></i></span></span>")})
}

/// Serves these pages (status, body) by title and tells what was asked.
fn serve(pages: Vec<(&'static str, u16, String)>) -> (Source, std::sync::mpsc::Receiver<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = Url::parse(&format!("http://{}/d/", listener.local_addr().unwrap())).unwrap();
    let (tell, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut got = [0; 2048];
            let count = stream.read(&mut got).unwrap();
            let head = String::from_utf8_lossy(&got[..count]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default();
            let title = decoded(path.trim_start_matches("/d/"));
            let (status, body) = pages
                .iter()
                .find(|(page, _, _)| *page == title)
                .map_or((404, "{}"), |(_, status, body)| (*status, body.as_str()));
            let retry = if title == "busy" {
                "Retry-After: 900\r\n"
            } else {
                ""
            };
            let _ = tell.send(title);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\n{retry}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let source = Source {
        client: client().unwrap(),
        address,
        traffic: Box::leak(Box::default()),
        guest: None,
    };
    (source, asked)
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|one| (*one).to_owned()).collect()
}

#[tokio::test]
async fn a_form_leads_to_the_meanings_of_its_base_word() {
    let suis = json!({
        "en": [{"partOfSpeech": "Noun", "language": "English", "definitions": [{"definition": "no"}]}],
        "fr": [{"partOfSpeech": "Verb", "language": "French", "definitions": [
            {"definition": form("first-person singular", "%C3%AAtre")["definition"],
             "parsedExamples": [{"example": "Je <b>suis</b> là.", "translation": "I <b>am</b> here."}]}
        ]}]
    });
    let etre = json!({"fr": [
        {"partOfSpeech": "Noun", "language": "French", "definitions": [{"definition": "a being"}]},
        {"partOfSpeech": "Verb", "language": "French", "definitions": [
            {"definition": "<a href=\"/wiki/be\">to be</a><ol><li>nested</li></ol><sup>1</sup> <i>(<a href=\"/wiki/Template:rfv\">verify</a>)</i>"},
            {"definition": ""}
        ]}
    ]});
    let (source, asked) = serve(vec![
        ("suis", 200, suis.to_string()),
        ("être", 200, etre.to_string()),
    ]);
    let found = source
        .find("fr", "French", words(&["Suis", "suis"]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        asked.try_iter().collect::<Vec<_>>(),
        ["Suis", "suis", "être"]
    );
    assert_eq!(found.word, "suis");
    assert_eq!(found.entries[0].base.as_deref(), Some("être"));
    assert_eq!(found.entries[0].forms, ["first-person singular of x"]);
    assert_eq!(found.senses.len(), 1);
    assert_eq!(found.senses[0].word, "être");
    assert_eq!(found.senses[0].meanings, ["to be"]);
    assert_eq!(found.examples[0].text, ["Je ", "suis", " là."]);
    assert_eq!(found.page, "https://en.wiktionary.org/wiki/suis#French");
}

#[test]
fn listed_forms_belong_to_the_word_named_before_them() {
    let one = |text: &str| json!({"definition": format!("<span class=\"form-of-definition\">{text}</span>")});
    let mut named = form("inflection", "aimer");
    named["definition"] = json!(format!(
        "{}:<ol><li>first</li></ol>",
        named["definition"].as_str().unwrap()
    ));
    let page = parse(
        &json!({"fr": [
            {"partOfSpeech": "Verb", "definitions": [named, one("first-person singular"), one("imperative")]},
            {"partOfSpeech": "Noun", "definitions": [form("archaic spelling", "autre")]},
            {"partOfSpeech": "Symbol", "language": "Translingual", "definitions": [{"definition": "x"}]}
        ]}),
        "fr",
    );
    assert_eq!(page.parts.len(), 2);
    assert_eq!(page.parts[0].base.as_deref(), Some("aimer"));
    assert_eq!(page.parts[0].texts, ["first-person singular", "imperative"]);
    // A note on spelling is what the word means, not a form to follow.
    assert_eq!(page.parts[1].base, None);
    for odd in [
        json!(null),
        json!([]),
        json!({"fr": 1}),
        json!({"fr": [{"definitions": [7, {}]}]}),
    ] {
        assert!(parse(&odd, "fr").parts.is_empty());
    }
    assert!(plain(&Html::parse_fragment(&"word ".repeat(100))).len() < 190);
}

#[tokio::test]
async fn only_a_missing_page_means_no_such_word() {
    let (source, asked) = serve(vec![
        ("busy", 429, String::new()),
        ("odd", 200, "<html>".into()),
    ]);
    assert_eq!(source.find("fr", "French", words(&["zzz"])).await, Ok(None));
    assert!(source.find("fr", "French", words(&["odd"])).await.is_err());
    asked.try_iter().count();
    // A refusal stops retries and the next word is not even asked for.
    let refused = source.find("fr", "French", words(&["busy"])).await;
    assert_eq!(refused.unwrap_err(), BUSY);
    assert!(
        source.traffic.lock().unwrap().resting.unwrap() > Instant::now() + Duration::from_secs(890)
    );
    assert_eq!(source.find("fr", "French", words(&["zzz"])).await, Ok(None));
    assert!(source.find("fr", "French", words(&["new"])).await.is_err());
    assert_eq!(asked.try_iter().collect::<Vec<_>>(), ["busy"]);
}

#[tokio::test]
async fn guest_page_limits_leave_room_for_the_owner() {
    let (mut source, asked) = serve(vec![]);
    source.guest = Some("first".into());
    assert_eq!(
        source
            .find("fr", "French", words(&["a", "b", "c", "d", "e"]))
            .await,
        Err(BUSY.into())
    );
    source.guest = Some("second".into());
    assert_eq!(
        source
            .find("fr", "French", words(&["a", "b", "c", "d"]))
            .await,
        Ok(None)
    );
    assert_eq!(
        source.find("fr", "French", words(&["f", "g", "h"])).await,
        Err(BUSY.into())
    );
    source.guest = None;
    assert_eq!(
        source.find("fr", "French", words(&["owner"])).await,
        Ok(None)
    );
    assert_eq!(
        asked.try_iter().collect::<Vec<_>>(),
        ["a", "b", "c", "d", "f", "g", "owner"]
    );
}

#[test]
fn elisions_capitals_and_particles_are_tried_in_a_useful_order() {
    let of = |code, word: &str| titles(code, word, &[], false);
    assert_eq!(of("fr", "L’homme"), ["homme", "L'homme", "l'homme"]);
    assert_eq!(of("fr", "qu'il")[0], "il");
    assert_eq!(of("fr", "aujourd'hui"), ["aujourd'hui", "hui"]);
    assert_eq!(of("it", "dell'acqua"), ["dell'acqua", "acqua"]);
    assert_eq!(of("en", "i'm")[0], "i'm");
    assert_eq!(of("ko", "사랑을"), ["사랑을", "사랑", "사"]);
    assert_eq!(titles("de", "Liebe", &[], true), ["liebe", "Liebe"]);
    assert_eq!(
        titles("ja", "食べ", &words(&["食べた"]), false)[0],
        "食べた"
    );
    assert!(of("fr", "a\u{7}b").is_empty());
}

/// Asks the real Wiktionary for a few words.
#[tokio::test]
#[ignore = "Explicit check with a few requests to en.wiktionary.org"]
async fn live_words() {
    let list = std::env::var("BURRATA_LIVE_WORDS").unwrap_or_else(|_| "fr:aime".into());
    for one in list.split(',') {
        let (code, word) = one.split_once(':').unwrap();
        let started = Instant::now();
        let found = lookup(code, word, &[], false, None).await;
        let micros = started.elapsed().as_micros();
        println!(
            "{}",
            json!({"code": code, "asked": word, "micros": micros, "found": found.as_ref().ok(), "error": found.as_ref().err()})
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}
