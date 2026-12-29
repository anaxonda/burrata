//! Branch-only resolver experiments. The tape boundary is *after* identity
//! assessment. Private tapes include review metadata, never raw provider payloads.
use super::*;
use futures_util::{
    future::{BoxFuture, Shared},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Mutex};
use tokio::time::{sleep, timeout};
mod online;
pub use online::{check_online, Budget, Online, Pool, Song};

type Id = u64;
fn digest(bytes: &[u8]) -> Id {
    u64::from_be_bytes(Sha256::digest(bytes)[..8].try_into().unwrap())
}
const SECOND: Duration = Duration::from_secs(1);
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Provider {
    Monochrome,
    Youtube,
    Soundcloud,
    Bandcamp,
}
use Provider::*;
const ALL: [Provider; 4] = [Monochrome, Youtube, Soundcloud, Bandcamp];
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    Startup,
    Search(Provider, Id),
    Gate(Provider, Id),
    Lookup,
    Album,
    Extract(Id, bool, bool),
    Probe(Id, bool, bool),
    Decode(Id, bool, bool),
    Ask(bool, Vec<Id>),
}
use Key::*;
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    pub provider: String,
    pub id: String,
    pub title: String,
    pub uploader: Option<String>,
    pub length_ms: Option<u64>,
    pub verified: bool,
}
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Row {
    #[serde(default)]
    pub source: Option<Source>,
    pub id: Id,
    pub provider: Option<Provider>,
    #[serde(default)]
    pub album: bool,
    pub accepted: bool,
    pub fits: bool,
    pub relaxed: bool,
    pub correct: Option<bool>,
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum Failure {
    Timeout,
    Access,
    Unauthorized,
}
impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::Timeout => "Playback candidate search timed out",
            Self::Access => "Audio stream access check failed",
            Self::Unauthorized => MONOCHROME_UNAUTHORIZED,
        }
    }
}
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct CachedAnswer {
    // A paid attempt without a usable completion is distinct from a valid no-match.
    #[serde(default)]
    pub unusable: bool,
    pub question: String,
    pub us: u64,
    pub choice: Option<usize>,
    pub searches: Vec<(String, String)>,
}
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<CachedAnswer>,
    #[serde(default)]
    pub reused: bool,
    pub failure: Option<Failure>,
    pub rows: Vec<Row>,
    pub names: Vec<Id>,
    pub ok: bool,
    pub unauthorized: bool,
    pub limited: bool,
    pub unpaid: bool,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Sample {
    pub key: Key,
    pub us: u64,
    pub reply: Reply,
}
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Tape {
    pub song: Id,
    #[serde(default)]
    pub exact_mb: bool,
    pub seconds: u32,
    pub album: bool,
    pub lookup: bool,
    pub ai: bool,
    #[serde(default)]
    pub bandcamp: bool,
    pub samples: Vec<Sample>,
    pub observed: Run,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Options {
    pub album_cap: bool,
    pub hedge_ms: Option<u64>,
    pub lookup: u8,
    pub speculate: u8,
    pub ask_ms: Option<u64>,
    pub play_s: u32,
    pub incremental: bool,
    pub model: u8,
    pub limit_s: u32,
    pub grace_ms: u64,
    pub direct: bool,
    pub overlap: bool,
    pub labels: bool,
    pub skip_401: bool,
    pub ahead: usize,
    pub good_s: u32,
    pub bad_s: u32,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            album_cap: true,
            hedge_ms: None,
            lookup: 0,
            speculate: 0,
            ask_ms: None,
            play_s: 10,
            incremental: false,
            model: 0,
            limit_s: acquisition::PREVIEW_SEARCH_TIMEOUT.as_secs() as u32,
            grace_ms: 1500,
            direct: false,
            overlap: false,
            labels: false,
            skip_401: true,
            ahead: 0,
            good_s: 0,
            bad_s: 0,
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Run {
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub source: Option<Source>,
    #[serde(default)]
    pub reused: u32,
    pub us: u64,
    pub chosen: Option<Id>,
    pub correct: Option<bool>,
    pub marked: bool,
    pub requests: u32,
    pub extracts: u32,
    pub paid: u32,
    pub micro_usd: u64,
    pub missing: Vec<Key>,
    pub cpu_us: Option<u64>,
    pub decoder_us: u64,
    #[serde(default)]
    pub cold_us: u64,
    #[serde(default)]
    pub predecoded_us: u64,
    #[serde(default)]
    pub album_match: bool,
    pub started: Vec<Key>,
}
impl Run {
    pub fn incomplete(&self) -> bool {
        self.failed || !self.missing.is_empty()
    }
}
fn search_limit(p: Provider, q: Id, exact_mb: bool) -> Duration {
    match (p, q) {
        (_, 1..) => SECOND * 5,
        (Soundcloud, _) if exact_mb => SECOND * 8,
        (Soundcloud, _) => acquisition::SOUNDCLOUD_PLAYBACK_SEARCH_CAP,
        _ => acquisition::PREVIEW_SEARCH_TIMEOUT,
    }
}
const LOOKUP_LIMIT: Duration = Duration::from_millis(2750);
const OPEN_LIMIT: Duration = Duration::from_secs(15);
const SHORT_LIMIT: Duration = Duration::from_secs(10);
impl Sample {
    fn missing(&self) -> bool {
        self.reply.unpaid || self.reply.answer.as_ref().is_some_and(|a| a.unusable)
    }

    fn delay(&mut self, slow: bool, exact_mb: bool) -> Duration {
        let elapsed = Duration::from_micros(self.us);
        let limit = match self.key {
            Startup | Gate(..) => return elapsed,
            Search(p, q) => search_limit(p, q, exact_mb),
            Lookup => LOOKUP_LIMIT,
            Extract(_, _, true) | Decode(..) => SHORT_LIMIT,
            Extract(..) | Probe(..) => OPEN_LIMIT,
            Album | Ask(..) => SECOND * 30,
        };
        let timed_out = matches!(self.reply.failure, Some(Failure::Timeout));
        let delay = if timed_out {
            elapsed
        } else if slow {
            elapsed * 2
        } else {
            elapsed
        };
        if delay > limit || timed_out {
            self.reply = Reply {
                failure: Some(Failure::Timeout),
                ..Default::default()
            };
            return delay.min(limit);
        }
        delay
    }
}
type Job = Shared<BoxFuture<'static, Sample>>;
struct Trial<'a> {
    opts: Options,
    tape: &'a Tape,
    online: Option<Arc<Online>>,
    slow: bool,
    jobs: Mutex<BTreeMap<Key, Job>>,
    run: Mutex<Run>,
    found: Mutex<Vec<Row>>,
    empty: NothingFits,
    denied: AtomicBool,
    failures: Mutex<BTreeMap<Provider, String>>,
    sources_used: Mutex<BTreeMap<Key, Source>>,
    decoders: Mutex<BTreeMap<Key, Duration>>,
}
impl Trial<'_> {
    fn request(&self, key: Key) -> Job {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(job) = jobs.get(&key) {
            return job.clone();
        }
        let online = self.online.clone();
        let task = online.map(|io| {
            let k = key.clone();
            tokio::spawn(async move {
                let start = Clock::now();
                let reply = io.execute(&k).await;
                Sample {
                    key: k,
                    reply,
                    us: start.elapsed().as_micros() as u64,
                }
            })
        });
        let slow = self.slow;
        let exact_mb = self.tape.exact_mb;
        let mut recorded = self.tape.samples.iter().find(|s| s.key == key).cloned();
        let mut run = self.run.lock().unwrap();
        run.started.push(key.clone());
        match &key {
            Startup | Gate(..) => {}
            Ask(sol, _) => {
                if task.is_some() || recorded.as_ref().is_some_and(|s| !s.reply.unpaid) {
                    run.paid += 1;
                    run.micro_usd += if *sol { 1800 } else { 80 };
                }
            }
            Extract(..) => {
                run.extracts += 1;
                run.requests += 1
            }
            _ => run.requests += 1,
        }
        if task.is_none() && recorded.as_ref().is_none_or(Sample::missing) {
            run.missing.push(key.clone());
        }
        let identity = key.clone();
        let job = async move {
            if let Some(task) = task {
                task.await.expect("benchmark stage failed")
            } else if let Some(mut sample) = recorded.take() {
                let delay = sample.delay(slow, exact_mb);
                if !delay.is_zero() {
                    sleep(delay).await
                }
                sample
            } else {
                // Invalidate the whole trial even if another branch wins.
                Sample {
                    key,
                    us: 0,
                    reply: Reply::default(),
                }
            }
        }
        .boxed()
        .shared();
        jobs.insert(identity, job.clone());
        job
    }
    fn sources(&self) -> impl Iterator<Item = Provider> {
        let bandcamp = self.tape.bandcamp;
        ALL.into_iter().filter(move |p| *p != Bandcamp || bandcamp)
    }
    fn followups(&self, names: &[Id]) -> Vec<(Provider, Id)> {
        let mut keys = vec![];
        for (i, &q) in names.iter().take(3).enumerate() {
            for p in self.sources() {
                if i == 0 || !matches!(p, Youtube | Bandcamp) {
                    keys.push((p, q));
                }
            }
        }
        keys
    }
    async fn page(&self, p: Provider, q: Id) -> Vec<Row> {
        if p == Monochrome && self.opts.skip_401 && self.denied.load(Ordering::Relaxed) {
            return vec![];
        }
        let Ok(sample) = timeout(SECOND * self.opts.limit_s, self.request(Search(p, q))).await
        else {
            if q == 0 {
                self.failures
                    .lock()
                    .unwrap()
                    .insert(p, "Playback candidate search timed out".into());
            }
            return vec![];
        };
        if q == 0 {
            if let Some(failure) = sample.reply.failure {
                self.failures
                    .lock()
                    .unwrap()
                    .insert(p, failure.message().into());
            }
        }
        if sample.reply.unauthorized && p == Monochrome {
            self.denied.store(true, Ordering::Relaxed)
        }
        if !sample.reply.ok {
            return vec![];
        }
        self.request(Gate(p, q)).await.reply.rows
    }
    async fn decode(&self, key: Key) -> bool {
        let started = Clock::now();
        let ok = self.request(key.clone()).await.reply.ok;
        self.decoders
            .lock()
            .unwrap()
            .entry(key)
            .or_insert_with(|| started.elapsed());
        ok
    }
    fn finish(&self, run: &mut Run, key: Key) {
        run.source = self.sources_used.lock().unwrap().get(&key).cloned();
        run.decoder_us = self.decoders.lock().unwrap()[&key].as_micros() as u64;
    }
    fn note_failure(&self, row: &Row, reply: &Reply, ai: bool) {
        if let (Some(p), Some(error)) = (row.provider, reply.failure) {
            if p == Monochrome && reply.unauthorized {
                self.denied.store(true, Ordering::Relaxed);
            }
            if !ai {
                self.failures
                    .lock()
                    .unwrap()
                    .insert(p, error.message().into());
            }
        }
    }
    async fn opened(&self, row: &Row, ai: bool, direct: bool) -> bool {
        let separate = ai && self.opts.speculate == 0;
        let extracted = self.request(Extract(row.id, separate, direct)).await.reply;
        self.note_failure(row, &extracted, ai);
        if !extracted.rows.first().is_some_and(|r| {
            if ai {
                r.fits || self.opts.labels && r.relaxed
            } else {
                row.album || r.accepted
            }
        }) {
            return false;
        }
        if let Some(source) = extracted.rows[0].source.as_ref().or(row.source.as_ref()) {
            self.sources_used
                .lock()
                .unwrap()
                .insert(Decode(row.id, separate, direct), source.clone());
        }
        let probe = self.request(Probe(row.id, separate, direct));
        let decode = self.decode(Decode(row.id, separate, direct));
        if self.opts.overlap {
            let (probe, decoded) = tokio::join!(probe, decode);
            self.note_failure(row, &probe.reply, ai);
            probe.reply.ok && decoded
        } else {
            let reply = probe.await.reply;
            self.note_failure(row, &reply, ai);
            reply.ok
        }
    }
    async fn best(&self, rows: &[Row]) -> Option<Row> {
        let mut candidates = rows.iter().filter(|r| r.accepted).take(2);
        let first = candidates.next()?;
        let second = candidates.next();
        let open = self.opened(first, false, false);
        let passed = if self.opts.speculate == 2 && second.is_some() {
            let warm = self.request(Extract(second.unwrap().id, false, false));
            tokio::pin!(open);
            tokio::select! {biased; v=&mut open=>v,_=warm=>open.await}
        } else {
            open.await
        };
        if passed {
            return Some(first.clone());
        }
        let next = second?;
        self.opened(next, false, false).await.then(|| next.clone())
    }
    async fn provider(&self, p: Provider) -> Result<Row, String> {
        self.try_provider(p)
            .await
            .map_err(|e| self.failures.lock().unwrap().remove(&p).unwrap_or(e))
    }
    async fn try_provider(&self, p: Provider) -> Result<Row, String> {
        let page = async {
            let rows = self.page(p, 0).await;
            if rows.is_empty() && !self.failures.lock().unwrap().contains_key(&p) {
                self.empty.results_checked(false);
            }
            self.found.lock().unwrap().extend(rows.clone());
            rows
        };
        let research = async { self.request(Lookup).await.reply.rows };
        let lookup = p == Youtube && self.tape.lookup;
        let prepare = |rows: Vec<Row>| async move {
            let mut jobs = FuturesUnordered::new();
            for r in rows
                .iter()
                .filter(|r| r.accepted)
                .take(self.opts.speculate as usize)
            {
                jobs.push(self.request(Extract(r.id, false, false)));
            }
            while jobs.next().await.is_some() {}
            std::future::pending::<()>().await
        };
        let (mut rows, extra) = if lookup && self.opts.lookup == 1 {
            let research = Box::pin(research).shared();
            let mut page = Box::pin(page);
            let rows = tokio::select! {biased;
                r=&mut page=>r,
                _=research.clone()=>page.await,
            };
            let extra =
                tokio::select! {biased;v=research=>v,_=prepare(rows.clone())=>unreachable!()};
            (rows, extra)
        } else {
            let rows = page.await;
            if lookup && self.opts.lookup == 2 && rows.iter().any(|r| r.accepted) {
                self.empty.results_checked(true);
                if let Some(row) = self.best(&rows).await {
                    return Ok(row);
                }
                let extra = research.await;
                self.found.lock().unwrap().extend(extra.clone());
                return self
                    .best(&extra)
                    .await
                    .ok_or_else(|| SOURCE_NO_RESULTS.into());
            }
            let extra = if lookup {
                tokio::select! {biased;v=research=>v,_=prepare(rows.clone())=>unreachable!()}
            } else {
                vec![]
            };
            (rows, extra)
        };
        self.found.lock().unwrap().extend(extra.clone());
        rows.extend(extra);
        if !rows.is_empty() {
            self.empty.results_checked(rows.iter().any(|r| r.accepted));
        }
        self.best(&rows)
            .await
            .ok_or_else(|| SOURCE_NO_RESULTS.into())
    }
    async fn fallback(&self) -> Result<Row, String> {
        let youtube = self.provider(Youtube);
        if let Some(delay) = self.opts.hedge_ms {
            let other = async {
                let mut work = FuturesUnordered::new();
                work.push(self.provider(Soundcloud));
                if self.tape.bandcamp {
                    work.push(self.provider(Bandcamp));
                }
                let mut error = SOURCE_NO_RESULTS.to_owned();
                while let Some(r) = work.next().await {
                    match r {
                        Ok(row) => return Ok(row),
                        Err(e) => error = merge_resolution_errors(error, e),
                    }
                }
                Err(error)
            };
            tokio::pin!(youtube);
            tokio::select! {biased;
                ready=&mut youtube=>match ready {
                    Ok(row) => Ok(row),
                    Err(e) => other.await.map_err(|other| merge_resolution_errors(e,other)),
                },
                _=sleep(ms(delay))=>prefer_with_grace(Box::pin(youtube),Box::pin(other),Duration::ZERO).await,
            }
        } else {
            let mut error = match youtube.await {
                Ok(row) => return Ok(row),
                Err(e) => e,
            };
            for p in self.sources().skip(2) {
                match self.provider(p).await {
                    Ok(row) => return Ok(row),
                    Err(e) => error = merge_resolution_errors(error, e),
                }
            }
            Err(error)
        }
    }
    async fn normal(&self) -> Result<Row, String> {
        prefer_with_grace(
            Box::pin(self.provider(Monochrome)),
            Box::pin(self.fallback()),
            ms(self.opts.grace_ms),
        )
        .await
    }
    async fn assist(&self, done: &AtomicBool, deadline: Clock) -> Help<Row> {
        if !self.tape.ai {
            return Help::Nothing;
        }
        let mut rows = self.found.lock().unwrap().clone();
        while rows.is_empty()
            && !done.load(Ordering::Relaxed)
            && !self.empty.checked.load(Ordering::Relaxed)
        {
            sleep(ms(100)).await;
            rows = self.found.lock().unwrap().clone();
        }
        for round in 0..2 {
            if Clock::now() >= deadline - RESERVE
                || (round == 1 && Clock::now() > deadline - SECOND * 3)
            {
                break;
            }
            let mut seen = BTreeSet::new();
            rows.retain(|r| {
                !(r.provider == Some(Monochrome)
                    && self.opts.skip_401
                    && self.denied.load(Ordering::Relaxed))
                    && seen.insert(r.id)
            });

            let mut answer = Reply::default();
            for sol in [false, true] {
                if self.opts.model == 0 && !sol || self.opts.model == 1 && sol {
                    continue;
                }
                answer = self
                    .request(Ask(sol, rows.iter().map(|r| r.id).collect()))
                    .await
                    .reply;
                if let Some(row) = answer
                    .rows
                    .first()
                    .filter(|r| r.fits || self.opts.labels && r.relaxed)
                {
                    if self.opened(row, true, false).await {
                        return Help::Chosen(row.clone());
                    }
                    return Help::Nothing;
                }
            }
            if round == 1 || answer.names.is_empty() {
                break;
            }
            let mut searches = FuturesUnordered::new();
            let end = (Clock::now() + SECOND * 5).min(deadline - SECOND * 4);
            if end.saturating_duration_since(Clock::now()) < ms(500) {
                break;
            }
            for (p, q) in self.followups(&answer.names) {
                searches.push(self.page(p, q));
            }
            let mut more = vec![];
            while let Ok(Some(page)) = tokio::time::timeout_at(end, searches.next()).await {
                if self.opts.incremental {
                    if let Some(r) = self.best(&page).await {
                        return Help::Verified(r);
                    }
                }
                more.extend(page);
            }
            if !self.opts.incremental {
                if let Some(row) = more.iter().find(|r| r.accepted) {
                    if self.opened(row, false, false).await {
                        return Help::Verified(row.clone());
                    }
                }
            }
            more.extend(self.found.lock().unwrap().clone());
            more.retain(|r| !seen.contains(&r.id));
            if more.is_empty() {
                break;
            }
            more.extend(rows);
            rows = more;
        }
        Help::Nothing
    }
    async fn resolve(&self, start: Clock) -> Option<(Row, bool, bool)> {
        if !self.request(Startup).await.reply.ok {
            self.run.lock().unwrap().failed = true;
            return None;
        }
        let deadline = start + SECOND * 30;
        let began = Clock::now();
        let after = |delay: Duration| (began + delay).min((deadline - TIME_TO_START).max(began));
        let ask = async {
            if let Some(delay) = self.opts.ask_ms {
                tokio::time::sleep_until(after(ms(delay))).await
            } else {
                let _ = tokio::time::timeout_at(
                    after(SECOND * u32::from(NEEDED_AT_LATEST)),
                    self.empty.wait(),
                )
                .await;
            }
        };
        let done = AtomicBool::new(false);
        let normal = async { self.normal().await.map(|r| (r, false, false)) };
        let help = || async {
            match self.assist(&done, deadline).await {
                Help::Chosen(r) => Help::Chosen((r, true, true)),
                Help::Verified(r) => Help::Verified((r, false, false)),
                Help::Nothing => Help::Nothing,
            }
        };
        match beside(
            normal,
            helps_with,
            help,
            &done,
            ask,
            after(SECOND * self.opts.play_s),
            deadline - RESERVE,
        )
        .await
        {
            Ok(source) => return Some(source),
            Err(e) if !crate::album_fallback::refused(&e) => return None,
            Err(_) => {}
        }
        if !self.tape.album {
            return None;
        }
        let left = (start + SECOND * 22).saturating_duration_since(Clock::now());
        let wait = if self.opts.album_cap {
            left.min(ms(500))
        } else {
            left
        };
        let row = timeout(wait, self.request(Album))
            .await
            .ok()?
            .reply
            .rows
            .into_iter()
            .next()?;
        if self.opened(&row, false, false).await {
            Some((row, false, true))
        } else {
            None
        }
    }
    // Drain the same provider/name pairs even when a foreground race, deadline,
    // or viable pick meant the resolver did not poll them.
    async fn fill_answer(&self, key: Key) {
        let answer = self.request(key).await.reply;
        for row in answer.rows.iter().filter(|r| r.fits || r.relaxed) {
            for separate in [true, false] {
                if self
                    .request(Extract(row.id, separate, false))
                    .await
                    .reply
                    .ok
                    && self.request(Probe(row.id, separate, false)).await.reply.ok
                {
                    self.request(Decode(row.id, separate, false)).await;
                }
            }
        }
        for (p, q) in self.followups(&answer.names) {
            self.fill_page(p, q).await;
        }
    }
    async fn fill_page(&self, p: Provider, q: Id) -> Vec<Row> {
        if !self.request(Search(p, q)).await.reply.ok {
            return vec![];
        }
        let rows = self.request(Gate(p, q)).await.reply.rows;
        self.fill_opens(&rows).await;
        rows
    }
    async fn fill_opens(&self, rows: &[Row]) {
        for row in rows.iter().filter(|r| r.accepted) {
            if self.online.as_ref().is_some_and(|io| io.stopped()) {
                break;
            }
            if self.opened(row, false, false).await {
                self.request(Decode(row.id, false, false)).await;
                if !row.album
                    && self.online.as_ref().is_some_and(|io| io.youtube(row.id))
                    && self.opened(row, false, true).await
                {
                    self.request(Decode(row.id, false, true)).await;
                }
            }
        }
    }
    async fn fill_models(&self, mut lists: BTreeSet<Vec<Id>>) {
        // Two rounds per model. Discover exact keys using recorded timing,
        // including normal uploads which arrive during suggested searches.
        for pass in 0..=2 {
            for ids in lists {
                for sol in [true, false] {
                    self.fill_answer(Ask(sol, ids.clone())).await;
                }
            }
            if pass == 2 {
                break;
            }
            let mut snapshot = self.tape.clone();
            snapshot.samples.clear();
            let jobs = self.jobs.lock().unwrap().clone();
            for job in jobs.into_values() {
                snapshot.samples.push(job.await);
            }
            lists = tokio::task::spawn_blocking(move || {
                let mut missing = BTreeSet::new();
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .start_paused(true)
                    .build()
                    .expect("replay runtime");
                for slow in [false, true] {
                    for model in 0..=2 {
                        let opts = Options {
                            model,
                            ..Options::default()
                        };
                        for key in runtime.block_on(replay(&snapshot, opts, slow)).missing {
                            if let Ask(sol, ids) = key {
                                if !snapshot
                                    .samples
                                    .iter()
                                    .any(|s| s.key == Ask(sol, ids.clone()))
                                {
                                    missing.insert(ids);
                                }
                            }
                        }
                    }
                }
                missing
            })
            .await
            .expect("model replay");
            if lists.is_empty() {
                break;
            }
        }
    }
    async fn run(&self) -> Run {
        let start = Clock::now();
        let cpu = self.online.as_ref().and_then(|_| online::cpu());
        let result = timeout(SECOND * 30, async {
            let (row, ai, marked) = self.resolve(start).await?;
            let key = Decode(row.id, ai && self.opts.speculate == 0, false);
            if !self.opts.overlap && !self.decode(key.clone()).await {
                return None;
            }
            Some((row, marked, !ai && marked, key))
        })
        .await
        .ok()
        .flatten();
        let mut run = self.run.lock().unwrap().clone();
        run.us = start.elapsed().as_micros() as u64;
        run.cpu_us = cpu.and_then(|a| online::cpu().map(|b| b.saturating_sub(a)));
        run.cold_us = run.us;
        run.predecoded_us = run.us;
        if let Some((row, marked, album, key)) = result {
            run.chosen = Some(row.id);
            run.correct = row.correct;
            run.marked = marked;
            run.album_match = album;
            self.finish(&mut run, key);
        }
        run
    }
}
fn trial(tape: &Tape, opts: Options, online: Option<Arc<Online>>, slow: bool) -> Trial<'_> {
    Trial {
        opts,
        tape,
        online,
        slow,
        jobs: Default::default(),
        run: Default::default(),
        found: Default::default(),
        empty: Default::default(),
        denied: Default::default(),
        failures: Default::default(),
        sources_used: Default::default(),
        decoders: Default::default(),
    }
}
pub async fn replay(tape: &Tape, opts: Options, slow: bool) -> Run {
    trial(tape, opts, None, slow).run().await
}

// Complete cancelled requests for recording, without moving the first-audio
// timestamp. All jobs are scoped to this track and drained before the gap.
pub async fn measure(io: Arc<Online>, opts: Options, record: bool) -> Tape {
    let tape = io.tape();
    let lab = trial(&tape, opts, Some(io.clone()), false);
    let mut observed = lab.run().await;
    if record && !io.stopped() {
        let mut rows = vec![];
        for p in lab.sources() {
            rows.extend(lab.fill_page(p, 0).await);
        }
        if tape.lookup {
            let extra = lab.request(Lookup).await.reply.rows;
            lab.fill_opens(&extra).await;
            rows.extend(extra);
        }
        if tape.album {
            lab.fill_opens(&lab.request(Album).await.reply.rows).await;
        }
        if tape.ai {
            let mut lists = BTreeSet::new();
            for key in &observed.started {
                if let Ask(_, ids) = key {
                    lists.insert(ids.clone());
                }
            }
            let mut seen = BTreeSet::new();
            lists.insert(
                rows.iter()
                    .map(|r| r.id)
                    .filter(|id| seen.insert(*id))
                    .collect(),
            );
            lab.fill_models(lists).await;
        }
    }
    let samples = drain(lab, &mut observed).await;
    Tape {
        samples,
        observed,
        ..tape
    }
}

async fn drain(lab: Trial<'_>, observed: &mut Run) -> Vec<Sample> {
    let jobs = lab.jobs.into_inner().unwrap();
    let mut samples = vec![];
    for (_, job) in jobs {
        let sample = job.await;
        if let Ask(sol, _) = &sample.key {
            if observed.started.contains(&sample.key) {
                if sample.missing() {
                    observed.missing.push(sample.key.clone());
                }
                if sample.reply.reused {
                    observed.reused += 1;
                }
                if sample.reply.unpaid || sample.reply.reused {
                    observed.paid -= 1;
                    observed.micro_usd -= if *sol { 1800 } else { 80 };
                }
            }
        }
        samples.push(sample);
    }
    samples
}

pub async fn reuse(tape: &Tape, opts: Options, slow: bool, row: Id, correct: Option<bool>) -> Run {
    let lab = trial(tape, opts, None, slow);
    let start = Clock::now();
    let direct = opts.direct
        && tape
            .samples
            .iter()
            .any(|s| s.key == Extract(row, false, true));
    let source = Row {
        id: row,
        accepted: true,
        correct,
        ..Default::default()
    };
    let ok = timeout(SECOND * 30, async {
        lab.opened(&source, false, direct).await
            && (opts.overlap || lab.decode(Decode(row, false, direct)).await)
    })
    .await
    .unwrap_or(false);
    let mut run = lab.run.lock().unwrap().clone();
    run.us = start.elapsed().as_micros() as u64;
    run.cold_us = run.us;
    run.predecoded_us = run.us;
    if ok {
        lab.finish(&mut run, Decode(row, false, direct));
        run.chosen = Some(row);
        run.correct = correct
    }
    run
}

// Resume a recording with its original candidates and completed jobs.
pub async fn fill_missing(io: Arc<Online>, tape: &mut Tape, keys: BTreeSet<Key>) {
    let lab = trial(tape, Options::default(), Some(io), false);
    for sample in &tape.samples {
        lab.jobs.lock().unwrap().insert(
            sample.key.clone(),
            futures_util::future::ready(sample.clone()).boxed().shared(),
        );
    }
    for key in keys {
        lab.fill_answer(key).await;
    }
    let mut samples = vec![];
    for job in lab.jobs.into_inner().unwrap().into_values() {
        samples.push(job.await);
    }
    tape.samples = samples;
}

// A fixture supplies possible replies. Keep only the operations the recorder
// actually requested, so a forgotten follow-up cannot pass by construction.
pub async fn record_fixture(input: &Tape) -> Tape {
    let lab = trial(input, Options::default(), None, false);
    lab.request(Startup).await;
    for p in lab.sources() {
        lab.fill_page(p, 0).await;
    }
    lab.fill_models(BTreeSet::from([vec![]])).await;
    let mut output = input.clone();
    output.samples.clear();
    for job in lab.jobs.into_inner().unwrap().into_values() {
        output.samples.push(job.await);
    }
    output
}
