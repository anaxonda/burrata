use super::*;
use axum::{body::Body, http::StatusCode, response::Response, routing::get, Router};

const FIRST: &str = "\
abattre\tVerb\t\tto knock down
aimer\t!Verb\t\tJ’\x02aime\x02 bien.\x1eI \x02like\x02 it.\x1fSans traduction.
aimer\t#Verb\t\tinfinitive=:0\x1fpresent=1s:1;2s:2es;3s:1;1p:2ons;2p:2ez;3p:2ent\x1fpast participle=ms:2é;fs:2ée
aimer\tVerb\t\tto love\x1fto like
aime\tVerb\taimer\tfirst-person singular present of aimer
amour\tNoun\t\tlove\tmasculine";
const SECOND: &str = "\
j'aime\tNoun\t\ta like
belle\tAdjective\tbeau+\tfeminine singular of beau\x1fown meaning
boucle\tNoun\tboucla\t
boucla\tNoun\tboucle\t
cheval\t#Noun\t\t=p:1ux
cheval\tNoun\t\thorse\tmasculine
chevaux\tNoun\tcheval\tplural of cheval
été\tNoun\t\tsummer";

fn sorted(text: &str) -> String {
    let mut lines: Vec<_> = text.lines().collect();
    lines.sort_by_key(|line| line.split('\t').next().unwrap().as_bytes());
    lines.join("\n")
}

fn sample() -> Vec<u8> {
    sample_file("fr", &[&sorted(FIRST), &sorted(SECOND)])
}

fn host(code: &str, file: &[u8]) -> (tempfile::TempDir, Dictionaries) {
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir(data.path().join("dictionaries")).unwrap();
    std::fs::write(data.path().join(format!("dictionaries/{code}.dict")), file).unwrap();
    let dictionaries = Dictionaries::new(data.path());
    (data, dictionaries)
}

fn look(file: &[u8], word: &str) -> Result<Option<Found>, String> {
    host("fr", file).1.lookup("fr", word, &[], false)
}

#[test]
fn a_form_leads_to_its_base_word_with_table_and_examples() {
    let found = look(&sample(), "aime").unwrap().unwrap();
    assert_eq!(found.word, "aime");
    assert_eq!(found.entries[0].base.as_deref(), Some("aimer"));
    assert_eq!(
        found.entries[0].forms,
        ["first-person singular present of aimer"]
    );
    assert_eq!(found.senses[0].meanings, ["to love", "to like"]);
    assert_eq!(found.senses[0].of.as_deref(), Some("aimer"));
    let table = &found.tables[0];
    assert_eq!(
        (table.word.as_str(), &table.met[..]),
        ("aimer", &["aime".to_owned()][..])
    );
    assert_eq!(table.tenses[0].name, "present");
    assert_eq!(table.tenses[0].singular, [["aime"], ["aimes"], ["aime"]]);
    assert_eq!(table.tenses[0].plural, [["aimons"], ["aimez"], ["aiment"]]);
    assert_eq!(table.others[0].any, ["aimer"]);
    assert_eq!(found.examples[0].text, ["J’", "aime", " bien."]);
    assert_eq!(found.examples[0].translation.as_ref().unwrap()[1], "like");
    assert_eq!(found.examples[1].translation, None);
    assert_eq!(found.page, "https://en.wiktionary.org/wiki/aime#French");
}

#[test]
fn a_form_with_meanings_of_its_own_and_a_noun_with_only_a_plural() {
    let belle = look(&sample(), "belle").unwrap().unwrap();
    assert_eq!(belle.entries[0].forms, ["feminine singular of beau"]);
    assert_eq!(belle.senses[0].meanings, ["own meaning"]);
    let horses = look(&sample(), "chevaux").unwrap().unwrap();
    let group = &horses.tables[0].others[0];
    assert_eq!(
        (&group.singular, &group.plural),
        (
            &vec![vec!["cheval".to_owned()]],
            &vec![vec!["chevaux".to_owned()]]
        )
    );
    assert_eq!(horses.senses[0].gender.as_deref(), Some("masculine"));
}

#[test]
fn spelling_is_tried_exactly_then_in_lower_case_then_in_parts() {
    let word = |text: &str| look(&sample(), text).unwrap().map(|found| found.word);
    assert_eq!(word("AMOUR").as_deref(), Some("amour"));
    assert_eq!(word("l’amour").as_deref(), Some("amour"));
    assert_eq!(word("L'Amour").as_deref(), Some("amour"));
    assert_eq!(word("e\u{301}te\u{301}").as_deref(), Some("été"));
    assert_eq!(word("amoúr").as_deref(), Some("amour"));
    for missing in [
        "zzz",
        "",
        "!",
        "0",
        "aim",
        "\t",
        "aimer\tVerb",
        &"a".repeat(5000),
    ] {
        assert_eq!(word(missing), None, "{missing:.20}");
    }
    // A pronoun before a verb: the verb first, then what else is spelled like that.
    let like = look(&sample(), "J’aime").unwrap().unwrap();
    assert_eq!(
        (like.word.as_str(), like.senses[1].word.as_str()),
        ("aime", "j'aime")
    );
    // Two forms that name each other end.
    assert!(look(&sample(), "boucle")
        .unwrap()
        .unwrap()
        .senses
        .is_empty());
    // What is written together with the word goes first, when the dictionary has it.
    let (_data, host) = host("fr", &sample());
    let longer = ["amour toujours".to_owned(), "cheval".to_owned()];
    let found = host.lookup("fr", "amour", &longer, false).unwrap().unwrap();
    assert_eq!(found.word, "cheval");
}

#[test]
fn a_korean_noun_is_found_without_its_particles() {
    let file = sample_file("ko", &["너\tPronoun\t\tyou\n너르다\tAdjective\t\tto be wide\n너를\tAdjective\t너르다\t\n사\tNoun\t\tfour\n사랑\tNoun\t\tlove\n하\tVerb\t\tnot a noun"]);
    let (_data, host) = host("ko", &file);
    let words = |word: &str| {
        host.lookup("ko", word, &[], false).unwrap().map(|found| {
            found
                .senses
                .iter()
                .map(|s| s.word.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(words("사랑을").unwrap(), ["사랑"]);
    assert_eq!(words("사랑").unwrap(), ["사랑"]);
    assert_eq!(words("너를").unwrap(), ["너르다", "너"]);
    assert_eq!(words("사랑에만").unwrap(), ["사랑"]);
    assert_eq!(words("하는"), None);
}

#[test]
fn stress_and_length_marks_of_tables_do_not_hide_the_met_form() {
    let table = expand_table("a=s:0;p:!любви́", "любовь", "Noun", "любви", "ru");
    assert_eq!(table.met, ["любви́"]);
    let table = expand_table(
        "a=1s:!aime,!ɛm;2s:!/ɛm/,!aimes",
        "aimer",
        "Verb",
        "aime",
        "fr",
    );
    assert_eq!(
        table.tenses[0].singular,
        [["aime"], ["aimes"], [""; 1]].map(|c| c
            .iter()
            .filter(|f| !f.is_empty())
            .map(|f| f.to_string())
            .collect::<Vec<_>>())
    );
    let table = expand_table("a=1s:!amō", "amare", "Verb", "amo", "la");
    assert_eq!(table.met, ["amō"]);
    let table = expand_table("a=s:!esté", "estar", "Verb", "este", "es");
    assert!(table.met.is_empty());
}

#[test]
fn a_form_said_of_all_persons_fills_them_and_dual_forms_are_left_out() {
    let table = expand_table(
        "past=1s:!was;2s:!were;p:!were\x1fodd\x1fx=d:!two\x1fy=q",
        "be",
        "Verb",
        "",
        "en",
    );
    assert_eq!(
        table.tenses[0].singular,
        [vec!["was"], vec!["were"], vec![]]
    );
    assert_eq!(table.tenses[0].plural, [["were"], ["were"], ["were"]]);
    assert!(table.others.is_empty());
    assert_eq!(drop_last("été", 1), "ét");
    assert_eq!(drop_last("été", 9), "");
    let many = format!("a=:{}", "0x,".repeat(50_000));
    assert_eq!(
        expand_table(&many, "b", "Noun", "", "en").others[0].any,
        ["bx"]
    );
    assert_eq!(
        expand_form("99999999999999999999999x", "word").unwrap(),
        "x"
    );
}

#[test]
fn every_cut_of_a_file_is_an_error_or_an_answer() {
    let whole = sample();
    for length in 0..whole.len() {
        let _ = look(&whole[..length], "chevaux");
    }
    assert!(look(&whole[..whole.len() - 1], "chevaux").is_err());
    // Every single changed byte.
    for at in 0..whole.len() {
        let mut changed = whole.clone();
        changed[at] ^= 0xff;
        let _ = look(&changed, "aime");
        let _ = look(&changed, "chevaux");
    }
}

#[test]
fn wrong_lengths_and_offsets_are_refused_before_anything_is_read() {
    let part = deflated(b"a\tNoun\t\tb");
    let with = |start: u64, length: u64| {
        file_of(
            &format!(r#"{{"lang":"fr","parts":[["a",{start},{length}]]}}"#),
            &part,
        )
    };
    let size = part.len() as u64;
    assert!(look(&with(0, size), "a").unwrap().is_some());
    for (start, length) in [
        (1, size),
        (0, size + 1),
        (u64::MAX, 1),
        (u64::MAX, u64::MAX),
        (0, u64::MAX),
        (1 << 40, 0),
    ] {
        assert_eq!(
            look(&with(start, length), "a").unwrap_err(),
            DAMAGED,
            "{start} {length}"
        );
    }
    let mut long_index = with(0, size);
    long_index[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(look(&long_index, "a").unwrap_err(), DAMAGED);
    for index in [
        r#"{"lang":"fr","parts":[]}"#,
        r#"{"lang":"fr","parts":[["b",0,1],["a",0,1]]}"#,
        r#"{"lang":"fr","parts":[["a",-1,1]]}"#,
        r#"{"lang":"fr"}"#,
        "[]",
        "",
    ] {
        assert_eq!(
            look(&file_of(index, &part), "a").unwrap_err(),
            DAMAGED,
            "{index}"
        );
    }
    let many = format!(
        r#"{{"lang":"fr","parts":[{}["a",0,1]]}}"#,
        r#"["a",0,1],"#.repeat(MAX_PARTS)
    );
    assert_eq!(look(&file_of(&many, &part), "a").unwrap_err(), DAMAGED);
}

#[test]
fn data_that_inflates_without_end_is_stopped() {
    let bomb = deflated(&vec![b'a'; 100 << 20]);
    assert!((bomb.len() as u64) < MAX_PART);
    let index = format!(r#"{{"lang":"fr","parts":[["a",0,{}]]}}"#, bomb.len());
    assert_eq!(look(&file_of(&index, &bomb), "a").unwrap_err(), DAMAGED);
    // The same as the index.
    let file = [MAGIC.as_slice(), &(bomb.len() as u32).to_le_bytes(), &bomb].concat();
    assert_eq!(look(&file, "a").unwrap_err(), DAMAGED);
}

#[test]
fn only_known_languages_name_a_file() {
    let (data, host) = host("fr", &sample());
    std::fs::write(data.path().join("secret.dict"), sample()).unwrap();
    for code in ["../secret", "FR", "", "fr/../fr", "xx", "/etc/passwd"] {
        assert!(host.lookup(code, "aime", &[], false).is_err(), "{code}");
        assert!(host.remove(code).is_err(), "{code}");
        assert!(host.start_download(code).is_err(), "{code}");
        assert!(!host.installed(code), "{code}");
    }
    assert!(host.installed("fr") && !host.installed("de"));
    let listed = host.list();
    assert_eq!(listed.iter().filter(|one| one.installed).count(), 1);
    assert!(listed.iter().all(|one| one.bytes > 0));
    assert!(host.remove("fr").unwrap());
    assert!(!host.remove("fr").unwrap());
    assert!(data.path().join("secret.dict").exists());
}

// ---- downloads, from a server of the test

async fn served(answer: fn() -> Response) -> (tempfile::TempDir, Dictionaries) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let routes = Router::new().route("/fr.dict", get(move || async move { answer() }));
        axum::serve(listener, routes).await.unwrap();
    });
    let data = tempfile::tempdir().unwrap();
    let host = Dictionaries::with_source(data.path(), &source);
    (data, host)
}

async fn finished(host: &Dictionaries) -> Listed {
    for _ in 0..2000 {
        let listed = host
            .list()
            .into_iter()
            .find(|one| one.language == "fr")
            .unwrap();
        if !matches!(listed.download, Some(Progress { error: None, .. })) {
            return listed;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the download did not end");
}

fn files(data: &tempfile::TempDir) -> Vec<String> {
    std::fs::read_dir(data.path().join("dictionaries"))
        .map(|all| {
            all.map(|f| f.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_download_is_checked_and_then_there() {
    let (data, host) = served(|| Response::new(Body::from(sample()))).await;
    assert!(host.start_download("fr").unwrap());
    assert!(!host.start_download("fr").unwrap(), "one at a time");
    assert!(host.remove("fr").is_err(), "not while it runs");
    let listed = finished(&host).await;
    assert_eq!((listed.installed, listed.download), (true, None));
    assert_eq!(listed.bytes, sample().len() as u64);
    assert_eq!(files(&data), ["fr.dict"]);
    assert!(host.lookup("fr", "aime", &[], false).unwrap().is_some());
    assert!(!host.start_download("fr").unwrap(), "already there");
}

#[tokio::test]
async fn a_download_that_is_wrong_leaves_nothing() {
    let answers: [(&str, fn() -> Response); 7] = [
        ("answered 404", || {
            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty())
                .unwrap()
        }),
        ("answered 302", || {
            Response::builder()
                .status(302)
                .header("location", "/other")
                .body(Body::empty())
                .unwrap()
        }),
        ("larger than", || {
            Response::builder()
                .header("content-length", MAX_FILE + 1)
                .body(Body::from_stream(futures_util::stream::pending::<
                    Result<Vec<u8>, std::io::Error>,
                >()))
                .unwrap()
        }),
        // Without a length: stopped where the limit is.
        ("larger than", || {
            let mut chunk = MAGIC.to_vec();
            chunk.resize(1 << 20, 0);
            let chunks =
                futures_util::stream::repeat_with(move || Ok::<_, std::io::Error>(chunk.clone()));
            Response::new(Body::from_stream(chunks))
        }),
        ("not a dictionary", || {
            Response::new(Body::from("<html>sign in</html>"))
        }),
        ("damaged", || {
            Response::new(Body::from(sample_file("de", &["a\tNoun\t\tb"])))
        }),
        ("damaged", || {
            let mut file = sample();
            file.truncate(file.len() - 5);
            Response::new(Body::from(file))
        }),
    ];
    for (reason, answer) in answers {
        let (data, host) = served(answer).await;
        assert!(host.start_download("fr").unwrap());
        let listed = finished(&host).await;
        let error = listed.download.unwrap().error.unwrap();
        assert!(error.contains(reason), "{reason}: {error}");
        assert!(!listed.installed);
        assert!(files(&data).is_empty(), "{reason}: {:?}", files(&data));
        assert!(host.start_download("fr").unwrap(), "it can be tried again");
    }
}

/// Looks up real files: BURRATA_DICTIONARIES is a folder that has `dictionaries/<code>.dict`,
/// BURRATA_DICTIONARY_WORDS a file of lines "code TAB word". Prints one JSON object a line.
#[test]
#[ignore = "needs downloaded dictionaries"]
fn real_dictionaries() {
    let host = Dictionaries::new(Path::new(&std::env::var("BURRATA_DICTIONARIES").unwrap()));
    let words =
        std::fs::read_to_string(std::env::var("BURRATA_DICTIONARY_WORDS").unwrap()).unwrap();
    for line in words.lines() {
        let (code, word) = line.split_once('\t').unwrap();
        let start = std::time::Instant::now();
        let found = host.lookup(code, word, &[], false).unwrap();
        let micros = start.elapsed().as_micros();
        println!(
            "{}",
            serde_json::json!({"code": code, "asked": word, "micros": micros, "found": found})
        );
    }
}
