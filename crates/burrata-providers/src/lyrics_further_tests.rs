//! Synthetic answers only: no recognizer, no AI service, no network.
use super::*;
use crate::{
    connections::LyricsTranslationProvider,
    lyrics::TEST_ENDPOINTS,
    lyrics_translation::{ChatCompletionHttpResponse, ChatTransportFailure},
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// A lyrics database that answers any request naming `knows` with `record`.
async fn database(knows: &'static str, record: Value) -> (Url, Url) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let record = record.clone();
            tokio::spawn(async move {
                let mut head = vec![0; 8192];
                let read = stream.read(&mut head).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&head[..read]).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or_default();
                let search = path.starts_with("/api/search");
                let (status, body) = match (path.contains(knows), search) {
                    (true, true) => (200, json!([record]).to_string()),
                    (true, false) => (200, record.to_string()),
                    (false, true) => (200, "[]".into()),
                    (false, false) => (404, "{}".into()),
                };
                let reply = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    (
        Url::parse(&format!("{base}/api/get")).unwrap(),
        Url::parse(&format!("{base}/api/search")).unwrap(),
    )
}

fn row(title: &str, artist: &str, duration: f64) -> Value {
    json!({"trackName":title,"artistName":artist,"albumName":null,"duration":duration,
        "instrumental":false,"plainLyrics":"la la","syncedLyrics":"[00:01.00]la\n[00:02.00]la"})
}

fn request(title: &str, artist: &str) -> LyricsRequest {
    LyricsRequest {
        track_name: title.into(),
        artist_name: artist.into(),
        album_name: None,
        duration_seconds: 184.,
    }
}

fn nothing(scope: &str) -> Document {
    Document {
        more: false,
        can_identify: false,
        pasted_text: None,
        document: lyrics::response("notFound"),
        scope_id: scope.into(),
        candidates: Vec::new(),
        selection_notice: None,
    }
}

fn store(directory: &tempfile::TempDir) -> Arc<Store> {
    Arc::new(crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap())
}

struct Answers {
    replies: Mutex<Vec<&'static str>>,
    asked: Mutex<Vec<String>>,
}
#[async_trait::async_trait]
impl ChatCompletionTransport for Answers {
    async fn post(
        &self,
        _url: Url,
        _api_key: String,
        body: Vec<u8>,
        _max: usize,
    ) -> Result<ChatCompletionHttpResponse, ChatTransportFailure> {
        self.asked
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&body).into_owned());
        let mut replies = self.replies.lock().unwrap();
        let content = if replies.is_empty() {
            "{}"
        } else {
            replies.remove(0)
        };
        Ok(ChatCompletionHttpResponse {
            status: 200,
            retry_after: None,
            content_length: None,
            body: json!({"choices":[{"message":{"content":content}}]})
                .to_string()
                .into_bytes(),
        })
    }
}

fn ai(replies: &[&'static str]) -> (AiAccess, Arc<Answers>) {
    let answers = Arc::new(Answers {
        replies: Mutex::new(replies.to_vec()),
        asked: Mutex::default(),
    });
    let connection = LyricsTranslationConnection {
        provider: LyricsTranslationProvider::OpenaiCompatible,
        base_url: "https://ai.example/v1".into(),
        model: "test/model".into(),
        target_language: "English".into(),
        api_key: "key".into(),
    };
    let access = AiAccess {
        connection,
        transport: answers.clone(),
        status: Arc::new(MatchingStatus::default()),
    };
    (access, answers)
}

/// Counts how often it was listened, and hears `heard`.
async fn hear(count: &AtomicUsize, heard: Option<(&str, &str)>) -> Result<Option<Heard>, String> {
    count.fetch_add(1, Ordering::SeqCst);
    Ok(heard.map(|(title, artist)| Heard {
        title: title.into(),
        artist: artist.into(),
    }))
}

#[test]
fn file_and_upload_names_are_doubtful_and_ordinary_names_are_not() {
    for (title, artist) in [
        ("01 - Song.mp3", "Somebody"),
        ("Somebody - Song (Official Video)", "Somebody"),
        ("Song", "Various Artists"),
        ("Song", "SomebodyVEVO"),
        ("Song", ""),
    ] {
        assert!(doubtful(title, artist), "{title} / {artist}");
    }
    assert!(!doubtful("Hälsa dem därhemma", "Lapp-Lisa"));
    assert!(!doubtful("99 Luftballons", "Nena"));
}

#[tokio::test]
async fn without_a_key_or_the_switch_nothing_is_tried_or_hinted() {
    let directory = tempfile::tempdir().unwrap();
    let count = AtomicUsize::new(0);
    for ask in [Ask::Nothing, Ask::Further, Ask::Identify] {
        let document = step(
            ask,
            nothing("neither"),
            &request("01 - Song.mp3", "Unknown"),
            None,
            None,
            &store(&directory),
            hear(&count, None),
        )
        .await;
        assert_eq!(document.document.status, "notFound");
        assert!(!document.more && !document.can_identify);
        let sent = serde_json::to_value(&document).unwrap();
        assert!(sent.get("more").is_none() && sent.get("canIdentify").is_none());
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn shazam_listens_once_by_itself_only_to_a_doubtful_name() {
    let directory = tempfile::tempdir().unwrap();
    let store = store(&directory);
    let count = AtomicUsize::new(0);
    let endpoints = database("Right+Song", row("Right Song", "Somebody", 184.)).await;
    TEST_ENDPOINTS
        .scope(endpoints, async {
            // An ordinary name waits for the person.
            let ordinary = request("Right Sonng", "Somebody");
            for ask in [Ask::Nothing, Ask::Further] {
                let document = step(
                    ask,
                    nothing("ordinary"),
                    &ordinary,
                    Some("file-1"),
                    None,
                    &store,
                    hear(&count, None),
                )
                .await;
                assert!(document.can_identify && !document.more);
            }
            assert_eq!(count.load(Ordering::SeqCst), 0);
            let asked = step(
                Ask::Identify,
                nothing("ordinary"),
                &ordinary,
                Some("file-1"),
                None,
                &store,
                hear(&count, Some(("Right Song", "Somebody"))),
            )
            .await;
            assert_eq!(asked.document.status, "synced");
            assert_eq!(count.load(Ordering::SeqCst), 1);

            // A doubtful one is heard when the lyrics are open, and remembered.
            let doubtful = request("track 03", "Somebody");
            let first = step(
                Ask::Nothing,
                nothing("doubtful"),
                &doubtful,
                Some("file-2"),
                None,
                &store,
                hear(&count, None),
            )
            .await;
            assert!(first.more);
            for _ in 0..2 {
                let document = step(
                    Ask::Further,
                    nothing("doubtful"),
                    &doubtful,
                    Some("file-2"),
                    None,
                    &store,
                    hear(&count, Some(("Right Song", "Somebody"))),
                )
                .await;
                assert_eq!(document.document.status, "synced");
            }
            assert_eq!(count.load(Ordering::SeqCst), 2);

            // A miss is remembered too.
            let unknown = request("track 04", "Somebody");
            for _ in 0..2 {
                let document = step(
                    Ask::Further,
                    nothing("miss"),
                    &unknown,
                    Some("file-3"),
                    None,
                    &store,
                    hear(&count, None),
                )
                .await;
                assert!(!document.can_identify);
            }
            assert_eq!(count.load(Ordering::SeqCst), 3);
        })
        .await;
}

#[tokio::test]
async fn a_different_song_shazam_hears_is_only_offered() {
    let directory = tempfile::tempdir().unwrap();
    let count = AtomicUsize::new(0);
    let endpoints = database("Another", row("Another Tune", "Stranger", 184.)).await;
    let document = TEST_ENDPOINTS
        .scope(
            endpoints,
            step(
                Ask::Further,
                nothing("different"),
                &request("track 09", "Somebody"),
                Some("file-4"),
                None,
                &store(&directory),
                hear(&count, Some(("Another Tune", "Stranger"))),
            ),
        )
        .await;
    assert_eq!(document.document.status, "notFound");
    assert_eq!(
        document.candidates[0].explanation,
        "Shazam heard a different song: Another Tune by Stranger"
    );
    assert!(!document.candidates[0].has_synced);
}

#[tokio::test]
async fn ai_gives_other_search_words_and_the_words_come_from_the_database() {
    let directory = tempfile::tempdir().unwrap();
    let store = store(&directory);
    let count = AtomicUsize::new(0);
    let endpoints = database("Proposed", row("Proposed Title", "Somebody", 185.)).await;
    let song = request("Skrivet Annorlunda", "Somebody");
    TEST_ENDPOINTS
        .scope(endpoints, async {
            let (access, answers) = ai(&[
                r#"{"searches":[{"title":"Proposed Title","artist":"Somebody"}],"lyrics":"invented"}"#,
            ]);
            let first = step(
                Ask::Nothing,
                nothing("ai-search"),
                &song,
                None,
                Some(access),
                &store,
                hear(&count, None),
            )
            .await;
            assert!(first.more);
            assert!(answers.asked.lock().unwrap().is_empty(), "the first answer never waits");

            let (access, answers) = ai(&[
                r#"{"searches":[{"title":"Proposed Title","artist":"Somebody"}],"lyrics":"invented"}"#,
            ]);
            let found = step(
                Ask::Further,
                nothing("ai-search"),
                &song,
                None,
                Some(access),
                &store,
                hear(&count, None),
            )
            .await;
            assert_eq!(found.document.status, "synced");
            assert_eq!(found.document.lines.as_ref().map(Vec::len), Some(2));
            assert_eq!(answers.asked.lock().unwrap().len(), 1);

            // The answer is remembered.
            let (access, answers) = ai(&[]);
            let again = step(
                Ask::Further,
                nothing("ai-search"),
                &song,
                None,
                Some(access),
                &store,
                hear(&count, None),
            )
            .await;
            assert_eq!(again.document.status, "synced");
            assert!(answers.asked.lock().unwrap().is_empty());
        })
        .await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn words_ai_picks_from_another_performer_stay_a_choice() {
    let directory = tempfile::tempdir().unwrap();
    let count = AtomicUsize::new(0);
    let endpoints = database("Gemensam", row("Gemensam Visa", "Annan Person", 200.)).await;
    let (access, answers) = ai(&[
        r#"{"searches":[{"title":"Gemensam Visa","artist":""}]}"#,
        r#"{"match":1}"#,
    ]);
    let document = TEST_ENDPOINTS
        .scope(
            endpoints,
            step(
                Ask::Further,
                nothing("ai-pick"),
                &request("Gemensam Visan", "Somebody"),
                None,
                Some(access),
                &store(&directory),
                hear(&count, None),
            ),
        )
        .await;
    assert_eq!(answers.asked.lock().unwrap().len(), 2);
    assert_eq!(document.document.status, "notFound");
    assert_eq!(
        document.candidates[0].explanation,
        "AI matching suggests words from another recording: Annan Person"
    );
}

#[test]
fn a_track_number_is_no_title() {
    for title in ["Track02", "05 - ", "track 9", "Audio"] {
        assert_eq!(real_title(title), None, "{title}");
    }
    assert_eq!(
        real_title("05 - Santa Maria").as_deref(),
        Some("Santa Maria")
    );
    assert_eq!(
        real_title("99 Luftballons").as_deref(),
        Some("99 Luftballons")
    );
}

#[tokio::test]
async fn ai_is_never_asked_about_a_placeholder_title() {
    let directory = tempfile::tempdir().unwrap();
    let count = AtomicUsize::new(0);
    for ask in [Ask::Nothing, Ask::Further] {
        let (access, answers) = ai(&[]);
        let document = step(
            ask,
            nothing("placeholder"),
            &request("Track02", "Somebody"),
            None,
            Some(access),
            &store(&directory),
            hear(&count, None),
        )
        .await;
        assert!(!document.more);
        assert!(answers.asked.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn records_already_found_are_picked_from_first_and_a_much_shorter_one_is_a_choice() {
    let directory = tempfile::tempdir().unwrap();
    let count = AtomicUsize::new(0);
    let mut document = nothing("seen-first");
    offer(
        &mut document,
        serde_json::from_value(row("Kind Of Song", "Somebody", 100.)).unwrap(),
        "5",
        "Found".into(),
    );
    let (access, answers) = ai(&[r#"{"match":1}"#]);
    let found = step(
        Ask::Further,
        document,
        &request("Kind Song", "Somebody"),
        None,
        Some(access),
        &store(&directory),
        hear(&count, None),
    )
    .await;
    assert_eq!(answers.asked.lock().unwrap().len(), 1);
    assert_eq!(found.document.status, "notFound");
    assert_eq!(found.candidates[0].id, AI_CHOICE);
}

#[tokio::test]
async fn shazam_comes_before_ai_and_ai_is_not_asked_once_it_found_words() {
    let directory = tempfile::tempdir().unwrap();
    let count = AtomicUsize::new(0);
    let endpoints = database("Right+Song", row("Right Song", "Somebody", 184.)).await;
    let (access, answers) = ai(&[]);
    let document = TEST_ENDPOINTS
        .scope(
            endpoints,
            step(
                Ask::Further,
                nothing("both"),
                &request("track 11", "Somebody"),
                Some("file-5"),
                Some(access),
                &store(&directory),
                hear(&count, Some(("Right Song", "Somebody"))),
            ),
        )
        .await;
    assert_eq!(document.document.status, "synced");
    assert!(answers.asked.lock().unwrap().is_empty());
}

#[test]
fn only_the_whole_song_playing_here_can_be_listened_to() {
    let playing = json!({"engine":"native","status":"playing","chapter":null,
        "track":{"id":"a","provider":"local"}});
    assert_eq!(playing_here(&playing, Some("a")), Some("a"));
    // A guest's browser, another song, a pause and radio.
    assert_eq!(playing_here(&Value::Null, Some("a")), None);
    assert_eq!(playing_here(&playing, Some("b")), None);
    let mut paused = playing.clone();
    paused["status"] = "paused".into();
    assert_eq!(playing_here(&paused, Some("a")), None);
    let mut radio = playing;
    radio["track"]["provider"] = "radio".into();
    assert_eq!(playing_here(&radio, Some("a")), None);
}

/// A song playing here with a doubtful name, for which the ordinary sources found nothing.
fn not_found_while_playing(id: &str) -> (Value, Document) {
    let snapshot = json!({"engine":"native","status":"playing","chapter":null,
        "track":{"id":id,"provider":"local","title":"track 21","artist":"Somebody","durationSeconds":184.0}});
    let (scope, _, _) = lyrics_discovery::context(&snapshot, None).unwrap();
    let document = nothing(&scope);
    // The ordinary answer, so that the test asks no service.
    lyrics_discovery::keep_shown(&document);
    (snapshot, document)
}

#[tokio::test]
async fn the_answer_is_the_old_one_with_nothing_set_up_and_for_whoever_may_not_spend() {
    let directory = tempfile::tempdir().unwrap();
    let store = store(&directory);
    let artists = crate::artists::ArtistService::new(store.clone()).unwrap();
    let connections = Arc::new(ConnectionManager::new(store.clone()));
    let count = AtomicUsize::new(0);
    let (snapshot, old) = not_found_while_playing("spend");
    let old = serde_json::to_value(&old).unwrap();
    let call = |ask, may_spend| {
        lyrics_for(
            ask,
            may_spend,
            &snapshot,
            None,
            &store,
            &artists,
            &connections,
            hear(&count, None),
        )
    };
    // No AI key and Shazam off.
    for ask in [Ask::Nothing, Ask::Further, Ask::Identify] {
        let document = call(ask, true).await;
        assert!(!document.more && !document.can_identify);
        assert_eq!(serde_json::to_value(&document).unwrap(), old);
    }
    let mut settings = store.settings().unwrap();
    settings.radio_lyrics_timing = true;
    store.save_settings(&settings).unwrap();
    // A guest or a read-only credential, with Shazam on.
    for ask in [Ask::Nothing, Ask::Further, Ask::Identify] {
        let document = call(ask, false).await;
        assert_eq!(serde_json::to_value(&document).unwrap(), old);
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
    // The owner is heard, so the switch above did count.
    call(Ask::Further, true).await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_daily_limit_of_ai_questions_stops_quietly() {
    let directory = tempfile::tempdir().unwrap();
    let store = store(&directory);
    for _ in 0..AI_PER_DAY {
        assert!(store.spend_lyrics_match(AI_PER_DAY).unwrap());
    }
    assert!(!store.spend_lyrics_match(AI_PER_DAY).unwrap());
    let count = AtomicUsize::new(0);
    let (access, answers) = ai(&[]);
    let document = step(
        Ask::Further,
        nothing("limit"),
        &request("Some Song", "Somebody"),
        None,
        Some(access),
        &store,
        hear(&count, None),
    )
    .await;
    assert!(answers.asked.lock().unwrap().is_empty());
    assert_eq!(document.document.status, "notFound");
    assert!(document.selection_notice.is_none() && document.candidates.is_empty());
}
