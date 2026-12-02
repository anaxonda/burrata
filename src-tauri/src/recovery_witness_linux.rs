//! Held Linux supervisor interface. This module has no marker writer or launcher.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::{self, Read},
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct AttemptId {
    session: Uuid,
    attempt: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepared {
    identity: AttemptId,
    phase: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    identity: AttemptId,
    checkpoint: bool,
    shutdown: bool,
    synced: bool,
    digest: Fingerprint,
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
    pub(crate) fn new(predecessor: Child, profile_dir: &Path) -> io::Result<Self> {
        let profile_dir = profile_dir.canonicalize()?;
        let profile = profile_identity(&profile_dir)?;
        Ok(Self {
            predecessor,
            profile_dir,
            profile,
            decision: None,
        })
    }

    /// The trusted supervisor calls this once on the initial exit request.
    /// This deadline is the same duration as the held application barrier.
    pub(crate) fn begin(&mut self, session: Uuid, attempt: Uuid) -> bool {
        if self.decision.is_some() || session.is_nil() || attempt.is_nil() {
            return false;
        }
        self.decision = Some(Decision::new(
            AttemptId { session, attempt },
            Instant::now(),
        ));
        true
    }

    pub(crate) fn accept_work(&mut self, stream: &mut UnixStream) -> io::Result<bool> {
        let Some(decision) = self.decision.as_mut() else {
            return Ok(false);
        };
        if Instant::now() >= decision.deadline || decision.accepted.is_some() {
            return Ok(false);
        }
        let frame = read_frame(stream, decision.deadline)?;
        let work: Work = serde_json::from_slice(&frame).map_err(io::Error::other)?;
        if !authenticated_child(stream, &mut self.predecessor)?
            || !owns_profile_lock(&self.profile_dir, self.profile, self.predecessor.id())?
        {
            return Ok(false);
        }
        let Some(fingerprint) = prepared_digest(&self.profile_dir, decision.identity)? else {
            return Ok(false);
        };
        Ok(decision.accept(work, fingerprint, Instant::now()))
    }

    /// Permission to ask the exact predecessor to exit. The caller sends the
    /// graceful control message only after this succeeds.
    pub(crate) fn release_predecessor(&mut self) -> bool {
        self.decision
            .as_mut()
            .is_some_and(|state| state.release(Instant::now()))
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

fn read_frame(stream: &mut UnixStream, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut size = [0_u8; 4];
    read_before(stream, &mut size, deadline)?;
    let len = u32::from_be_bytes(size) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid witness frame size",
        ));
    }
    let mut data = vec![0; len];
    read_before(stream, &mut data, deadline)?;
    Ok(data)
}

fn read_before(stream: &mut UnixStream, mut data: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !data.is_empty() {
        let budget = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "witness frame expired"))?;
        stream.set_read_timeout(Some(budget.min(IO_LIMIT)))?;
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

fn peer_matches(stream: &UnixStream, expected_pid: u32) -> io::Result<bool> {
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
            .then(|| Sha256::digest(data).into()),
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
        }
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
