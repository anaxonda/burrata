use super::*;
use crate::{
    acquisition::PreviewAudio,
    album_fallback::{self, AlbumFacts, AlbumLookup},
    connections::{ConnectionManager, LyricsTranslationProvider},
    playback_util::PlaybackDeadline,
};
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Song {
    Nested {
        #[serde(deserialize_with = "nested_track")]
        track: Track,
        expected: Option<Vec<String>>,
    },
    Flat(FlatSong),
}
fn nested_track<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Track, D::Error> {
    use serde::de::Error;
    let mut fields = serde_json::Map::<String, Value>::deserialize(input)?;
    if fields.contains_key("seconds")
        && !fields.contains_key("durationSeconds")
        && (fields.contains_key("release") || fields.contains_key("recording"))
    {
        return serde_json::from_value::<FlatSong>(Value::Object(fields))
            .map(|s| s.track())
            .map_err(D::Error::custom);
    }
    if fields.contains_key("seconds") && !fields.contains_key("durationSeconds") {
        let seconds = fields.remove("seconds").unwrap();
        fields.insert("durationSeconds".into(), seconds);
    }
    for key in ["id", "provider", "providerId", "sourceUrl"] {
        fields.entry(key).or_insert(json!(""));
    }
    fields.entry("favorite").or_insert(json!(false));
    serde_json::from_value(Value::Object(fields)).map_err(D::Error::custom)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlatSong {
    title: String,
    artist: String,
    seconds: u32,
    album: Option<String>,
    recording: Option<String>,
    release: Option<String>,
    isrc: Option<String>,
    version: Option<String>,
    expected: Option<Vec<String>>,
}
impl FlatSong {
    fn track(&self) -> Track {
        let provider_id = self.recording.clone().unwrap_or_default();
        let mb = crate::spotify_mb_crosswalk::valid_mbid(&provider_id);
        Track {
            id: if mb {
                format!("musicbrainz:{provider_id}")
            } else {
                "bench:1".into()
            },
            provider: if mb { "musicbrainz" } else { "bench" }.into(),
            source_url: if mb {
                format!("https://musicbrainz.org/recording/{provider_id}")
            } else {
                String::new()
            },
            provider_id,
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            duration_seconds: (self.seconds > 0).then_some(self.seconds as f64),
            version: self.version.clone(),
            isrc: self.isrc.clone(),
            provenance: json!({"releaseId":self.release}),
            ..Default::default()
        }
    }
}
impl Song {
    fn track(&self) -> Track {
        match self {
            Self::Nested { track, .. } => track.clone(),
            Self::Flat(song) => song.track(),
        }
    }
    pub fn identity(&self) -> Id {
        digest(&serde_json::to_vec(&self.track()).unwrap())
    }
}
pub struct Budget {
    transport: Arc<dyn ChatCompletionTransport>,
    answers: Mutex<BTreeMap<String, CachedAnswer>>,
    remaining: Mutex<u64>,
    reserve: u64,
    endpoint: String,
    models: [String; 2],
    enabled: bool,
    pub stopped: AtomicBool,
    pub halt: tokio::sync::Notify,
}
impl Budget {
    pub fn new(dollars: f64, reserve: f64) -> Result<Arc<Self>, String> {
        let enabled = dollars > 0.;
        if !dollars.is_finite() || dollars < 0. || !reserve.is_finite() || reserve < 0.0018 {
            return Err("Invalid AI budget or request allowance.".into());
        }
        let var = |key: &str| std::env::var(key).unwrap_or_default();
        let endpoint = var("MATCH_ENDPOINT");
        let models = [var("MATCH_LUNA"), var("MATCH_SOL")];
        if enabled
            && (models.iter().any(String::is_empty)
                || !url::Url::parse(&endpoint).is_ok_and(|u| {
                    u.scheme() == "https"
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none()
                }))
        {
            return Err(
                "Set MATCH_ENDPOINT to an HTTPS base URL and set MATCH_LUNA and MATCH_SOL.".into(),
            );
        }
        Ok(Arc::new(Self {
            transport: Arc::new(ReqwestChatCompletionTransport),
            answers: Default::default(),
            remaining: Mutex::new((dollars * 1e6).floor() as u64),
            reserve: (reserve * 1e6).ceil() as u64,
            endpoint,
            models,
            enabled,
            stopped: false.into(),
            halt: Default::default(),
        }))
    }
    pub fn load_answers(&self, answers: Vec<CachedAnswer>) {
        let mut cache = self.answers.lock().unwrap();
        for answer in answers {
            // An in-flight duplicate can leave a placeholder later in tape order.
            if !answer.unusable || !cache.contains_key(&answer.question) {
                cache.insert(answer.question.clone(), answer);
            }
        }
    }
    fn debit(&self) -> bool {
        let mut left = self.remaining.lock().unwrap();
        if *left < self.reserve {
            return false;
        }
        *left -= self.reserve;
        true
    }
}
impl Provider {
    fn name(self) -> &'static str {
        match self {
            Youtube => "youtube",
            Monochrome => "monochrome",
            Soundcloud => "soundcloud",
            Bandcamp => "bandcamp",
        }
    }
}
struct Catalog(Arc<Store>);
impl AlbumLookup for Catalog {
    fn album_of(&self, t: Track) -> BoxFuture<'static, Result<Option<AlbumFacts>, String>> {
        let store = self.0.clone();
        Box::pin(async move {
            let Some(id) = t.provenance["releaseId"].as_str() else {
                return Ok(None);
            };
            let release = crate::artists::ArtistService::new(store)?
                .musicbrainz_release_for_playback(id)
                .await?;
            let songs = crate::artists::parse_musicbrainz_release_tracks(
                &release,
                id,
                &format!("https://musicbrainz.org/release/{id}"),
                false,
                Some(&t.artist),
            );
            Ok(Some(AlbumFacts {
                title: t.album.unwrap_or_default(),
                artists: vec![t.artist],
                songs,
            }))
        })
    }
}
#[derive(Default)]
struct Memory {
    pages: BTreeMap<(Provider, Id), Vec<Candidate>>,
    candidates: BTreeMap<Id, Candidate>,
    audio: BTreeMap<(Id, bool, bool), PreviewAudio>,
    queries: BTreeMap<Id, Track>,
}
fn question_id(connection: &LyricsTranslationConnection, request: &Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(&connection.base_url, request)).unwrap())
    )
}
pub struct Pool(BTreeMap<Id, Candidate>);
pub struct Online {
    store: Arc<Store>,
    _root: tempfile::TempDir,
    t: Track,
    settings: Settings,
    expected: Option<Vec<String>>,
    memory: Mutex<Memory>,
    budget: Arc<Budget>,
    key: Option<String>,
}
impl Online {
    pub fn new(song: &Song, budget: Arc<Budget>) -> Result<Arc<Self>, String> {
        let root = tempfile::Builder::new()
            .prefix("match-bench-")
            .tempdir()
            .map_err(|_| "Cannot create temporary profile.")?;
        let store = Arc::new(
            Store::open(
                &root.path().join("lab.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .map_err(|_| "Cannot open temporary profile.")?,
        );
        let key = if budget.enabled {
            Some(
                ConnectionManager::new(store.clone())
                    .credential("lyrics_translation")
                    .ok()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .ok_or("AI key unavailable in the credential store.")?,
            )
        } else {
            None
        };
        let mut settings = Settings::default();
        settings.preferred_streaming_source = "monochrome".into();
        Ok(Arc::new(Self {
            store,
            _root: root,
            t: song.track(),
            settings,
            expected: match song {
                Song::Nested { expected, .. } => expected.clone(),
                Song::Flat(s) => s.expected.clone(),
            },
            memory: Default::default(),
            budget,
            key,
        }))
    }
    pub fn take_pool(&self) -> Pool {
        Pool(std::mem::take(&mut self.memory.lock().unwrap().candidates))
    }
    pub fn restore_pool(&self, pool: Pool) {
        self.memory.lock().unwrap().candidates = pool.0;
    }
    pub fn tape(&self) -> Tape {
        Tape {
            song: digest(&serde_json::to_vec(&self.t).unwrap()),
            seconds: self.t.duration_seconds.unwrap_or_default() as u32,
            album: self.t.album.is_some() && self.t.provenance["releaseId"].is_string(),
            bandcamp: providers(&self.t, &self.settings)
                .iter()
                .any(|p| p == "bandcamp"),
            lookup: musicbrainz_video_link::eligible(&self.t)
                || crate::isrc_crosswalk::request_isrc(&self.t).is_some(),
            exact_mb: exact_musicbrainz_fallback_recording(&self.t),
            ai: (self.key.is_some() || !self.budget.answers.lock().unwrap().is_empty())
                && self.t.duration_seconds.is_some(),
            ..Default::default()
        }
    }
    fn failure(&self, error: &str) -> Reply {
        let s = error.to_lowercase();
        let limited = [
            "429",
            "rate limit",
            "too many requests",
            "not a bot",
            "not a robot",
            "bot check",
            "captcha",
            "sign in to confirm",
            "challenge",
            "rate_limit",
            "bot_check",
        ]
        .iter()
        .any(|w| s.contains(w));
        if limited {
            self.budget.stopped.store(true, Ordering::SeqCst);
            self.budget.halt.notify_one()
        }
        use crate::playback_failure::FailureCategory::*;
        let failure = match crate::playback_failure::classify(error).category {
            _ if monochrome_unauthorized(error) => Some(Failure::Unauthorized),
            Timeout => Some(Failure::Timeout),
            Network | SourceAccess | RateLimited | SourcePrivate | SourceUnavailable
            | SourceDeleted => Some(Failure::Access),
            _ => None,
        };
        Reply {
            failure,
            limited,
            unauthorized: s.contains("401"),
            ..Default::default()
        }
    }
    fn fitness(&self) -> Fitness {
        let t = &self.t;
        Fitness {
            artist_names: artist_names(t, &[]),
            titles: vec![t.title.clone()],
            rejected: vec![],
            matching_level: self.settings.matching_level,
        }
    }
    // Asker::ask only breaks ties after the actual pick passes every hard check.
    fn pick(&self, uploads: &[Candidate], index: usize) -> Row {
        let picked = &uploads[index];
        let f = self.fitness();
        let mut best = picked;
        if f.fits(&self.store, &self.t, picked) {
            let distance = |row: &Candidate| {
                (row.duration_seconds.unwrap_or(f64::INFINITY)
                    - self.t.duration_seconds.unwrap_or_default())
                .abs()
            };
            for row in uploads {
                if distance(row) < distance(best)
                    && row.provider == picked.provider
                    && row.uploader == picked.uploader
                    && (row.title == picked.title
                        || (same_structured_title(&row.title, &picked.title)
                            && missing_label(&self.t, row, &f.artist_names)
                            && missing_label(&self.t, picked, &f.artist_names)))
                    && f.fits(&self.store, &self.t, row)
                {
                    best = row;
                }
            }
        }
        self.row(best, false)
    }
    fn row(&self, c: &Candidate, accepted: bool) -> Row {
        let t = &self.t;
        let f = self.fitness();
        let fits = f.fits(&self.store, t, c);
        // Strip only benign suffixes on BOTH sides, then repeat all hard checks.
        let relaxed = if !fits
            && t.duration_seconds
                .zip(c.duration_seconds)
                .is_some_and(|(a, b)| (a - b).abs() <= 2.)
        {
            let strip = |s: &str| {
                let s = plain_words(s);
                let s = s.trim_end();
                let m = version_label().find(s)?;
                (!m.as_str().contains("live")).then(|| s[..m.start()].trim().to_owned())
            };
            let title = format!("{} {}", t.title, t.version.as_deref().unwrap_or_default());
            if let (Some(a), Some(b)) = (strip(&title), strip(&c.title)) {
                let mut t = t.clone();
                t.title = a.clone();
                t.version = None;
                let mut c = c.clone();
                c.title = b;
                let f = Fitness {
                    titles: vec![a],
                    ..f
                };
                names_song(&c, &f.titles) && f.fits(&self.store, &t, &c)
            } else {
                false
            }
        } else {
            false
        };
        Row {
            source: Some(Source {
                provider: c.provider.clone(),
                id: c.id.clone(),
                title: c.title.clone(),
                uploader: c
                    .uploader
                    .clone()
                    .filter(|name| !name.is_empty())
                    .or_else(|| Upload::details(0, c, false).artist),
                length_ms: c.duration_seconds.map(|n| (n * 1000.).round() as u64),
                verified: accepted,
            }),
            id: digest(c.id.as_bytes()),
            album: false,
            provider: ALL.into_iter().find(|p| p.name() == c.provider),
            accepted,
            fits,
            relaxed,
            correct: self.expected.as_ref().map(|set| set.contains(&c.id)),
        }
    }
    fn gate(&self, mut candidates: Vec<Candidate>) -> Reply {
        let level = self.settings.matching_level;
        let mut ranked = vec![];
        for c in candidates.drain(..) {
            let g = policy_matching::evaluate(
                &self.t,
                &[],
                &[],
                self.t.isrc.as_deref(),
                &c,
                level,
                &self.store,
            );
            ranked.push((
                policy_matching::priority(&self.t, &c, g, level),
                self.row(&c, g.accepted()),
                c,
            ));
        }
        ranked.sort_by_key(|x| x.0);
        let mut memory = self.memory.lock().unwrap();
        let mut rows = vec![];
        for (_, row, c) in ranked {
            memory.candidates.entry(row.id).or_insert(c);
            rows.push(row)
        }
        Reply {
            rows,
            ok: true,
            ..Default::default()
        }
    }
    fn connection(&self, sol: bool) -> LyricsTranslationConnection {
        LyricsTranslationConnection {
            provider: LyricsTranslationProvider::OpenaiCompatible,
            api_key: self.key.clone().unwrap_or_default(),
            base_url: self.budget.endpoint.clone(),
            target_language: "en".into(),
            model: self.budget.models[sol as usize].clone(),
        }
    }
    async fn ask(&self, sol: bool, ids: &[Id]) -> Reply {
        let unpaid = Reply {
            unpaid: true,
            ..Default::default()
        };

        let mut uploads: Vec<_> = {
            let m = self.memory.lock().unwrap();
            ids.iter()
                .filter_map(|id| m.candidates.get(id).cloned())
                .collect()
        };
        if uploads.len() != ids.len() {
            return unpaid;
        }
        rank(&mut uploads, &self.t, &artist_names(&self.t, &[]));
        let connection = self.connection(sol);
        let Some((count, request)) = bounded_request(uploads.len(), |n| {
            body(
                &connection,
                &question_with_extras(&self.t, &[], &[], &uploads[..n], true),
            )
        }) else {
            return unpaid;
        };
        let question = question_id(&connection, &request);
        // Claim the fingerprint and debit together, before yielding to the transport.
        let (mut answer, reused) = {
            let mut cache = self.budget.answers.lock().unwrap();
            if let Some(answer) = cache.get(&question) {
                if answer.unusable || answer.choice.is_some_and(|i| i >= count) {
                    return Reply {
                        answer: Some(answer.clone()),
                        ..unpaid
                    };
                }
                (answer.clone(), true)
            } else {
                if self.key.is_none() || !self.budget.debit() {
                    return unpaid;
                }
                let attempt = CachedAnswer {
                    question: question.clone(),
                    unusable: true,
                    ..Default::default()
                };
                cache.insert(question, attempt.clone());
                (attempt, false)
            }
        };
        if reused {
            // Keep the recorded service latency in the live race.
            sleep(Duration::from_micros(answer.us)).await;
        } else {
            let start = Clock::now();
            let response = match post_chat_completion_with_transport(
                &connection,
                request,
                MAX_REQUEST_BYTES,
                MAX_RESPONSE_BYTES,
                SERVICE,
                self.budget.transport.as_ref(),
            )
            .await
            {
                Ok(v) => v,
                Err(e) => {
                    return Reply {
                        answer: Some(answer),
                        ..self.failure(&e)
                    }
                }
            };
            let Some(parsed) = response["choices"][0]["message"]["content"]
                .as_str()
                .and_then(|s| parse_answer(s, count))
            else {
                return Reply {
                    answer: Some(answer),
                    ..Default::default()
                };
            };
            answer.us = start.elapsed().as_micros() as u64;
            answer.unusable = false;
            answer.choice = parsed.choice;
            answer.searches = parsed.searches;
            self.budget.load_answers(vec![answer.clone()]);
        }
        let rows = answer
            .choice
            .map(|i| self.pick(&uploads[..count], i))
            .into_iter()
            .collect();
        let mut names = vec![];
        for (title, artist) in answer.searches.clone() {
            let mut q = Track {
                title: self.t.title.clone(),
                artist: self.t.artist.clone(),
                duration_seconds: self.t.duration_seconds,
                ..Default::default()
            };
            if !title.is_empty() {
                q.title = title
            }
            if !artist.is_empty() {
                q.artist = artist
            }
            if search_fold(&q.title) == search_fold(&self.t.title)
                && search_fold(&q.artist) == search_fold(&self.t.artist)
            {
                continue;
            }
            let id = digest(&serde_json::to_vec(&q).unwrap());
            self.memory.lock().unwrap().queries.insert(id, q);
            if !names.contains(&id) {
                names.push(id);
            }
        }
        Reply {
            answer: Some(answer),
            reused,
            rows,
            names,
            ok: true,
            ..Default::default()
        }
    }
    pub(super) async fn execute(&self, key: &Key) -> Reply {
        self.execute_with_probe(key, |audio, provider, cancel, deadline| async move {
            acquisition::validate_prepared_preview_audio(audio, cancel, None, &provider, deadline)
                .await
        })
        .await
    }
    async fn execute_with_probe<F: Future<Output = Result<PreviewAudio, String>>>(
        &self,
        key: &Key,
        validate: impl FnOnce(PreviewAudio, String, watch::Receiver<bool>, PlaybackDeadline) -> F,
    ) -> Reply {
        if self.budget.stopped.load(Ordering::SeqCst) {
            return Reply {
                unpaid: true,
                ..Default::default()
            };
        }
        let (_send, cancel) = acquisition::idle_cancel();
        let deadline = PlaybackDeadline::after(OPEN_LIMIT);
        let ok = Reply {
            ok: true,
            ..Default::default()
        };
        match *key {
            Startup => Reply {
                ok: self.store.playback_settings().is_ok(),
                ..Default::default()
            },
            Search(p, q) => {
                let provider = p.name();
                let t = if q == 0 {
                    self.t.clone()
                } else {
                    self.memory.lock().unwrap().queries[&q].clone()
                };
                let limit = search_limit(p, q, exact_musicbrainz_fallback_recording(&t));
                let (mut page, errors) = acquisition::search_provider_candidates(
                    provider,
                    &t,
                    &self.settings,
                    cancel,
                    if q == 0 {
                        acquisition::PLAYBACK_SOURCE_SEARCH_RESULT_LIMIT
                    } else {
                        12
                    },
                    limit,
                    (q != 0).then(|| PlaybackDeadline::after(limit)),
                    None,
                    None,
                    q != 0,
                    None,
                )
                .await;
                if q == 0 {
                    page.sort_by(|a, b| b.score.total_cmp(&a.score));
                }
                let mut failure = self.failure(&errors.join(" "));
                if !page.is_empty() {
                    failure.failure = None;
                }
                self.memory.lock().unwrap().pages.insert((p, q), page);
                Reply {
                    ok: true,
                    ..failure
                }
            }
            Gate(p, q) => {
                let page = self.memory.lock().unwrap().pages[&(p, q)].clone();
                self.gate(page)
            }
            Lookup => {
                let t = &self.t;
                let deadline = PlaybackDeadline::after(LOOKUP_LIMIT);
                let lookup = async {
                    if let Some(isrc) = crate::isrc_crosswalk::request_isrc(t) {
                        let recording =
                            crate::isrc_crosswalk::lookup(&self.store, &isrc, deadline.instant())
                                .await
                                .ok()?
                                .recording()?;
                        let release = ExactYoutubeRelease::find(
                            self.store.clone(),
                            t,
                            &recording,
                            false,
                            cancel,
                            deadline,
                        )
                        .await
                        .ok()?;
                        return Some(release.candidate(t));
                    }
                    if let Some(album) = t.album.as_deref() {
                        if let Some((release, recording)) = musicbrainz_release_request(t, album) {
                            let exact = ExactYoutubeRelease::find_musicbrainz(
                                self.store.clone(),
                                t,
                                album,
                                release,
                                recording,
                                cancel,
                                deadline,
                            )
                            .await?;
                            return Some(exact.candidate(t));
                        }
                    }
                    musicbrainz_video_link::VideoLink::load(self.store.clone(), t)
                        .await
                        .map(|l| l.candidate(t))
                };
                match timeout(LOOKUP_LIMIT, lookup).await {
                    Ok(found) => self.gate(found.into_iter().collect()),
                    Err(_) => Reply {
                        failure: Some(Failure::Timeout),
                        ..Default::default()
                    },
                }
            }
            Album => {
                let lookup = Arc::new(Catalog(self.store.clone()));
                // find writes the refusal and starts discovery. The trial owns the
                // foreground cutoff. Drain slow discovery under look's album lock
                // for the uncapped comparison without charging it to the baseline.
                let found =
                    album_fallback::find(&self.store, lookup.clone(), &self.t, SECOND * 30).await;
                let c = if let Some(c) = found {
                    c
                } else {
                    if album_fallback::known_album(&self.store, &self.t).is_none() {
                        if let Err(e) =
                            album_fallback::look(&self.store, lookup, &self.t, false).await
                        {
                            return self.failure(&e);
                        }
                    }
                    let Some(c) = album_fallback::remembered(&self.store, &self.t) else {
                        return ok;
                    };
                    c
                };
                let mut r = self.row(&c, true);
                // Album permission belongs to this route, never to the video
                // globally. An ordinary search can return the very same ID.
                r.album = true;
                self.memory
                    .lock()
                    .unwrap()
                    .candidates
                    .entry(r.id)
                    .or_insert(c);
                Reply {
                    rows: vec![r],
                    ..ok
                }
            }
            Ask(sol, ref ids) => self.ask(sol, ids).await,
            Extract(id, separate, direct) => {
                let mut c = self.memory.lock().unwrap().candidates[&id].clone();
                let audio = if direct {
                    let Some(video) = c.id.strip_prefix("youtube:") else {
                        return Reply::default();
                    };
                    match crate::youtube_direct_experiment::resolve_explicit_aac(
                        video,
                        SHORT_LIMIT.as_millis() as u64,
                        cancel,
                    )
                    .await
                    {
                        Ok(v) => v.audio,
                        Err(e) => return self.failure(&format!("{} {:?}", e.code, e.http_status)),
                    }
                } else {
                    match acquisition::extract_preview_audio_with_prepared_alternate(
                        &c,
                        &self.settings,
                        cancel,
                        false,
                        None,
                        deadline,
                        None,
                        None,
                    )
                    .await
                    {
                        Ok(a) => a,
                        Err(e) => return self.failure(&e),
                    }
                };
                let verified = direct
                    || policy_matching::verify(
                        &self.t,
                        &[],
                        &[],
                        self.t.isrc.as_deref(),
                        &mut c,
                        &audio,
                        true,
                        self.settings.matching_level,
                        &self.store,
                    )
                    .is_some();
                c.duration_seconds = audio.duration_seconds.or(c.duration_seconds);
                if let Some(title) = &audio.resolved_title {
                    c.title = title.clone()
                }
                if let Some(meta) = &audio.source_metadata {
                    c.source_metadata = Some(meta.clone())
                }
                let mut row = self.row(&c, verified);
                if row.id != id
                    || audio.resolved_provider_id.as_ref().is_some_and(|fresh| {
                        c.id.split_once(':')
                            .is_some_and(|(_, old)| old != fresh.as_str())
                    })
                {
                    return Reply::default();
                }
                row.id = id;
                self.memory
                    .lock()
                    .unwrap()
                    .audio
                    .insert((id, separate, direct), audio);
                Reply {
                    rows: vec![row],
                    ..ok
                }
            }
            Probe(id, separate, direct) => {
                let key = (id, separate, direct);
                let (audio, provider) = {
                    let m = self.memory.lock().unwrap();
                    (m.audio[&key].clone(), m.candidates[&id].provider.clone())
                };
                match validate(audio, provider, cancel, deadline).await {
                    Ok(a) => {
                        self.memory.lock().unwrap().audio.insert(key, a);
                        ok
                    }
                    Err(e) => self.failure(&e),
                }
            }
            Decode(id, separate, direct) => {
                let audio = self.memory.lock().unwrap().audio[&(id, separate, direct)].clone();
                match timeout(SHORT_LIMIT, pcm(audio)).await {
                    Ok(Ok(())) => ok,
                    Ok(Err(e)) => self.failure(&e),
                    Err(_) => Reply {
                        failure: Some(Failure::Timeout),
                        ..Default::default()
                    },
                }
            }
        }
    }
}

// Feed a bounded public HTTPS response through pipes. Neither URLs nor
// request headers are command line arguments. Stop at the first PCM sample.
async fn pcm(audio: PreviewAudio) -> Result<(), String> {
    let url = url::Url::parse(&audio.url).map_err(|_| "url")?;
    let host = url.host_str().ok_or("host")?;
    let addresses = acquisition::public_addresses(&url).await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| "client")?;
    let mut request = client.get(url);
    for (name, value) in audio.headers {
        request = request.header(name, value)
    }
    let mut stream = request.send().await.map_err(|_| "get")?;
    if !stream.status().is_success() {
        return Err(stream.status().to_string());
    }
    let mut child = tokio::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "quiet",
            "-protocol_whitelist",
            "pipe",
            "-i",
            "pipe:0",
            "-vn",
            "-t",
            "0.02",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "decode")?;
    let mut input = child.stdin.take().ok_or("stdin")?;
    let mut output = child.stdout.take().ok_or("stdout")?;
    let feed = async move {
        let mut bytes = 0;
        while let Ok(Some(chunk)) = stream.chunk().await {
            bytes += chunk.len();
            if bytes > 2 * 1024 * 1024 || input.write_all(&chunk).await.is_err() {
                break;
            }
        }
        drop(input);
    };
    let mut first = [0u8; 2];
    tokio::select! {
        biased;
        r=output.read_exact(&mut first)=>r,
        _=feed=>output.read_exact(&mut first).await,
    }
    .map_err(|_| "pcm")?;
    Ok(())
}

pub(super) fn cpu() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let mut total = 0;
        for who in [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN] {
            let mut stat = std::mem::MaybeUninit::<libc::rusage>::uninit();
            // SAFETY: getrusage initializes the supplied struct on success.
            let usage = unsafe {
                if libc::getrusage(who, stat.as_mut_ptr()) != 0 {
                    return None;
                }
                stat.assume_init()
            };
            for t in [usage.ru_utime, usage.ru_stime] {
                total += t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64
            }
        }
        return Some(total);
    }
    #[cfg(not(target_os = "linux"))]
    None
}
impl Online {
    pub(super) fn stopped(&self) -> bool {
        self.budget.stopped.load(Ordering::SeqCst)
    }
    pub(super) fn youtube(&self, id: Id) -> bool {
        {
            let memory = self.memory.lock().unwrap();
            direct_youtube_enabled() && memory.candidates[&id].provider == "youtube"
        }
    }
}

#[derive(Default)]
struct MalformedCompletion(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl ChatCompletionTransport for MalformedCompletion {
    async fn post(
        &self,
        _: reqwest::Url,
        _: String,
        _: Vec<u8>,
        _: usize,
    ) -> Result<
        crate::lyrics_translation::ChatCompletionHttpResponse,
        crate::lyrics_translation::ChatTransportFailure,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(crate::lyrics_translation::ChatCompletionHttpResponse {
            status: 200,
            content_length: None,
            body: json!({"choices":[{"message":{"content":"{private-truncated"}}]})
                .to_string()
                .into_bytes(),
        })
    }
}

async fn check_failed_completion(song: &Song) -> Result<(), String> {
    let transport = Arc::new(MalformedCompletion::default());
    let funded = || -> Result<_, String> {
        let mut budget = Budget::new(0., 0.01)?;
        let b = Arc::get_mut(&mut budget).unwrap();
        b.transport = transport.clone();
        b.endpoint = "https://fixture.invalid".into();
        b.models[0] = "fixture-luna".into();
        *b.remaining.lock().unwrap() = 50_000;
        // Inject the fixture key after construction to bypass the credential store.
        let mut io = Online::new(song, budget)?;
        Arc::get_mut(&mut io).unwrap().key = Some("private-fixture-key".into());
        Ok(io)
    };
    let record = funded()?;
    let live = funded()?;
    for (i, io) in [&record, &record, &live, &live].into_iter().enumerate() {
        let mut tape = io.tape();
        let lab = trial(
            &tape,
            Options {
                overlap: i % 2 == 1,
                ..Default::default()
            },
            Some(io.clone()),
            false,
        );
        lab.request(Ask(false, vec![])).await;
        let mut run = lab.run.lock().unwrap().clone();
        tape.samples = drain(lab, &mut run).await;
        if !run.incomplete() || run.paid != u32::from(i == 0) || run.reused != 0 {
            return Err("Incorrect cost or status for a failed AI request.".into());
        }
        if i == 0 {
            let saved = serde_json::to_string(&tape).unwrap();
            if saved.contains("private") {
                return Err("AI recording privacy check failed.".into());
            }
            let restored: Tape = serde_json::from_str(&saved).unwrap();
            live.budget.load_answers(
                restored
                    .samples
                    .into_iter()
                    .filter_map(|s| s.reply.answer)
                    .collect(),
            );
        }
    }
    if transport.0.load(Ordering::SeqCst) != 1
        || *record.budget.remaining.lock().unwrap() != 40_000
        || *live.budget.remaining.lock().unwrap() != 50_000
    {
        return Err("The same AI question must be charged only once.".into());
    }
    Ok(())
}

// Only the network boundary is replaced. Exercise the real temporary store,
// refusal marker, candidate table and provider dispatch.
pub async fn check_online() -> Result<Row, String> {
    let song: Song = serde_json::from_value(json!({"track":{
        "artist":"Fixture Artist","title":"Fixture Song","durationSeconds":180.0,
        "id":"fixture:1","album":"Fixture Album","provenance":{"releaseId":"fixture"}
    }}))
    .map_err(|_| "Nested track check failed.")?;
    check_failed_completion(&song).await?;
    let mut budget = Budget::new(0., 0.01)?;
    Arc::get_mut(&mut budget).unwrap().models = ["fixture-luna".into(), "fixture-sol".into()];
    let io = Online::new(&song, budget.clone())?;
    let connection = io.connection(false);
    let request = body(
        &connection,
        &question_with_extras(&io.t, &[], &[], &[], true),
    );
    budget.load_answers(vec![CachedAnswer {
        unusable: false,
        question: question_id(&connection, &request),
        us: 1000,
        choice: None,
        searches: vec![("Alternative".into(), String::new())],
    }]);
    let live = Online::new(&song, budget)?;
    let tape = live.tape();
    let lab = trial(&tape, Options::default(), Some(live.clone()), false);
    let reply = lab.request(Ask(false, vec![])).await.reply;
    let mut run = lab.run.lock().unwrap().clone();
    drain(lab, &mut run).await;
    let other_model = live.ask(true, &[]).await;
    if run.reused != 1
        || run.paid != 0
        || run.micro_usd != 0
        || reply.names.len() != 1
        || !live
            .memory
            .lock()
            .unwrap()
            .queries
            .contains_key(&reply.names[0])
        || !other_model.unpaid
    {
        return Err("AI reuse check failed.".into());
    }
    // Fill a missing Luna key without contacting providers. Supply completed
    // search jobs for the cached answer's suggestion.
    let mut resumed = tape.clone();
    for p in ALL {
        resumed.samples.push(Sample {
            key: Search(p, reply.names[0]),
            us: 0,
            reply: Reply::default(),
        });
    }
    let key = Ask(false, vec![]);
    fill_missing(live, &mut resumed, BTreeSet::from([key.clone()])).await;
    if !resumed
        .samples
        .iter()
        .any(|s| s.key == key && s.reply.reused && s.reply.names == reply.names)
    {
        return Err("Missing answer check failed.".into());
    }
    let t = &io.t;
    let allowed = io.store.settings()?.album_playlist_lengths;
    let key = format!(
        "fallback:{allowed:?}:{}",
        crate::youtube_music_album_crosswalk::names_key("Fixture Album", &t.artist)
    );
    let album = json!({"title":"Fixture Album","artist":t.artist,
    "songs":[[t.id,t.title,180.0]],"sources":[{
        "kind":"playlist","id":"fixture","title":"Fixture Album",
        "songs":[{"song":0,"sure":true,"videoId":"abcdefghijk","videoTitle":t.title,"videoSeconds":180.0}]
    }]});
    io.store.set_provider_cache(
        crate::youtube_music_album_crosswalk::CACHE,
        &key,
        &album,
        600,
    )?;
    if !io.tape().album
        || io.tape().seconds != 180
        || album_fallback::known_album(&io.store, t).is_none()
        || album_fallback::remembered(&io.store, t).is_some()
    {
        return Err("Album fixture failed.".into());
    }
    let row = io
        .execute(&Album)
        .await
        .rows
        .into_iter()
        .next()
        .ok_or("Album match missing.")?;
    if album_fallback::remembered(&io.store, t).is_none() || !row.accepted {
        return Err("Album refusal marker missing.".into());
    }
    let mut first = Candidate {
        id: "youtube:abcdefghijk".into(),
        url: "https://fixture.invalid/?signature=private".into(),
        source_metadata: Some(json!({"cookie":"private-cookie"})),
        provider: "youtube".into(),
        title: t.title.clone(),
        uploader: Some(t.artist.clone()),
        duration_seconds: Some(181.),
        ..Default::default()
    };
    let mut closer = first.clone();
    closer.duration_seconds = Some(180.);
    closer.id = "youtube:abcdefghijl".into();
    let candidates = io.gate(vec![first.clone(), closer.clone()]);
    if candidates.rows.iter().any(|row| {
        row.source.as_ref().is_none_or(|s| {
            s.title != t.title || s.uploader.as_ref() != Some(&t.artist) || s.length_ms.is_none()
        })
    }) {
        return Err("Source details check failed.".into());
    }
    let saved = serde_json::to_string(&(&candidates, &reply)).unwrap();
    if saved.contains("private")
        || !saved.contains("Alternative")
        || !saved.contains("Fixture Song")
    {
        return Err("Source recording privacy check failed.".into());
    }
    let picked = io.pick(&[first.clone(), closer.clone()], 0);
    if !picked.fits || picked.id != digest(closer.id.as_bytes()) {
        return Err("Closest length check failed.".into());
    }
    first.title = "Fixture Song (Live)".into();
    if io.pick(&[first, closer], 0).fits {
        return Err("Refused pick check failed.".into());
    }
    for p in ALL {
        let id = p as u64;
        let key = (id, false, false);
        {
            let mut m = io.memory.lock().unwrap();
            m.candidates.insert(
                id,
                Candidate {
                    provider: p.name().into(),
                    ..Default::default()
                },
            );
            m.audio.insert(
                key,
                PreviewAudio {
                    provider_session: None,
                    url: String::new(),
                    mime_type: String::new(),
                    codec: None,
                    bitrate_kbps: None,
                    duration_seconds: None,
                    selected_format_id: None,
                    selected_format_has_video: false,
                    source_metadata: None,
                    resolved_title: None,
                    resolved_provider_id: None,
                    chapters: None,
                    expected_content_length: None,
                    headers: vec![],
                },
            );
        }
        if !io
            .execute_with_probe(
                &Probe(id, false, false),
                |audio, provider, _, _| async move {
                    if provider == p.name() {
                        Ok(audio)
                    } else {
                        Err(String::new())
                    }
                },
            )
            .await
            .ok
        {
            return Err("Stream probe provider check failed.".into());
        }
    }
    Ok(row)
}
