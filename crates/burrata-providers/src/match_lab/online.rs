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
#[serde(deny_unknown_fields)]
pub struct Song {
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
impl Song {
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
    pub fn identity(&self) -> Id {
        digest(&serde_json::to_vec(&self.track()).unwrap())
    }
}
pub struct Budget {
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
        let var = |key| std::env::var(key).unwrap_or_default();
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
            remaining: Mutex::new((dollars * 1e6).floor() as u64),
            reserve: (reserve * 1e6).ceil() as u64,
            endpoint,
            models,
            enabled,
            stopped: false.into(),
            halt: Default::default(),
        }))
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
    albums: BTreeSet<Id>,
}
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
            expected: song.expected.clone(),
            memory: Default::default(),
            budget,
            key,
        }))
    }
    pub fn tape(&self) -> Tape {
        Tape {
            song: digest(&serde_json::to_vec(&self.t).unwrap()),
            seconds: self.t.duration_seconds.unwrap_or_default() as u32,
            album: self.t.album.is_some() && self.t.provenance["releaseId"].is_string(),
            lookup: musicbrainz_video_link::eligible(&self.t)
                || crate::isrc_crosswalk::request_isrc(&self.t).is_some(),
            ai: self.key.is_some() && self.t.duration_seconds.is_some(),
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
        Reply {
            limited,
            unauthorized: s.contains("401"),
            ..Default::default()
        }
    }
    fn row(&self, c: &Candidate, accepted: bool) -> Row {
        let t = &self.t;
        let f = Fitness {
            artist_names: artist_names(t, &[]),
            titles: vec![t.title.clone()],
            rejected: vec![],
            matching_level: self.settings.matching_level,
        };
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
            id: digest(c.id.as_bytes()),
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
    async fn ask(&self, sol: bool, ids: &[Id]) -> Reply {
        let unpaid = Reply {
            unpaid: true,
            ..Default::default()
        };
        let Some(key) = &self.key else { return unpaid };
        let mut uploads: Vec<_> = {
            let m = self.memory.lock().unwrap();
            ids.iter()
                .filter_map(|id| m.candidates.get(id).cloned())
                .collect()
        };
        rank(&mut uploads, &self.t, &artist_names(&self.t, &[]));
        let connection = LyricsTranslationConnection {
            provider: LyricsTranslationProvider::OpenaiCompatible,
            api_key: key.clone(),
            base_url: self.budget.endpoint.clone(),
            target_language: "en".into(),
            model: self.budget.models[sol as usize].clone(),
        };
        let Some((count, request)) = bounded_request(uploads.len(), |n| {
            body(
                &connection,
                &question_with_extras(&self.t, &[], &[], &uploads[..n], true),
            )
        }) else {
            return unpaid;
        };
        if !self.budget.debit() {
            return unpaid;
        }
        let response = match post_chat_completion_with_transport(
            &connection,
            request,
            MAX_REQUEST_BYTES,
            MAX_RESPONSE_BYTES,
            SERVICE,
            &ReqwestChatCompletionTransport,
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return self.failure(&e),
        };
        let Some(answer) = response["choices"][0]["message"]["content"]
            .as_str()
            .and_then(|s| parse_answer(s, count))
        else {
            return Reply::default();
        };
        let rows = answer
            .choice
            .map(|i| self.row(&uploads[i], false))
            .into_iter()
            .collect();
        let mut names = vec![];
        for (title, artist) in answer.searches {
            let mut q = self.t.clone();
            if !title.is_empty() {
                q.title = title
            }
            if !artist.is_empty() {
                q.artist = artist
            }
            if q.title == self.t.title && q.artist == self.t.artist {
                continue;
            }
            let id = digest(&serde_json::to_vec(&q).unwrap());
            self.memory.lock().unwrap().queries.insert(id, q);
            names.push(id);
        }
        Reply {
            rows,
            names,
            ok: true,
            ..Default::default()
        }
    }
    pub(super) async fn execute(&self, key: &Key) -> Reply {
        if self.budget.stopped.load(Ordering::SeqCst) {
            return Reply {
                unpaid: true,
                ..Default::default()
            };
        }
        let (_send, cancel) = acquisition::idle_cancel();
        let deadline = PlaybackDeadline::after(SECOND * 15);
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
                let provider = match p {
                    Youtube => "youtube",
                    Monochrome => "monochrome",
                    Soundcloud => "soundcloud",
                    Bandcamp => "bandcamp",
                };
                let t = if q == 0 {
                    self.t.clone()
                } else {
                    self.memory.lock().unwrap().queries[&q].clone()
                };
                let (page, errors) = acquisition::search_provider_candidates(
                    provider,
                    &t,
                    &self.settings,
                    cancel,
                    10,
                    SECOND * 10,
                    None,
                    None,
                    None,
                    false,
                    None,
                )
                .await;
                let failure = self.failure(&errors.join(" "));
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
                let deadline = PlaybackDeadline::after(ms(2750));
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
                self.gate(
                    timeout(ms(2750), lookup)
                        .await
                        .ok()
                        .flatten()
                        .into_iter()
                        .collect(),
                )
            }
            Album => {
                if let Err(e) = album_fallback::look(
                    &self.store,
                    Arc::new(Catalog(self.store.clone())),
                    &self.t,
                    false,
                )
                .await
                {
                    return self.failure(&e);
                }
                let Some(c) = album_fallback::remembered(&self.store, &self.t) else {
                    return ok;
                };
                let r = self.row(&c, true);
                let mut m = self.memory.lock().unwrap();
                m.albums.insert(r.id);
                m.candidates.insert(r.id, c);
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
                        video, 10000, cancel,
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
                    || self.memory.lock().unwrap().albums.contains(&id)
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
                let audio = self.memory.lock().unwrap().audio[&(id, separate, direct)].clone();
                match acquisition::validate_prepared_preview_audio(
                    audio, cancel, None, "bench", deadline,
                )
                .await
                {
                    Ok(a) => {
                        self.memory
                            .lock()
                            .unwrap()
                            .audio
                            .insert((id, separate, direct), a);
                        ok
                    }
                    Err(e) => self.failure(&e),
                }
            }
            Decode(id, separate, direct) => {
                let audio = self.memory.lock().unwrap().audio[&(id, separate, direct)].clone();
                match timeout(SECOND * 10, pcm(audio)).await {
                    Ok(Ok(())) => ok,
                    Ok(Err(e)) => self.failure(&e),
                    _ => Reply::default(),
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
            memory.candidates[&id].provider == "youtube" && !memory.albums.contains(&id)
        }
    }
}
