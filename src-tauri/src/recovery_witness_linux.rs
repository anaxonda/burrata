//! Held Linux supervisor interface. This module has no marker writer or launcher.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    process::Child,
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_FRAME: usize = 1024;
const PREPARED_MARKER: &str = ".burrata-session-prepared.json";
const IO_LIMIT: Duration = Duration::from_secs(2);

type Fingerprint = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LockIdentity {
    device: u64,
    inode: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AttemptId {
    session: Uuid,
    attempt: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum RestartIntent {
    Restore,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreAnchor {
    pub(crate) profile_device: u64,
    pub(crate) profile_inode: u64,
    pub(crate) transaction: Uuid,
    pub(crate) staged_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreProof {
    pub(crate) anchor: RestoreAnchor,
    pub(crate) predecessor_session: Uuid,
    pub(crate) witness_attempt: Uuid,
    pub(crate) journal_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExitRequestFrame {
    identity: AttemptId,
    requested_ns: u64,
    restart: Option<RestartIntent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore: Option<RestoreAnchor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExitGrant {
    request: ExitRequestFrame,
    cutoff_ns: u64,
}

impl ExitRequestFrame {
    #[cfg(feature = "recovery-package-qualification")]
    pub(crate) fn record_restore_work_failure(&self, stage: &'static str) {
        if self.restore.is_some() {
            crate::recovery_package_trace::record(
                "restore_producer_work_failure",
                serde_json::json!({
                    "session": self.identity.session, "attempt": self.identity.attempt, "stage": stage,
                }),
            );
        }
    }

    pub(crate) fn first_at(session: Uuid, requested_ns: u64) -> Self {
        Self {
            identity: AttemptId {
                session,
                attempt: Uuid::new_v4(),
            },
            requested_ns,
            restart: None,
            restore: None,
        }
    }

    pub(crate) fn with_restart(mut self, restart: Option<RestartIntent>) -> Self {
        self.restart = restart;
        self
    }

    pub(crate) fn with_restore(mut self, anchor: RestoreAnchor) -> Self {
        self.restart = Some(RestartIntent::Restore);
        self.restore = Some(anchor);
        self
    }

    pub(crate) fn restore_proof(self, digest: [u8; 32]) -> Option<RestoreProof> {
        Some(RestoreProof {
            anchor: self.restore?,
            predecessor_session: self.identity.session,
            witness_attempt: self.identity.attempt,
            journal_digest: digest,
        })
    }

    fn check_restore(self, proof: Option<RestoreProof>) -> io::Result<()> {
        if self.restore != proof.map(|proof| proof.anchor)
            || proof.is_some_and(|proof| {
                proof.journal_digest == [0; 32]
                    || self.restore_proof(proof.journal_digest) != Some(proof)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Restore proof differs",
            ));
        }
        Ok(())
    }

    fn grant(self, now_ns: u64) -> Option<ExitGrant> {
        let cutoff_ns = self
            .requested_ns
            .checked_add(super::graceful_exit::EXIT_BUDGET.as_nanos() as u64)?;
        if self.identity.session.is_nil()
            || self.identity.attempt.is_nil()
            || self.requested_ns > now_ns
            || now_ns >= cutoff_ns
        {
            return None;
        }
        Some(ExitGrant {
            request: self,
            cutoff_ns,
        })
    }

    pub(crate) fn bind(
        self,
        stream: &mut UnixStream,
        attempt: &mut super::graceful_exit::ExitAttempt,
    ) -> io::Result<()> {
        let expected = self.grant(monotonic_ns()?).ok_or_else(expired)?;
        let deadline = local_deadline(expected.cutoff_ns)?;
        write_frame(stream, &self, deadline)?;
        let reply: ExitGrant =
            serde_json::from_slice(&read_frame(stream, deadline)?).map_err(io::Error::other)?;
        if reply != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "wrong Recovery exit grant",
            ));
        }
        attempt
            .bind_witness(self.identity.session, self.identity.attempt, deadline)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Recovery attempt rejected"))
    }
}

#[derive(PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExitRelease {
    identity: AttemptId,
}

impl ExitRequestFrame {
    pub(crate) fn prepare(self, profile_dir: &Path, deadline: Instant) -> io::Result<[u8; 32]> {
        self.prepare_with_restore(profile_dir, deadline, None)
    }

    pub(crate) fn prepare_with_restore(
        self,
        profile_dir: &Path,
        deadline: Instant,
        restore: Option<RestoreProof>,
    ) -> io::Result<[u8; 32]> {
        self.check_restore(restore)?;
        if Instant::now() >= deadline {
            return Err(expired());
        }
        let data = serde_json::to_vec(&Prepared {
            identity: self.identity,
            phase: "prepared".into(),
            restore,
        })
        .map_err(io::Error::other)?;
        let mut staged = tempfile::NamedTempFile::new_in(profile_dir)?;
        staged.write_all(&data)?;
        staged.as_file().sync_all()?;
        if Instant::now() >= deadline {
            return Err(expired());
        }
        staged
            .persist(profile_dir.join(PREPARED_MARKER))
            .map_err(|error| error.error)?;
        crate::backup_archive::sync_directory(profile_dir)?;
        if Instant::now() >= deadline {
            return Err(expired());
        }
        Ok(Sha256::digest(data).into())
    }

    pub(crate) fn report_completed_work(
        self,
        stream: &mut UnixStream,
        digest: [u8; 32],
        deadline: Instant,
    ) -> io::Result<()> {
        self.report_completed_work_with_restore(stream, digest, deadline, None)
    }

    pub(crate) fn report_completed_work_with_restore(
        self,
        stream: &mut UnixStream,
        digest: [u8; 32],
        deadline: Instant,
        restore: Option<RestoreProof>,
    ) -> io::Result<()> {
        self.check_restore(restore)?;
        let work = Work {
            identity: self.identity,
            checkpoint: true,
            shutdown: true,
            synced: true,
            digest,
            restore,
        };
        write_frame(stream, &work, deadline)?;
        let received: ExitRelease =
            serde_json::from_slice(&read_frame(stream, deadline)?).map_err(io::Error::other)?;
        if received
            != (ExitRelease {
                identity: self.identity,
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "wrong Recovery release",
            ));
        }
        Ok(())
    }
}

fn expired() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Recovery exit cutoff reached")
}

pub(crate) fn monotonic_ns() -> io::Result<u64> {
    let mut value = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: Linux writes a timespec to the live allocation on success.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, value.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: A successful clock_gettime initialized the complete timespec.
    let value = unsafe { value.assume_init() };
    u64::try_from(value.tv_sec)
        .ok()
        .and_then(|secs| secs.checked_mul(1_000_000_000))
        .and_then(|secs| secs.checked_add(u64::try_from(value.tv_nsec).ok()?))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid monotonic clock"))
}

fn local_deadline(cutoff_ns: u64) -> io::Result<Instant> {
    // Sample Instant first so scheduling delay can only shorten the projection.
    let local = Instant::now();
    let remaining = cutoff_ns
        .checked_sub(monotonic_ns()?)
        .filter(|value| *value != 0)
        .ok_or_else(expired)?;
    local
        .checked_add(Duration::from_nanos(remaining))
        .ok_or_else(expired)
}

pub(crate) fn write_frame(
    stream: &mut UnixStream,
    body: &impl Serialize,
    deadline: Instant,
) -> io::Result<()> {
    let body = serde_json::to_vec(body).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized Recovery frame",
        ));
    }
    let mut data = (body.len() as u32).to_be_bytes().to_vec();
    data.extend_from_slice(&body);
    let mut pending = data.as_slice();
    while !pending.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|value| !value.is_zero())
            .ok_or_else(expired)?;
        stream.set_write_timeout(Some(remaining.min(IO_LIMIT)))?;
        match stream.write(pending) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => pending = &pending[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    if Instant::now() >= deadline {
        return Err(expired());
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Prepared {
    identity: AttemptId,
    phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore: Option<RestoreProof>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Work {
    identity: AttemptId,
    checkpoint: bool,
    shutdown: bool,
    synced: bool,
    digest: Fingerprint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore: Option<RestoreProof>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    identity: AttemptId,
}

struct Decision {
    identity: AttemptId,
    deadline: Instant,
    accepted: Option<Fingerprint>,
    released: bool,
    finished: bool,
    proof: Option<Fingerprint>,
    restart: Option<RestartIntent>,
    restore: Option<RestoreAnchor>,
    restore_work: Option<RestoreProof>,
}

impl Decision {
    fn new(identity: AttemptId, now: Instant) -> Self {
        Self {
            identity,
            deadline: now + super::graceful_exit::EXIT_BUDGET,
            accepted: None,
            released: false,
            finished: false,
            proof: None,
            restart: None,
            restore: None,
            restore_work: None,
        }
    }

    fn accept(&mut self, work: Work, candidate: Fingerprint, now: Instant) -> bool {
        if self.finished
            || self.accepted.is_some()
            || now >= self.deadline
            || work.identity != self.identity
            || work.digest != candidate
            || !work.checkpoint
            || !work.shutdown
            || !work.synced
        {
            return false;
        }
        self.accepted = Some(candidate);
        true
    }

    fn release(&mut self, now: Instant) -> bool {
        if self.finished || self.released || self.accepted.is_none() || now >= self.deadline {
            return false;
        }
        self.released = true;
        true
    }

    fn exited(&mut self, successful: bool, candidate: Option<Fingerprint>, now: Instant) -> bool {
        if self.finished {
            return false;
        }
        self.finished = true;
        if !successful
            || !self.released
            || now >= self.deadline
            || self.accepted.is_none()
            || self.accepted != candidate
        {
            return false;
        }
        self.proof = self.accepted;
        true
    }

    fn claim(&mut self, claim: Claim, candidate: Option<Fingerprint>) -> bool {
        let proof = self.proof.take();
        proof.is_some() && self.identity == claim.identity && proof == candidate
    }
}

/// Direct parent owns the predecessor's actual Child handle for its lifetime.
/// Production transport must run under a trusted packaged supervisor.
pub(crate) struct RecoveryWitness {
    predecessor: Child,
    profile_dir: PathBuf,
    profile: LockIdentity,
    decision: Option<Decision>,
}

impl RecoveryWitness {
    pub(crate) fn new(predecessor: Child, profile_dir: &Path) -> Result<Self, (io::Error, Child)> {
        let bound = profile_dir
            .canonicalize()
            .and_then(|dir| profile_identity(&dir).map(|identity| (dir, identity)));
        let (profile_dir, profile) = match bound {
            Ok(bound) => bound,
            Err(error) => return Err((error, predecessor)),
        };
        Ok(Self {
            predecessor,
            profile_dir,
            profile,
            decision: None,
        })
    }

    pub(crate) fn predecessor_exited(&mut self) -> io::Result<bool> {
        Ok(self.predecessor.try_wait()?.is_some())
    }

    #[cfg(feature = "recovery-package-qualification")]
    pub(crate) fn predecessor_pid(&self) -> u32 {
        self.predecessor.id()
    }

    pub(crate) fn wait_predecessor(&mut self) -> io::Result<std::process::ExitStatus> {
        self.predecessor.wait()
    }

    /// Only the exact lock-owning predecessor can bind the first exit request.
    pub(crate) fn begin(
        &mut self,
        stream: &mut UnixStream,
        session: Uuid,
        before_grant: impl FnOnce(),
    ) -> io::Result<bool> {
        if self.decision.is_some() || !authenticated_child(stream, &mut self.predecessor)? {
            return Ok(false);
        }
        let frame = read_frame(stream, Instant::now() + IO_LIMIT)?;
        let request: ExitRequestFrame = serde_json::from_slice(&frame).map_err(io::Error::other)?;
        if request.identity.session != session
            || !authenticated_child(stream, &mut self.predecessor)?
            || !owns_profile_lock(&self.profile_dir, self.profile, self.predecessor.id())?
        {
            return Ok(false);
        }
        if request.restore.is_some_and(|anchor| {
            request.restart != Some(RestartIntent::Restore)
                || anchor.transaction.is_nil()
                || (anchor.profile_device, anchor.profile_inode)
                    != (self.profile.device, self.profile.inode)
        }) {
            return Ok(false);
        }
        let Some(grant) = request.grant(monotonic_ns()?) else {
            return Ok(false);
        };
        let deadline = local_deadline(grant.cutoff_ns)?;
        let mut decision = Decision::new(request.identity, Instant::now());
        decision.deadline = deadline;
        decision.restart = request.restart;
        decision.restore = request.restore;
        self.decision = Some(decision);
        before_grant();
        write_frame(stream, &grant, deadline)?;
        Ok(true)
    }

    pub(crate) fn accept_work(&mut self, stream: &mut UnixStream) -> io::Result<bool> {
        let Some(decision) = self.decision.as_mut() else {
            return Ok(false);
        };
        if Instant::now() >= decision.deadline || decision.accepted.is_some() {
            return Ok(false);
        }
        // Work follows checkpoint, helper shutdown, and marker sync. The peer
        // can use the shared exit budget before sending any frame bytes.
        #[cfg(feature = "recovery-package-qualification")]
        let work_failure = {
            let child = self.predecessor.id();
            let identity = decision.identity;
            let restore = decision.restore.is_some();
            move |stage: &'static str, _: &io::Error| {
                if restore {
                    crate::recovery_package_trace::record(
                        "restore_witness_work_failure",
                        serde_json::json!({
                            "child": child, "session": identity.session, "attempt": identity.attempt, "stage": stage,
                        }),
                    );
                }
            }
        };
        let frame =
            read_frame_with_limit(stream, decision.deadline, super::graceful_exit::EXIT_BUDGET);
        #[cfg(feature = "recovery-package-qualification")]
        let frame = frame.inspect_err(|error| {
            let stage = match error.kind() {
                io::ErrorKind::UnexpectedEof => "frame_eof",
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "frame_cutoff",
                io::ErrorKind::InvalidData => "frame_size",
                _ => "frame_read",
            };
            work_failure(stage, error);
        });
        let work = serde_json::from_slice::<Work>(&frame?).map_err(io::Error::other);
        #[cfg(feature = "recovery-package-qualification")]
        let work = work.inspect_err(|error| work_failure("frame_decode", error));
        let work = work?;

        let peer = authenticated_child(stream, &mut self.predecessor);
        #[cfg(feature = "recovery-package-qualification")]
        let peer = peer.inspect_err(|error| work_failure("peer", error));
        if !peer? {
            return Ok(false);
        }
        let lock = owns_profile_lock(&self.profile_dir, self.profile, self.predecessor.id());
        #[cfg(feature = "recovery-package-qualification")]
        let lock = lock.inspect_err(|error| work_failure("profile_lock", error));
        if !lock? {
            return Ok(false);
        }
        let prepared = prepared_evidence(&self.profile_dir, decision.identity);
        #[cfg(feature = "recovery-package-qualification")]
        let prepared = prepared.inspect_err(|error| work_failure("prepared_marker", error));
        let Some((fingerprint, restore)) = prepared? else {
            return Ok(false);
        };
        if work.restore != restore
            || decision.restore != restore.map(|proof| proof.anchor)
            || restore.is_some_and(|proof| {
                proof.predecessor_session != decision.identity.session
                    || proof.witness_attempt != decision.identity.attempt
                    || proof.journal_digest == [0; 32]
            })
        {
            return Ok(false);
        }
        if let Some(proof) = restore.as_ref() {
            let journal =
                super::backup_manager::verify_qualified_restore_work(&self.profile_dir, proof);
            #[cfg(feature = "recovery-package-qualification")]
            let journal = journal.inspect_err(|error| work_failure("qualified_draft", error));
            if !journal? {
                return Ok(false);
            }
        }
        let accepted = decision.accept(work, fingerprint, Instant::now());
        if accepted {
            decision.restore_work = restore;
        }
        Ok(accepted)
    }

    /// Send release only after timely, authenticated work. A transport
    /// failure permanently disqualifies this attempt.
    pub(crate) fn release_predecessor(&mut self, stream: &mut UnixStream) -> io::Result<bool> {
        let Some(decision) = self.decision.as_mut() else {
            return Ok(false);
        };
        if !authenticated_child(stream, &mut self.predecessor)? || !decision.release(Instant::now())
        {
            return Ok(false);
        }
        if let Err(error) = write_frame(
            stream,
            &ExitRelease {
                identity: decision.identity,
            },
            decision.deadline,
        ) {
            decision.finished = true;
            return Err(error);
        }
        Ok(true)
    }

    /// Poll actual OS wait disposition. No peer can submit an exit status.
    pub(crate) fn poll_exit(&mut self) -> io::Result<Option<bool>> {
        let Some(decision) = self.decision.as_mut() else {
            return Ok(None);
        };
        if decision.finished {
            return Ok(None);
        }
        if Instant::now() >= decision.deadline {
            return Ok(Some(decision.exited(false, None, Instant::now())));
        }
        let Some(status) = self.predecessor.try_wait()? else {
            return Ok(None);
        };
        let fingerprint = prepared_digest(&self.profile_dir, decision.identity)
            .ok()
            .flatten();
        Ok(Some(decision.exited(
            status.success(),
            fingerprint,
            Instant::now(),
        )))
    }

    pub(crate) fn take_certified_restart(&mut self) -> Option<RestartIntent> {
        let decision = self.decision.as_mut()?;
        decision.proof?;
        decision.restart.take()
    }

    pub(crate) fn claim_bootstrap(
        &mut self,
        stream: &UnixStream,
        successor: &mut Child,
        previous: Option<Uuid>,
    ) -> io::Result<(bool, Option<RestoreProof>)> {
        let Some(decision) = self.decision.as_mut() else {
            return Ok((false, None));
        };
        if !authenticated_child(stream, successor)?
            || !owns_profile_lock(&self.profile_dir, self.profile, successor.id())?
        {
            return Ok((false, None));
        }
        if previous != Some(decision.identity.session) {
            decision.proof.take();
            return Ok((false, None));
        }
        let fingerprint = prepared_digest(&self.profile_dir, decision.identity)
            .ok()
            .flatten();
        let claimed = decision.claim(
            Claim {
                identity: decision.identity,
            },
            fingerprint,
        );
        let restore = decision.restore_work.take().filter(|_| claimed);
        Ok((claimed, restore))
    }

    /// A separate supervised successor must own the existing lock under its
    /// authenticated PID. Authenticated mismatch burns an available proof.
    pub(crate) fn claim(
        &mut self,
        stream: &mut UnixStream,
        successor: &mut Child,
    ) -> io::Result<bool> {
        let Some(decision) = self.decision.as_mut() else {
            return Ok(false);
        };
        if decision.proof.is_none() {
            return Ok(false);
        }
        let frame = read_frame(stream, Instant::now() + IO_LIMIT)?;
        let claim: Claim = serde_json::from_slice(&frame).map_err(io::Error::other)?;
        if !authenticated_child(stream, successor)?
            || !owns_profile_lock(&self.profile_dir, self.profile, successor.id())?
        {
            return Ok(false);
        }
        let fingerprint = prepared_digest(&self.profile_dir, decision.identity)
            .ok()
            .flatten();
        Ok(decision.claim(claim, fingerprint))
    }
}

pub(crate) fn read_frame(stream: &mut UnixStream, deadline: Instant) -> io::Result<Vec<u8>> {
    read_frame_with_limit(stream, deadline, IO_LIMIT)
}

fn read_frame_with_limit(
    stream: &mut UnixStream,
    deadline: Instant,
    read_limit: Duration,
) -> io::Result<Vec<u8>> {
    let mut size = [0_u8; 4];
    read_before(stream, &mut size, deadline, read_limit)?;
    let len = u32::from_be_bytes(size) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid witness frame size",
        ));
    }
    let mut data = vec![0; len];
    read_before(stream, &mut data, deadline, read_limit)?;
    Ok(data)
}

fn read_before(
    stream: &mut UnixStream,
    mut data: &mut [u8],
    deadline: Instant,
    read_limit: Duration,
) -> io::Result<()> {
    while !data.is_empty() {
        let budget = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "witness frame expired"))?;
        stream.set_read_timeout(Some(budget.min(read_limit)))?;
        match stream.read(data) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(read) => data = &mut data[read..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "witness frame expired",
        ));
    }
    Ok(())
}

fn authenticated_child(stream: &UnixStream, child: &mut Child) -> io::Result<bool> {
    Ok(child.try_wait()?.is_none() && peer_matches(stream, child.id())?)
}

pub(crate) fn peer_matches(stream: &UnixStream, expected_pid: u32) -> io::Result<bool> {
    let mut credentials = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: Linux writes at most len bytes into the live ucred allocation.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            credentials.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        return Ok(false);
    }
    // SAFETY: successful SO_PEERCRED returned the complete structure.
    let credentials = unsafe { credentials.assume_init() };
    // SAFETY: geteuid does not access caller memory.
    let uid = unsafe { libc::geteuid() };
    Ok(credentials.uid == uid && u32::try_from(credentials.pid) == Ok(expected_pid))
}

fn profile_identity(profile_dir: &Path) -> io::Result<LockIdentity> {
    let lock = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(super::backup_manager::profile_lock_path(profile_dir))?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid profile lock",
        ));
    }
    Ok(LockIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

pub(crate) fn profile_lock_owned_by(profile: &Path, pid: u32) -> io::Result<bool> {
    owns_profile_lock(profile, profile_identity(profile)?, pid)
}

fn owns_profile_lock(profile_dir: &Path, expected: LockIdentity, pid: u32) -> io::Result<bool> {
    if profile_identity(profile_dir)? != expected {
        return Ok(false);
    }
    let locks = std::fs::read_to_string("/proc/locks")?;
    Ok(locks.lines().any(|line| matches_lock(line, expected, pid)))
}

fn matches_lock(line: &str, expected: LockIdentity, pid: u32) -> bool {
    let mut columns = line.split_whitespace();
    let _ = columns.next();
    if columns.next() != Some("FLOCK")
        || columns.next() != Some("ADVISORY")
        || columns.next() != Some("WRITE")
        || columns.next().and_then(|p| p.parse().ok()) != Some(pid)
    {
        return false;
    }
    let Some(device_inode) = columns.next() else {
        return false;
    };
    let mut parts = device_inode.split(':');
    let major = parts
        .next()
        .and_then(|value| u32::from_str_radix(value, 16).ok());
    let minor = parts
        .next()
        .and_then(|value| u32::from_str_radix(value, 16).ok());
    let inode = parts.next().and_then(|value| value.parse().ok());
    major == Some(libc::major(expected.device))
        && minor == Some(libc::minor(expected.device))
        && inode == Some(expected.inode)
        && parts.next().is_none()
}

/// Reopen the fixed prepared path on every observation. The witness has
/// no file handle or write path for the canonical armed marker.
fn prepared_digest(profile_dir: &Path, identity: AttemptId) -> io::Result<Option<Fingerprint>> {
    Ok(prepared_evidence(profile_dir, identity)?.map(|(digest, _)| digest))
}

fn prepared_evidence(
    profile_dir: &Path,
    identity: AttemptId,
) -> io::Result<Option<(Fingerprint, Option<RestoreProof>)>> {
    use std::os::unix::fs::FileExt;
    let candidate = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(profile_dir.join(PREPARED_MARKER))?;
    let metadata = candidate.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Ok(None);
    }
    let mut bytes = [0; MAX_FRAME + 1];
    let mut used = 0;
    while used < bytes.len() {
        let read = candidate.read_at(&mut bytes[used..], used as u64)?;
        if read == 0 {
            break;
        }
        used += read;
    }
    if used > MAX_FRAME {
        return Ok(None);
    }
    let data = &bytes[..used];
    let prepared: Prepared = serde_json::from_slice(data).map_err(io::Error::other)?;
    Ok(
        (prepared.identity == identity && prepared.phase == "prepared")
            .then(|| (Sha256::digest(data).into(), prepared.restore)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture() -> (AttemptId, Instant, Fingerprint) {
        (
            AttemptId {
                session: Uuid::new_v4(),
                attempt: Uuid::new_v4(),
            },
            Instant::now(),
            [3; 32],
        )
    }

    fn work(identity: AttemptId, digest: Fingerprint) -> Work {
        Work {
            identity,
            checkpoint: true,
            shutdown: true,
            synced: true,
            digest,
            restore: None,
        }
    }

    #[test]
    fn coordinator_carries_grant_through_drain_and_reports_only_synced_work() {
        use crate::graceful_exit::{ExitFence, ExitWork};

        let dir = tempfile::tempdir().unwrap();
        let session = Uuid::new_v4();
        let fence = ExitFence::new(session);
        let mut attempt = fence.begin_current().unwrap();
        let request = ExitRequestFrame::first_at(session, monotonic_ns().unwrap());
        let (mut app, mut peer) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let io_deadline = Instant::now() + IO_LIMIT;
                let received: ExitRequestFrame =
                    serde_json::from_slice(&read_frame(&mut peer, io_deadline).unwrap()).unwrap();
                assert_eq!(received, request);
                let grant = received.grant(monotonic_ns().unwrap()).unwrap();
                write_frame(&mut peer, &grant, io_deadline).unwrap();
                let work: Work =
                    serde_json::from_slice(&read_frame(&mut peer, io_deadline).unwrap()).unwrap();
                assert_eq!(work.identity, received.identity);
                assert_eq!(
                    Some(work.digest),
                    prepared_digest(dir.path(), work.identity).unwrap()
                );
                assert!(work.checkpoint && work.shutdown && work.synced);
                write_frame(
                    &mut peer,
                    &ExitRelease {
                        identity: received.identity,
                    },
                    io_deadline,
                )
                .unwrap();
            });
            request.bind(&mut app, &mut attempt).unwrap();
            assert!(fence.begin_current().is_err());
            attempt
                .coordinate(
                    |drained| {
                        assert_eq!(drained.witness_attempt(), Some(request.identity.attempt));
                        let digest = request.prepare(dir.path(), drained.deadline()).unwrap();
                        let (send, receive) = std::sync::mpsc::channel();
                        send.send(ExitWork {
                            session,
                            witness_attempt: drained.witness_attempt(),
                            checkpoint_committed: true,
                            shutdown_complete: true,
                            prepared_digest: Some(digest),
                        })
                        .unwrap();
                        Ok(receive)
                    },
                    |_, deadline, digest| {
                        request
                            .report_completed_work(&mut app, digest.unwrap(), deadline)
                            .unwrap();
                        Ok(())
                    },
                )
                .unwrap();
            worker.join().unwrap();
        });
        assert!(!dir.path().join(".burrata-session-marker.json").exists());
    }

    #[test]
    fn qualified_restore_proof_is_bound_to_exact_grant() {
        let session = Uuid::new_v4();
        let anchor = RestoreAnchor {
            profile_device: 42,
            profile_inode: 52,
            transaction: Uuid::new_v4(),
            staged_digest: [2; 32],
        };
        let request =
            ExitRequestFrame::first_at(session, monotonic_ns().unwrap()).with_restore(anchor);
        let proof = request.restore_proof([3; 32]).unwrap();
        assert_eq!(proof.predecessor_session, session);
        assert!(request.check_restore(Some(proof)).is_ok());
        assert!(request.check_restore(None).is_err());
        let mut other = proof;
        other.witness_attempt = Uuid::new_v4();
        assert!(request.check_restore(Some(other)).is_err());
        let mut other = proof;
        other.anchor.transaction = Uuid::new_v4();
        assert!(request.check_restore(Some(other)).is_err());
        let mut other = proof;
        other.journal_digest = [0; 32];
        assert!(request.check_restore(Some(other)).is_err());
    }

    #[test]
    fn grant_uses_first_request_even_with_delayed_supervisor() {
        let request = ExitRequestFrame {
            identity: fixture().0,
            requested_ns: 10,
            restart: None,
            restore: None,
        };
        let cutoff = 10 + crate::graceful_exit::EXIT_BUDGET.as_nanos() as u64;
        assert!(request.grant(9).is_none());
        assert_eq!(request.grant(cutoff - 1).unwrap().cutoff_ns, cutoff);
        assert!(request.grant(cutoff).is_none());
        assert!(request.grant(cutoff + 1).is_none());
    }

    #[test]
    fn work_frame_can_arrive_after_socket_limit_but_before_exit_cutoff() {
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        let (identity, _, digest) = fixture();
        let deadline = Instant::now() + crate::graceful_exit::EXIT_BUDGET;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(IO_LIMIT + Duration::from_millis(250));
                write_frame(&mut writer, &work(identity, digest), deadline).unwrap();
            });
            let frame =
                read_frame_with_limit(&mut reader, deadline, crate::graceful_exit::EXIT_BUDGET)
                    .unwrap();
            let received: Work = serde_json::from_slice(&frame).unwrap();
            assert!(received.identity == identity);
            assert_eq!(received.digest, digest);
        });
    }

    #[test]
    fn exact_cutoff_stale_work_and_abrupt_exit_never_grant_proof() {
        let (identity, now, digest) = fixture();
        let mut state = Decision::new(identity, now);
        assert!(!state.accept(work(fixture().0, digest), digest, now));
        assert!(!state.accept(work(identity, digest), digest, state.deadline));
        assert!(!state.claim(Claim { identity }, Some(digest)));

        for successful in [false, true] {
            let mut state = Decision::new(identity, now);
            assert!(state.accept(work(identity, digest), digest, now));
            assert!(state.release(now));
            let observed = if successful { state.deadline } else { now };
            assert!(!state.exited(successful, Some(digest), observed));
            assert!(!state.claim(Claim { identity }, Some(digest)));
        }
    }

    #[test]
    fn successful_disposition_requires_release_and_proof_is_one_use() {
        let (identity, now, digest) = fixture();
        let mut no_release = Decision::new(identity, now);
        assert!(no_release.accept(work(identity, digest), digest, now));
        assert!(!no_release.exited(true, Some(digest), now));

        let mut decision = Decision::new(identity, now);
        assert!(decision.accept(work(identity, digest), digest, now));
        assert!(!decision.accept(work(identity, digest), digest, now));
        assert!(decision.release(now));
        assert!(!decision.release(now));
        assert!(decision.exited(true, Some(digest), now));
        assert!(decision.claim(Claim { identity }, Some(digest)));
        assert!(!decision.claim(Claim { identity }, Some(digest)));
    }

    #[test]
    fn transport_rejects_wrong_peer_truncated_oversized_and_expired_frames() {
        let (mut sender, mut receiver) = UnixStream::pair().unwrap();
        assert!(peer_matches(&receiver, std::process::id()).unwrap());
        assert!(!peer_matches(&receiver, 0).unwrap());
        assert_eq!(
            read_frame(&mut receiver, Instant::now())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        sender
            .write_all(&((MAX_FRAME + 1) as u32).to_be_bytes())
            .unwrap();
        assert_eq!(
            read_frame(&mut receiver, Instant::now() + IO_LIMIT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        sender.write_all(&4_u32.to_be_bytes()).unwrap();
        sender.write_all(b"x").unwrap();
        drop(sender);
        assert_eq!(
            read_frame(&mut receiver, Instant::now() + IO_LIMIT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn lock_evidence_requires_exclusive_original_inode_and_peer_owner() {
        let key = LockIdentity {
            device: libc::makedev(0, 42),
            inode: 123,
        };
        let line = "11: FLOCK ADVISORY WRITE 45 00:2a:123 0 EOF";
        assert!(matches_lock(line, key, 45));
        assert!(!matches_lock(line, key, 46));
        assert!(!matches_lock(line, LockIdentity { inode: 456, ..key }, 45));
        assert!(!matches_lock(&line.replace("WRITE", "READ"), key, 45));
    }
}
