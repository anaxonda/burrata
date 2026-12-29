//! Branch-only resolver experiments. The tape boundary is *after* identity
//! assessment. Never persist provider payloads, errors, or even display text.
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
pub use online::{Budget, Online, Song};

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
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Row {
    pub id: Id,
    pub accepted: bool,
    pub fits: bool,
    pub relaxed: bool,
    pub correct: Option<bool>,
}
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Reply {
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
    pub seconds: u32,
    pub album: bool,
    pub lookup: bool,
    pub ai: bool,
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
            album_cap: false,
            hedge_ms: None,
            lookup: 0,
            speculate: 0,
            ask_ms: None,
            play_s: 10,
            incremental: false,
            model: 0,
            limit_s: 10,
            grace_ms: 1500,
            direct: false,
            overlap: false,
            labels: false,
            skip_401: false,
            ahead: 0,
            good_s: 0,
            bad_s: 0,
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Run {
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
    pub started: Vec<Key>,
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
        if task.is_none() && recorded.as_ref().is_none_or(|s| s.reply.unpaid) {
            run.missing.push(key.clone());
        }
        let identity = key.clone();
        let job = async move {
            if let Some(task) = task {
                task.await.expect("benchmark stage failed")
            } else if let Some(sample) = recorded.take() {
                let delay = match key {
                    Search(Monochrome, _) if slow => SECOND * 60,
                    Startup | Gate(..) => Duration::from_micros(sample.us),
                    _ => Duration::from_micros(sample.us) * if slow { 2 } else { 1 },
                };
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
    async fn page(&self, p: Provider, q: Id) -> Vec<Row> {
        if p == Monochrome && self.opts.skip_401 && self.denied.load(Ordering::Relaxed) {
            return vec![];
        }
        let Ok(sample) = timeout(SECOND * self.opts.limit_s, self.request(Search(p, q))).await
        else {
            return vec![];
        };
        if sample.reply.unauthorized && p == Monochrome {
            self.denied.store(true, Ordering::Relaxed)
        }
        if !sample.reply.ok {
            return vec![];
        }
        self.request(Gate(p, q)).await.reply.rows
    }
    async fn opened(&self, row: &Row, ai: bool, direct: bool) -> bool {
        let separate = ai && self.opts.speculate == 0;
        let extracted = self.request(Extract(row.id, separate, direct)).await.reply;
        if !extracted.rows.first().is_some_and(|r| {
            if ai {
                r.fits || self.opts.labels && r.relaxed
            } else {
                r.accepted
            }
        }) {
            return false;
        }
        let probe = self.request(Probe(row.id, separate, direct));
        let decode = async {
            self.request(Decode(row.id, separate, direct))
                .await
                .reply
                .ok
        };
        if self.opts.overlap {
            let (probe, decoded) = tokio::join!(probe, decode);
            probe.reply.ok && decoded
        } else {
            probe.await.reply.ok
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
        let page = self.page(p, 0);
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
                self.found.lock().unwrap().extend(rows.clone());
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
        rows.extend(extra);
        self.found.lock().unwrap().extend(rows.clone());
        self.empty.results_checked(rows.iter().any(|r| r.accepted));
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
                work.push(self.provider(Bandcamp));
                while let Some(r) = work.next().await {
                    if r.is_ok() {
                        return r;
                    }
                }
                Err(SOURCE_NO_RESULTS.into())
            };
            tokio::pin!(youtube);
            tokio::select! {biased;
                ready=&mut youtube=>if ready.is_ok(){ready}else{other.await},
                _=sleep(ms(delay))=>prefer_with_grace(Box::pin(youtube),Box::pin(other),Duration::ZERO).await,
            }
        } else {
            if let Ok(r) = youtube.await {
                return Ok(r);
            }
            if let Ok(r) = self.provider(Soundcloud).await {
                return Ok(r);
            }
            self.provider(Bandcamp).await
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
    async fn assist(&self) -> Help<Row> {
        if !self.tape.ai {
            return Help::Nothing;
        }
        let mut rows = self.found.lock().unwrap().clone();
        for round in 0..2 {
            let mut seen = BTreeSet::new();
            rows.retain(|r| seen.insert(r.id));
            rows.truncate(MAX_UPLOADS);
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
            for (i, q) in answer.names.into_iter().enumerate() {
                for p in ALL {
                    if i == 0 || !matches!(p, Youtube | Bandcamp) {
                        searches.push(self.page(p, q))
                    }
                }
            }
            let mut more = vec![];
            let end = Clock::now() + SECOND * 5;
            while let Ok(Some(page)) = tokio::time::timeout_at(end, searches.next()).await {
                if self.opts.incremental {
                    if let Some(r) = self.best(&page).await {
                        return Help::Verified(r);
                    }
                }
                more.extend(page);
            }
            if !self.opts.incremental {
                if let Some(r) = self.best(&more).await {
                    return Help::Verified(r);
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
        self.request(Startup).await;
        let ask = async {
            if let Some(delay) = self.opts.ask_ms {
                tokio::time::sleep_until(start + ms(delay)).await
            } else {
                let _ = tokio::time::timeout_at(start + SECOND * 10, self.empty.wait()).await;
            }
        };
        let done = AtomicBool::new(false);
        let normal = async { self.normal().await.map(|r| (r, false, false)) };
        let help = || async {
            match self.assist().await {
                Help::Chosen(r) => Help::Chosen((r, true, true)),
                Help::Verified(r) => Help::Verified((r, false, false)),
                Help::Nothing => Help::Nothing,
            }
        };
        if let Ok(source) = beside(
            normal,
            |_| true,
            help,
            &done,
            ask,
            start + SECOND * self.opts.play_s,
            start + ms(29750),
        )
        .await
        {
            return Some(source);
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
    async fn run(&self) -> Run {
        let start = Clock::now();
        let cpu = self.online.as_ref().and_then(|_| online::cpu());
        let result = timeout(SECOND * 30, async {
            let (row, ai, marked) = self.resolve(start).await?;
            let decoder = Clock::now();
            if !self.opts.overlap
                && !self
                    .request(Decode(row.id, ai && self.opts.speculate == 0, false))
                    .await
                    .reply
                    .ok
            {
                return None;
            }
            Some((row, marked, decoder.elapsed().as_micros() as u64))
        })
        .await
        .ok()
        .flatten();
        let mut run = self.run.lock().unwrap().clone();
        run.us = start.elapsed().as_micros() as u64;
        run.cpu_us = cpu.and_then(|a| online::cpu().map(|b| b.saturating_sub(a)));
        if let Some((row, marked, decoder)) = result {
            run.chosen = Some(row.id);
            run.correct = row.correct;
            run.marked = marked;
            run.decoder_us = decoder;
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
        for p in ALL {
            if lab.request(Search(p, 0)).await.reply.ok {
                rows.extend(lab.request(Gate(p, 0)).await.reply.rows);
            }
        }
        if tape.lookup {
            rows.extend(lab.request(Lookup).await.reply.rows)
        }
        if tape.album {
            rows.extend(lab.request(Album).await.reply.rows)
        }
        for row in rows.iter().filter(|r| r.accepted) {
            if io.stopped() {
                break;
            }
            if lab.opened(row, false, false).await {
                lab.request(Decode(row.id, false, false)).await;
                if io.youtube(row.id) && lab.opened(row, false, true).await {
                    lab.request(Decode(row.id, false, true)).await;
                }
            }
        }
        if tape.ai {
            let mut lists = vec![vec![]];
            for key in observed.started.iter() {
                if let Ask(_, ids) = key {
                    lists.push(ids.clone())
                }
            }
            lists.push(rows.iter().map(|r| r.id).take(MAX_UPLOADS).collect());
            for ids in lists {
                for sol in [true, false] {
                    let answer = lab.request(Ask(sol, ids.clone())).await.reply;
                    for row in answer.rows.iter().filter(|r| r.fits || r.relaxed) {
                        for separate in [true, false] {
                            if lab.request(Extract(row.id, separate, false)).await.reply.ok
                                && lab.request(Probe(row.id, separate, false)).await.reply.ok
                            {
                                lab.request(Decode(row.id, separate, false)).await;
                            }
                        }
                    }
                }
            }
        }
    }
    let jobs = lab.jobs.into_inner().unwrap();
    let mut samples = vec![];
    for (_, job) in jobs {
        let sample = job.await;
        if let Ask(sol, _) = &sample.key {
            if sample.reply.unpaid && observed.started.contains(&sample.key) {
                observed.missing.push(sample.key.clone());
                observed.paid -= 1;
                observed.micro_usd -= if *sol { 1800 } else { 80 };
            }
        }
        samples.push(sample);
    }
    Tape {
        samples,
        observed,
        ..tape
    }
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
            && (opts.overlap || lab.request(Decode(row, false, direct)).await.reply.ok)
    })
    .await
    .unwrap_or(false);
    let mut run = lab.run.into_inner().unwrap();
    run.us = start.elapsed().as_micros() as u64;
    if ok {
        run.chosen = Some(row);
        run.correct = correct
    }
    run
}
