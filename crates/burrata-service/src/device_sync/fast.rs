//! Short-lived scheduling state. Durable progress is always the link's receipts.
use super::*;
use futures_util::{stream::FuturesUnordered, FutureExt};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{watch, Notify, Semaphore};

#[derive(Default)]
pub(super) struct Queue {
    turn: tokio::sync::Mutex<()>,
    released: Notify,
    pub next: tokio::sync::Mutex<()>,
    pub stop_delivery: tokio::sync::Mutex<()>,
    pub accepted: std::sync::atomic::AtomicBool,
    last_page: Mutex<Option<tokio::time::Instant>>,
    retry: Mutex<Option<(Duration, Instant)>>,
    empty: Mutex<(usize, Option<Instant>)>,
}

// Drop the mutex guard before waking an exchange that will try to acquire it.
pub(super) struct Turn<'a> {
    _guard: tokio::sync::MutexGuard<'a, ()>,
    _wake: WakeExchange<'a>,
}

struct WakeExchange<'a>(&'a Notify);

impl Drop for WakeExchange<'_> {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

impl Queue {
    pub fn try_turn(&self) -> Option<Turn<'_>> {
        Some(Turn {
            _guard: self.turn.try_lock().ok()?,
            _wake: WakeExchange(&self.released),
        })
    }

    // Only the head of the FIFO `next` queue reaches here. A cancelled
    // request might not be polled again until Stop has returned. Never let
    // the mutex reserve its next permit for that suspended request.
    pub async fn exchange_turn(&self) -> Turn<'_> {
        loop {
            // notify_waiters reaches futures created before the release,
            // even when the first poll comes after the failed try_lock.
            let released = self.released.notified();
            if let Some(turn) = self.try_turn() {
                return turn;
            }
            released.await;
        }
    }

    // Direct Stop has priority when the current exchange finishes. If it
    // is cancelled while queued, wake the exchange after the lock future
    // has dropped any reservation it already received.
    pub async fn stop_turn(&self) -> Turn<'_> {
        let wake = WakeExchange(&self.released);
        let guard = self.turn.lock().await;
        Turn {
            _guard: guard,
            _wake: wake,
        }
    }

    pub fn cooling(&self) -> bool {
        self.retry
            .lock()
            .unwrap()
            .is_some_and(|(_, until)| until > Instant::now())
    }
    pub fn failed(&self) {
        let mut retry = self.retry.lock().unwrap();
        let delay = retry.map_or(TICK, |(old, _)| (old * 2).min(Duration::from_secs(600)));
        *retry = Some((delay, Instant::now() + delay));
    }
    pub fn start(&self) {
        self.accepted.store(false, Ordering::Relaxed);
        *self.last_page.lock().unwrap() = Some(tokio::time::Instant::now());
    }
    pub fn page(&self) {
        *self.last_page.lock().unwrap() = Some(tokio::time::Instant::now());
        *self.retry.lock().unwrap() = None;
    }
    pub fn progress(&self, signalled: bool, advanced: bool) {
        let mut empty = self.empty.lock().unwrap();
        if advanced {
            *empty = (0, None);
        } else if signalled {
            empty.0 += 1;
            if empty.0 >= 3 {
                *empty = (0, Some(Instant::now() + Duration::from_secs(300)));
            }
        }
    }
    pub(super) fn polling(&self) -> bool {
        self.empty
            .lock()
            .unwrap()
            .1
            .is_some_and(|t| t > Instant::now())
    }
}

struct Cursor {
    version: watch::Sender<u64>,
    categories: Vec<String>,
    epoch: u64,
    generation: u64,
}

#[derive(Clone)]
struct Offer {
    running: Running,
    seen: String,
    epoch: u64,
}

pub(super) struct Fast {
    enabled: std::sync::atomic::AtomicBool,
    permits: Semaphore,
    waiting: AtomicUsize,
    contention: Notify,
    cancelled: Mutex<std::collections::HashSet<String>>,
    queues: Mutex<BTreeMap<String, Arc<Queue>>>,
    start: String,
    cursors: Mutex<BTreeMap<String, Cursor>>,
    held: Mutex<std::collections::HashSet<String>>,
    offers: Mutex<BTreeMap<String, Offer>>,
    changed: Notify,
    pub rebuild: Notify,
    writes: Arc<Notify>,
    outbox: Arc<Notify>,
}

impl Fast {
    pub fn new() -> Self {
        Self {
            enabled: Default::default(),
            permits: Semaphore::new(2),
            waiting: Default::default(),
            contention: Notify::new(),
            cancelled: Default::default(),
            queues: Default::default(),
            start: hex(&ring_random::<16>().expect("sync cursor")),
            cursors: Default::default(),
            held: Default::default(),
            offers: Default::default(),
            changed: Notify::new(),
            rebuild: Notify::new(),
            writes: Arc::new(Notify::new()),
            outbox: Arc::new(Notify::new()),
        }
    }
    pub fn ready(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    pub fn queue(&self, id: &str) -> Arc<Queue> {
        self.queues
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .clone()
    }
    pub async fn permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>, CommandError> {
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let _waiting = Waiting(&self.waiting);
        self.contention.notify_waiters();
        self.permits.acquire().await.map_err(|_| fail(STOPPED))
    }

    pub async fn stalled(&self, queue: &Queue) {
        loop {
            let last = queue.last_page.lock().unwrap().expect("exchange started");
            tokio::time::sleep_until(last + TICK).await;
            if *queue.last_page.lock().unwrap() != Some(last) {
                continue;
            }
            tokio::time::sleep_until(last + TICK * 2).await;
            let waiting = self.contention.notified();
            if *queue.last_page.lock().unwrap() != Some(last) {
                continue;
            }
            if self.waiting.load(Ordering::Relaxed) > 0 {
                return;
            }
            waiting.await;
        }
    }
    fn at(&self, epoch: u64, generation: u64, n: u64) -> String {
        format!("{}-{epoch}-{generation}-{n}", self.start)
    }
    pub fn snapshot(&self, running: &Running, categories: Vec<String>, epoch: u64) -> String {
        let mut cursors = self.cursors.lock().unwrap();
        let cursor = cursors
            .entry(running.peer.clone())
            .or_insert_with(|| Cursor {
                version: watch::channel(0).0,
                categories: vec![],
                epoch,
                generation: running.admitted,
            });
        cursor.categories = categories;
        cursor.epoch = epoch;
        cursor.generation = running.admitted;
        let n = *cursor.version.borrow();
        self.at(epoch, running.admitted, n)
    }
    pub fn offer(&self, running: &Running, reply: &Value, epoch: u64) {
        let mut offers = self.offers.lock().unwrap();
        if let Some(at) = reply["at"]
            .as_str()
            .filter(|a| reply["wait"] == true && a.len() <= 128)
        {
            let mut running = running.clone();
            running.active = true;
            offers.insert(
                running.peer.clone(),
                Offer {
                    running,
                    seen: at.to_owned(),
                    epoch,
                },
            );
        } else {
            offers.remove(&running.peer);
        }
        self.changed.notify_one();
    }
}

// A cancelled future cannot await the gate. Leave only local materialization
// to the worker, which waits for any detached transaction first.
pub(super) struct Finish<'a>(&'a Fast, Option<&'a str>);
impl<'a> Finish<'a> {
    pub fn new(fast: &'a Fast, id: &'a str) -> Self {
        Self(fast, Some(id))
    }
    pub fn done(&mut self) {
        self.1 = None;
    }
}
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.1 {
            self.0.cancelled.lock().unwrap().insert(id.to_owned());
            self.0.rebuild.notify_one();
        }
    }
}

struct Held<'a>(&'a Fast, &'a str);
impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.held.lock().unwrap().remove(self.1);
    }
}

fn jitter(seconds: u64) -> Duration {
    let byte = ring_random::<1>().unwrap_or([128])[0];
    Duration::from_millis(seconds * (800 + u64::from(byte) * 400 / 255))
}

// The request owns the gate while queued. Upgrading on the worker is
// the handoff: cancellation before it releases the gate and skips the
// read, cancellation afterwards leaves the running read protected.
async fn on_wait_worker<T: Send + 'static>(
    gate: GateGuard,
    read: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<(T, Arc<GateGuard>), CommandError> {
    let gate = Arc::new(gate);
    let queued = Arc::downgrade(&gate);
    let result = tokio::task::spawn_blocking(move || {
        let _gate = queued.upgrade().ok_or_else(|| fail(STOPPED))?;
        read()
    })
    .await
    .map_err(|e| fail(format!("store task failed: {e}")))??;
    Ok((result, gate))
}

impl DeviceSyncService {
    pub(super) fn wait_rights(
        &self,
        caller: &Caller,
        running: &Running,
    ) -> Result<(Vec<String>, u8, bool, bool), CommandError> {
        running.check().map_err(fail)?;
        self.require_link_owner(caller, &running.peer)?;
        let link = self.link(&running.peer)?;
        let tokens = self
            .minter
            .get()
            .cloned()
            .or_else(|| self.embedded_permissions.lock().ok()?.as_ref()?.upgrade());
        let Some((tier, rights)) = tokens.and_then(|t| t.wait_permissions(&caller.device_id))
        else {
            return Err(denied("Sync access was withdrawn."));
        };
        if !self.fast.ready()
            || !eligible()
            || caller.connections_only
            || !rights.library
            || self
                .store
                .sync_device_removed(&running.peer)
                .map_err(fail)?
            || !link.categories.iter().any(|c| c != CATEGORY_CONNECTIONS)
        {
            return Err(denied("Sync access was withdrawn."));
        }
        Ok((link.categories, tier, rights.library, rights.connections))
    }

    // Only the read can outlive a cancelled request. Keep the gate with
    // that read, then through the caller's cursor or restore-epoch check.
    async fn wait_read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Self) -> Result<T, CommandError> + Send + 'static,
    ) -> Result<(T, Arc<GateGuard>), CommandError> {
        let gate = self.gate.clone().lock_owned().await;
        let service = self.service.clone();
        on_wait_worker(gate, move || {
            let service = service.upgrade().ok_or_else(|| fail(STOPPED))?;
            read(&service)
        })
        .await
    }

    pub(super) async fn peer_wait(
        &self,
        caller: &Caller,
        args: &Value,
    ) -> Result<Value, CommandError> {
        // Include time queued behind a store step in the server deadline.
        tokio::time::timeout(
            Duration::from_secs(50),
            self.wait_until_change(caller, args),
        )
        .await
        .map_err(|_| fail("busy"))?
    }

    async fn wait_until_change(
        &self,
        caller: &Caller,
        args: &Value,
    ) -> Result<Value, CommandError> {
        let invalid = || CommandError::invalid_argument("Invalid sync wait.");
        let id = args["from"].as_str().ok_or_else(invalid)?;
        let seen = args["seen"].as_str().ok_or_else(invalid)?;
        if id.is_empty()
            || id.len() > 128
            || seen.len() > 128
            || args.as_object().map(|o| o.len()) != Some(3)
        {
            return Err(invalid());
        }
        if caller.connections_only {
            return Err(denied("Sync access was withdrawn."));
        }
        let mut restored = self.store.sync_watch_restore();
        let epoch = *restored.borrow();
        let (owner, peer) = (caller.clone(), id.to_owned());
        let ((), _) = self
            .wait_read(move |service| service.require_link_owner(&owner, &peer))
            .await?;
        let running = self.stops.admit(id);
        let _held = {
            let mut held = self.fast.held.lock().unwrap();
            if held.len() >= 32 || !held.insert(id.to_owned()) {
                return Err(fail("busy"));
            }
            Held(&self.fast, id)
        };
        let check_rights = || async {
            let (caller, step) = (caller.clone(), running.clone());
            let checked = self
                .wait_read(move |service| service.wait_rights(&caller, &step))
                .await?;
            // A stop or restore can also arrive during the blocking read.
            running.check().map_err(fail)?;
            if epoch != self.store.sync_restore_epoch() {
                return Err(denied("Sync access was withdrawn."));
            }
            Ok(checked)
        };
        let (rights, mut version) = {
            let (rights, _gate) = check_rights().await?;
            let mut cursors = self.fast.cursors.lock().unwrap();
            let cursor = cursors.entry(id.to_owned()).or_insert_with(|| Cursor {
                version: watch::channel(0).0,
                categories: vec![],
                generation: running.admitted,
                epoch,
            });
            (rights, cursor.version.subscribe())
        };
        let mut count = running.count.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(49);
        loop {
            let at = self
                .fast
                .at(epoch, running.admitted, *version.borrow_and_update());
            let reply = seen != at || tokio::time::Instant::now() >= deadline;
            if !reply {
                tokio::select! {
                    _ = count.wait_for(|n| *n != running.admitted) => return Err(fail(STOPPED)),
                    _ = restored.changed() => return Err(fail(STOPPED)),
                    _ = version.changed() => continue,
                    _ = tokio::time::sleep_until(deadline) => continue,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {},
                }
            }
            // Drop the select outputs (including wait_for's watch guard) before awaiting.
            let (current, _gate) = check_rights().await?;
            if current != rights {
                return Err(denied("Sync access was withdrawn."));
            }
            if reply {
                return Ok(json!({"changed":seen!=at,"at":at}));
            }
        }
    }

    // A single writer transaction can produce many wakeups. Wait for quiet, but
    // never let a continuous import keep moving the deadline.
    async fn collect_loop(&self) {
        loop {
            self.fast.writes.notified().await;
            if !eligible() {
                continue;
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
            loop {
                tokio::select! {
                    biased;
                    _=tokio::time::sleep_until(deadline)=>break,
                    _=tokio::time::sleep(Duration::from_millis(300))=>break,
                    _=self.fast.writes.notified()=>{},
                }
            }
            let gate = self.gate.clone().lock_owned().await;
            if eligible()
                && self
                    .store
                    .sync_peers()
                    .is_ok_and(|ps| ps.iter().any(|p| p.state == "active"))
            {
                let shown = self.shown.get().cloned();
                let _ = on_store_gated(&self.store, gate, move |s| {
                    collect_background(s, shown.as_deref())
                })
                .await;
            }
        }
    }

    async fn signals(&self) -> Vec<Running> {
        self.fast.outbox.notified().await;
        let _gate = self.gate.lock().await;
        let mut jobs = vec![];
        let Ok(changes) = self.store.sync_take_changes() else {
            return jobs;
        };
        if !eligible() {
            return jobs;
        }
        for link in self.store.sync_peers().unwrap_or_default() {
            if link.state != "active" {
                continue;
            }
            let mut running = self.stops.admit(&link.peer_id);
            running.active = true;
            if running.step(&self.store).is_err()
                || self
                    .store
                    .sync_device_removed(&link.peer_id)
                    .unwrap_or(true)
            {
                continue;
            }
            let Ok(rights) = self.peer_permissions(&link.peer_id) else {
                continue;
            };
            let cursors = self.fast.cursors.lock().unwrap();
            let cursor = cursors.get(&link.peer_id);
            let negotiated = cursor.map_or(&link.categories, |c| &c.categories);
            let categories: Vec<_> = negotiated
                .iter()
                .filter(|c| {
                    link.categories.contains(c)
                        && if c.as_str() == CATEGORY_CONNECTIONS {
                            rights.connections
                        } else {
                            rights.library
                        }
                })
                .cloned()
                .collect();
            if changes.pending(&link, &categories) {
                if let Some(c) = cursor.filter(|c| {
                    c.epoch == self.store.sync_restore_epoch() && c.generation == running.admitted
                }) {
                    c.version.send_modify(|n| *n += 1);
                }
                if link.role == "initiator" && !self.fast.queue(&link.peer_id).polling() {
                    jobs.push(running);
                }
            }
        }
        jobs
    }

    async fn client_wait(&self, offer: Offer) -> Option<Running> {
        let mut restored = self.store.sync_watch_restore();
        let running = offer.running;
        let mut count = running.count.clone();
        let id = &running.peer;
        let (client, me) = {
            let _gate = self.gate.lock().await;
            running.step(&self.store).ok()?;
            let dir = self.store.sync_meta(&format!("peer_ref:{id}")).ok()??;
            (
                self.dial(&dir)
                    .ok()?
                    .with_call_timeout(Duration::from_secs(65)),
                self.device_id().ok()?,
            )
        };
        let mut delay = 1;
        loop {
            if !eligible()
                || !self.fast.offers.lock().unwrap().contains_key(id)
                || self.store.sync_restore_epoch() != offer.epoch
                || running.check().is_err()
            {
                return None;
            }
            let message = json!({"op":"wait","from":me,"seen":offer.seen});
            let started = Instant::now();
            let result = tokio::select! {
                _=restored.changed()=>return None,
                _=count.wait_for(|n|*n!=running.admitted)=>return None,
                reply=tokio::time::timeout(Duration::from_secs(65),client.call_tool("device_sync_peer",message))=>reply,
            };
            match result {
                Ok(Ok(reply)) if reply["changed"] == true => {
                    if reply["at"]
                        .as_str()
                        .and_then(|s| s.split_once('-'))
                        .map(|p| p.0)
                        != offer.seen.split_once('-').map(|p| p.0)
                    {
                        tokio::time::sleep(jitter(1)).await;
                    }
                    return (self.store.sync_restore_epoch() == offer.epoch).then_some(running);
                }
                Ok(Ok(reply))
                    if reply["changed"] == false
                        && started.elapsed() >= Duration::from_secs(45) =>
                {
                    delay = 1
                }
                Ok(Err(e)) if e.to_string().contains("busy") => return None,
                _ => {
                    // Repeated short proxy closes never reset the delay. Once it
                    // reaches the cap let ordinary exchanges renegotiate.

                    tokio::select! {
                        _=count.wait_for(|n|*n!=running.admitted)=>return None,
                        _=restored.changed()=>return None,
                        _=tokio::time::sleep(jitter(delay))=>{},
                    }
                    if delay == 60 {
                        return None;
                    }
                    delay = (delay * 2).min(60);
                }
            }
        }
    }

    async fn wait_loop(&self) {
        let mut waits = FuturesUnordered::new();
        let mut active = std::collections::HashSet::new();
        let mut runs = FuturesUnordered::new();
        loop {
            if eligible() {
                for (id, offer) in self.fast.offers.lock().unwrap().iter() {
                    if offer.running.check().is_err()
                        || self.fast.queue(id).polling()
                        || !active.insert(id.clone())
                    {
                        continue;
                    }
                    let (id, offer) = (id.clone(), offer.clone());
                    waits.push(async move { (id, self.client_wait(offer).await) });
                }
            } else {
                waits.clear();
                active.clear();
            }
            tokio::select! {
                _=self.fast.changed.notified()=>{},
                _=mobile_changed()=>{
                    waits.clear();
                    active.clear();
                },
                Some((id,ready))=waits.next(), if !waits.is_empty()=>{
                    self.fast.offers.lock().unwrap().remove(&id);
                    if let Some(running)=ready.filter(|r|eligible() && r.check().is_ok()){
                        runs.push(async move{let _=self.run_links(None,"signal",Some(vec![running])).await;id});
                    }else{active.remove(&id);}
                }
                Some(id)=runs.next(), if !runs.is_empty()=>{active.remove(&id);}
            }
        }
    }

    pub(super) fn finish_pages(&self, peer: Option<&str>) {
        if self.store.sync_finish_pages(peer).unwrap_or(false) {
            if let Ok((_, _, change)) = self.store.sync_retry_unmaterialized_with_changes() {
                if let Some(shown) = self.shown.get() {
                    shown.note(change);
                }
            }
        }
    }

    async fn rebuild_loop(&self) {
        loop {
            let cancelled = std::mem::take(&mut *self.fast.cancelled.lock().unwrap());
            if !cancelled.is_empty() {
                let _gate = self.gate.lock().await;
                for id in cancelled {
                    inline(|| self.finish_pages(Some(&id)));
                }
            }
            let Some(next) = self.store.sync_next_rebuild() else {
                self.fast.rebuild.notified().await;
                continue;
            };
            tokio::select! {
                _=self.fast.rebuild.notified()=>continue,
                _=tokio::time::sleep_until(next.into())=>{},
            }
            let _gate = self.gate.lock().await;
            inline(|| self.finish_pages(None));
        }
    }

    async fn scheduler(&self) {
        let (mut changed, mut any) =
            burrata_providers::connections::watch_connections_changed(&self.store);
        let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + TICK, TICK);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut jobs = FuturesUnordered::new();
        let signals = self.signals();
        tokio::pin!(signals);
        loop {
            tokio::select! {
                _=timer.tick()=>{},
                _=self.wake.notified()=>{},
                _=changed.changed()=>{if !eligible(){continue;}},
                _=any.changed()=>{if !eligible(){continue;}},
                Some(_)=jobs.next(), if !jobs.is_empty()=>continue,
                links=&mut signals=>{
                    if !links.is_empty(){
                        jobs.push(self.run_links(None,"signal",Some(links)).boxed());
                    }
                    signals.set(self.signals());
                    continue;
                }
            }
            inline(|| self.flush_revocations());
            jobs.push(self.run_links(None, "background", None).boxed());
        }
    }

    pub(super) fn background(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        let (writes, outbox) = (self.fast.writes.clone(), self.fast.outbox.clone());
        let installed = self.store.sync_watch_writes(Arc::new(move |outgoing| {
            if outgoing {
                outbox.notify_one()
            } else {
                writes.notify_one()
            }
        }));
        self.fast
            .enabled
            .store(installed.is_ok(), Ordering::Release);
        tokio::spawn(async move {
            tokio::join!(
                service.scheduler(),
                service.collect_loop(),
                service.wait_loop(),
                service.rebuild_loop()
            );
        })
    }
}

#[cfg(any(test, target_os = "android"))]
fn allowed(visible: bool, unmetered: Option<bool>, age: Duration) -> bool {
    visible && unmetered == Some(true) && age < Duration::from_secs(15)
}

#[cfg(target_os = "android")]
static MOBILE: Mutex<Option<(bool, Instant)>> = Mutex::new(None);
#[cfg(target_os = "android")]
static MOBILE_CHANGE: Notify = Notify::const_new();

#[cfg(target_os = "android")]
pub fn mobile_state(visible: bool, unmetered: bool) {
    let mut state = MOBILE.lock().unwrap();
    let enabled = allowed(visible, Some(unmetered), Duration::ZERO);
    if state.is_none_or(|(old, at)| {
        old != enabled || (enabled && at.elapsed() >= Duration::from_secs(15))
    }) {
        MOBILE_CHANGE.notify_one();
    }
    *state = Some((enabled, Instant::now()));
}

pub(super) fn eligible() -> bool {
    #[cfg(target_os = "android")]
    return MOBILE
        .lock()
        .unwrap()
        .is_some_and(|(enabled, at)| allowed(enabled, Some(enabled), at.elapsed()));
    #[cfg(not(target_os = "android"))]
    true
}

async fn mobile_changed() {
    #[cfg(target_os = "android")]
    {
        loop {
            let expiry = MOBILE
                .lock()
                .unwrap()
                .and_then(|(enabled, at)| enabled.then_some(at + Duration::from_secs(15)));
            let Some(end) = expiry.filter(|end| *end > Instant::now()) else {
                MOBILE_CHANGE.notified().await;
                return;
            };
            tokio::select! {
                _=MOBILE_CHANGE.notified()=>return,
                _=tokio::time::sleep_until(end.into())=>{
                    // An unchanged network is refreshed without disturbing the wait.
                    if !eligible(){return;}
                }
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    std::future::pending::<()>().await;
}

#[test]
fn cancelled_wait_reads_release_queued_gates_but_keep_running_reads_protected() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            // The only blocking worker is busy reading for another service.
            let first = Arc::new(tokio::sync::Mutex::new(()));
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, held) = std::sync::mpsc::channel();
            let mut running = Box::pin(on_wait_worker(
                first.clone().lock_owned().await,
                move || {
                    entered.send(()).unwrap();
                    held.recv().unwrap();
                    Ok(())
                },
            ));
            assert!(futures_util::poll!(&mut running).is_pending());
            started.await.unwrap();
            drop(running);
            assert!(first.try_lock().is_err(), "running read lost its gate");

            let second = Arc::new(tokio::sync::Mutex::new(()));
            let (read, observed) = tokio::sync::oneshot::channel();
            let mut queued = Box::pin(on_wait_worker(
                second.clone().lock_owned().await,
                move || {
                    let _ = read.send(());
                    Ok(())
                },
            ));
            assert!(futures_util::poll!(&mut queued).is_pending());
            assert!(second.try_lock().is_err());
            drop(queued);
            assert!(second.try_lock().is_ok(), "queued read kept its gate");
            release.send(()).unwrap();
            assert!(observed.await.is_err(), "cancelled queued read ran");
            assert!(first.try_lock().is_ok(), "completed read kept its gate");
        })
        .await
        .expect("single-worker cancellation did not drain");
    });
}

#[test]
fn mobile_requires_visible_and_recent_unmetered_network() {
    assert!(allowed(true, Some(true), Duration::ZERO));
    assert!(!allowed(false, Some(true), Duration::ZERO));
    assert!(!allowed(true, None, Duration::ZERO));
    assert!(!allowed(true, Some(false), Duration::ZERO));
    assert!(!allowed(true, Some(true), Duration::from_secs(15)));
}

#[tokio::test(start_paused = true)]
async fn a_parked_exchange_does_not_reserve_the_stop_turn() {
    use futures_util::poll;
    use std::task::Poll;

    let queue = Queue::default();
    let active = queue.exchange_turn().await;
    let mut parked = Box::pin(queue.exchange_turn());
    assert!(poll!(&mut parked).is_pending());
    let mut stop = Box::pin(queue.stop_turn());
    assert!(poll!(&mut stop).is_pending());
    drop(active);
    // A caller can be awaiting Stop before it polls its cancelled request
    // again. Even a single reserved permit for that request would deadlock.
    let Poll::Ready(delivery) = poll!(&mut stop) else {
        panic!("Stop waited for a parked exchange");
    };
    assert!(queue.try_turn().is_none());
    drop(parked);
    let mut resume = Box::pin(queue.exchange_turn());
    assert!(poll!(&mut resume).is_pending());
    drop(delivery);
    assert!(poll!(&mut resume).is_ready());
    assert!(queue.try_turn().is_some());
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_reserved_stop_wakes_the_waiting_exchange() {
    use futures_util::poll;
    use std::future::Future;
    use std::task::{Context, Wake, Waker};

    struct ObserveRelease {
        queue: Arc<Queue>,
        wakes: AtomicUsize,
    }
    impl Wake for ObserveRelease {
        fn wake(self: Arc<Self>) {
            // On the second wake a task on another thread must already
            // be able to claim the cancelled reservation.
            if self.wakes.fetch_add(1, Ordering::Relaxed) == 1 {
                assert!(self.queue.turn.try_lock().is_ok());
            }
        }
    }

    let queue = Arc::new(Queue::default());
    let active = queue.try_turn().unwrap();
    let mut stop = Box::pin(queue.stop_turn());
    assert!(poll!(&mut stop).is_pending());
    let mut resume = Box::pin(queue.exchange_turn());
    let count = Arc::new(ObserveRelease {
        queue: queue.clone(),
        wakes: AtomicUsize::new(0),
    });
    let waker = Waker::from(count.clone());
    let cx = &mut Context::from_waker(&waker);
    assert!(resume.as_mut().poll(cx).is_pending());
    drop(active);
    assert_eq!(count.wakes.load(Ordering::Relaxed), 1);
    // The mutex has handed its permit to Stop, which has not run yet.
    assert!(resume.as_mut().poll(cx).is_pending());
    drop(stop);
    assert_eq!(count.wakes.load(Ordering::Relaxed), 2);
    assert!(resume.as_mut().poll(cx).is_ready());
}

#[tokio::test(start_paused = true)]
async fn two_stalled_permits_yield_to_the_oldest_waiter() {
    let fast = Fast::new();
    let a = fast.queue("a");
    let b = fast.queue("b");
    let first = fast.permit().await.unwrap();
    let second = fast.permit().await.unwrap();
    a.start();
    b.start();
    let start = tokio::time::Instant::now();
    let third = fast.permit();
    tokio::pin!(third);
    tokio::select! {
        biased;
        _=&mut third=>panic!("third permit granted too early"),
        _=fast.stalled(&a)=>drop(first),
        _=tokio::time::sleep(Duration::from_secs(61))=>panic!("stalled exchange kept its permit"),
    }
    assert_eq!(start.elapsed().as_secs(), 60);
    let _third = tokio::time::timeout(Duration::from_secs(1), third)
        .await
        .unwrap()
        .unwrap();
    drop(second);
    a.failed();
    assert!(a.cooling() && !b.cooling());
    a.page();
    assert!(!a.cooling());
    for _ in 0..3 {
        a.progress(true, false);
    }
    assert!(a.polling() && !b.polling());
}

fn collect_background(store: &Store, shown: Option<&ShownChanges>) -> Result<usize, String> {
    store.sync_collect_with_changes(|change| {
        if let Some(shown) = shown {
            shown.note(change);
        }
    })
}

#[cfg(test)]
#[tokio::test]
async fn collection_after_deadline_refreshes_the_open_playlist() {
    use burrata_core::models::Track;
    let dir = tempfile::tempdir().unwrap();
    let open = |name: &str| {
        Store::open(
            &dir.path().join(name),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap()
    };
    let sender = open("sender.sqlite");
    let receiver = open("receiver.sqlite");
    let id = sender.create_collection("Deferred").unwrap().id;
    let track = Track {
        id: "fixture:a".into(),
        provider: "fixture".into(),
        provider_id: "a".into(),
        artist: "Artist".into(),
        title: "Song".into(),
        ..Track::default()
    };
    sender.replace_playlist_entries(&id, &[track]).unwrap();
    sender.sync_collect().unwrap();
    let categories = vec![CATEGORY_LIBRARY.to_owned()];
    let (ops, _) = sender
        .sync_ops_for(&BTreeMap::new(), &categories, 500)
        .unwrap();
    receiver
        .sync_apply_page(
            &sender.sync_device_id().unwrap(),
            true,
            &ops,
            &categories,
            true,
            true,
        )
        .unwrap();
    let bus = crate::events::EventBus::new(None);
    let mut page = bus.subscribe(None, Default::default());
    let shown = ShownChanges::new(bus.clone());
    assert!(receiver.list_playlist_occurrences(&id).unwrap().is_empty());
    tokio::time::sleep_until(receiver.sync_next_rebuild().unwrap().into()).await;
    collect_background(&receiver, Some(&shown)).unwrap();
    assert_eq!(receiver.list_playlist_occurrences(&id).unwrap().len(), 1);
    assert_eq!(bus.last_seq(), 1);
    assert!(
        matches!(page.next().await, Some(crate::events::BusMessage::Event(event))
        if event.name == "automation-library-changed" && event.payload["source"] == "sync")
    );
}
