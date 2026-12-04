//! Recovery of an already-authorized qualified Restore swap.
//! A provisional Restore draft is never read here.
use super::{atomic_json, sync_directory, ProfileLock, PENDING_RESTORE_FILE};
use crate::{
    recovery_supervisor_linux::RestoreAuthorization,
    recovery_witness_linux::{ExitRequestFrame, RestoreAnchor, RestoreProof},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Instant,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

// The legacy reader parses the outer fields, then refuses the unknown phase.
const PHASE: &str = "qualified_swap_v1";
const CUSTODY: &str = ".burrata-qualified-restore-custody";
const DRAFT: &str = "qualified-restore.json";
const DATABASES: [&str; 2] = ["burrata.sqlite", "playback-history.sqlite"];
const LEDGER_LIMIT: u64 = 16 * 1024;
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Swapping,
    RollingBack,
    RolledBack,
    Committed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Image {
    bytes: u64,
    sha256: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    library: Option<Image>,
    history: Option<Image>,
}

impl Pair {
    fn images(&self) -> [&Option<Image>; 2] {
        [&self.library, &self.history]
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ledger {
    // These fields preserve the recognizable envelope for the prior reader.
    transaction_id: Uuid,
    snapshot_id: Uuid,
    stage_directory: PathBuf,
    recovery_directory: PathBuf,
    recovery_archive: PathBuf,
    mode: super::RestoreMode,
    phase: String,
    had_library: bool,
    had_history: bool,

    profile_device: u64,
    profile_inode: u64,
    claimed_journal_sha256: [u8; 32],
    state: Phase,
    old: Pair,
    // Raw live images before any moves, alongside the self-contained originals.
    initial_live: Pair,
    initial_sidecars: [[Option<Image>; 3]; 2],
    replacement: Pair,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    ledger: Ledger,
    archive: Image,
    predecessor_session: Uuid,
    witness_attempt: Uuid,
}

pub(super) struct PreparedDraft {
    ledger: Ledger,
    archive: Image,
    anchor: RestoreAnchor,
}

impl PreparedDraft {
    pub(super) fn new(lock: &ProfileLock, pending: &super::PendingRestoreWire) -> io::Result<Self> {
        let profile = &lock.profile_dir;
        require_startable(profile)?;
        let transaction_id = Uuid::parse_str(&pending.transaction_id).map_err(io::Error::other)?;
        let snapshot_id = Uuid::parse_str(&pending.snapshot_id).map_err(io::Error::other)?;
        let metadata = lock._file.metadata()?;
        let base = profile.join(CUSTODY);
        fs::create_dir_all(&base)?;
        checked_directory(&base)?;
        let custody = base.join(transaction_id.to_string());
        fs::create_dir(&custody)?;
        checked_directory(&custody)?;
        let staged = PathBuf::from(&pending.stage_directory);
        checked_directory(&staged)?;
        let replacements = custody.join("replacement");
        fs::rename(&staged, &replacements)?;
        for name in DATABASES {
            normalize_image(&replacements.join(name))?;
        }
        sync_directory(&replacements)?;
        sync_directory(&custody)?;
        sync_directory(&base)?;
        sync_directory(profile)?;
        if let Some(parent) = staged.parent() {
            sync_directory(parent)?;
        }
        let replacement = identify_pair(&replacements)?;
        verify_pair(&replacements, &replacement)?;
        let archive_path = PathBuf::from(&pending.recovery_archive);
        let archive = path_identity(&archive_path)?
            .ok_or_else(|| invalid("Qualified Restore recovery archive is missing"))?;
        let absent = Pair {
            library: None,
            history: None,
        };
        let mut ledger = Ledger {
            transaction_id,
            snapshot_id,
            stage_directory: staged,
            recovery_directory: PathBuf::from(&pending.recovery_directory),
            recovery_archive: archive_path,
            mode: pending.mode,
            phase: PHASE.into(),
            had_library: false,
            had_history: false,
            profile_device: metadata.dev(),
            profile_inode: metadata.ino(),
            claimed_journal_sha256: [1; 32],
            state: Phase::Swapping,
            old: absent.clone(),
            initial_live: absent,
            initial_sidecars: [[None, None, None], [None, None, None]],
            replacement,
        };
        ledger.validate(lock)?;
        ledger.claimed_journal_sha256 = [0; 32];
        let anchor = RestoreAnchor {
            profile_device: metadata.dev(),
            profile_inode: metadata.ino(),
            transaction: transaction_id,
            staged_digest: staged_digest(&ledger, &archive)?,
        };
        Ok(Self {
            ledger,
            archive,
            anchor,
        })
    }

    pub(super) fn anchor(&self) -> RestoreAnchor {
        self.anchor
    }

    pub(super) fn publish(
        self,
        profile: &Path,
        request: ExitRequestFrame,
        deadline: Instant,
    ) -> io::Result<RestoreProof> {
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        require_startable(profile)?;
        let identity = request
            .restore_proof([0; 32])
            .filter(|proof| proof.anchor == self.anchor)
            .ok_or_else(|| invalid("Qualified Restore draft does not match grant"))?;
        let custody = self.ledger.custody(profile);
        checked_directory(&custody)?;
        let draft = Draft {
            ledger: self.ledger,
            archive: self.archive,
            predecessor_session: identity.predecessor_session,
            witness_attempt: identity.witness_attempt,
        };
        let bytes = serde_json::to_vec(&draft).map_err(io::Error::other)?;
        if bytes.len() as u64 > LEDGER_LIMIT {
            return Err(invalid("Qualified Restore record is oversized"));
        }
        use std::io::Write;
        let mut temporary = NamedTempFile::new_in(&custody)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        temporary
            .persist_noclobber(custody.join(DRAFT))
            .map_err(|error| error.error)?;
        #[cfg(test)]
        test_fault(TestFault::DraftSync)?;
        sync_directory(&custody)?;
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        #[cfg(feature = "recovery-package-qualification")]
        crate::recovery_package_trace::qualified_restore_prepared();
        Ok(RestoreProof {
            journal_digest: Sha256::digest(&bytes).into(),
            ..identity
        })
    }
}

fn normalize_image(path: &Path) -> io::Result<()> {
    let file = open_image(path)?;
    let connection = rusqlite::Connection::open(path).map_err(io::Error::other)?;
    let mode: String = connection
        .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
        .map_err(io::Error::other)?;
    if mode != "delete" {
        return Err(invalid("Qualified Restore image is not self-contained"));
    }
    drop(connection);
    file.sync_all()
}

fn identify_pair(dir: &Path) -> io::Result<Pair> {
    Ok(Pair {
        library: path_identity(&dir.join(DATABASES[0]))?,
        history: path_identity(&dir.join(DATABASES[1]))?,
    })
}

fn bounded_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_image(path)?
        .take(LEDGER_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LEDGER_LIMIT {
        return Err(invalid("Qualified Restore record is oversized"));
    }
    Ok(bytes)
}

pub(super) fn verify_work_journal(profile: &Path, proof: &RestoreProof) -> io::Result<bool> {
    let custody = profile
        .join(CUSTODY)
        .join(proof.anchor.transaction.to_string());
    checked_directory(&custody)?;
    let bytes = bounded_bytes(&custody.join(DRAFT))?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if digest != proof.journal_digest {
        return Ok(false);
    }
    let draft: Draft = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    Ok(draft.predecessor_session == proof.predecessor_session
        && draft.witness_attempt == proof.witness_attempt
        && draft.ledger.transaction_id == proof.anchor.transaction
        && (draft.ledger.profile_device, draft.ledger.profile_inode)
            == (proof.anchor.profile_device, proof.anchor.profile_inode)
        && staged_digest(&draft.ledger, &draft.archive)? == proof.anchor.staged_digest)
}

fn staged_digest(ledger: &Ledger, archive: &Image) -> io::Result<[u8; 32]> {
    let bytes = serde_json::to_vec(&(
        &ledger.transaction_id,
        &ledger.snapshot_id,
        &ledger.mode,
        &ledger.old,
        &ledger.replacement,
        archive,
    ))
    .map_err(io::Error::other)?;
    Ok(Sha256::digest(bytes).into())
}

/// A qualified draft can only enter SWAPPING through the exact, consumed
/// successor authority. Recovery never calls this function.
pub(super) fn first_apply(
    lock: &ProfileLock,
    session: Uuid,
    authorization: RestoreAuthorization,
) -> io::Result<bool> {
    require_startable(&lock.profile_dir)?;
    let proof = authorization
        .into_proof(session)
        .ok_or_else(|| invalid("Qualified Restore successor session differs"))?;
    let profile = &lock.profile_dir;
    let metadata = lock._file.metadata()?;
    if (proof.anchor.profile_device, proof.anchor.profile_inode) != (metadata.dev(), metadata.ino())
        || proof.anchor.transaction.is_nil()
    {
        return Err(invalid(
            "Qualified Restore claim belongs to another profile",
        ));
    }
    let custody = profile
        .join(CUSTODY)
        .join(proof.anchor.transaction.to_string());
    checked_directory(&custody)?;
    let bytes = bounded_bytes(&custody.join(DRAFT))?;
    let journal_digest: [u8; 32] = Sha256::digest(&bytes).into();
    if journal_digest != proof.journal_digest {
        return Err(invalid("Qualified Restore draft digest differs"));
    }
    let mut draft: Draft = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    // The digest is derived from the draft bytes. It is recorded only in the
    // later recovery ledger, avoiding a self-referential draft digest.
    if draft.ledger.claimed_journal_sha256 != [0; 32] {
        return Err(invalid(
            "Qualified Restore draft unexpectedly contains a claim",
        ));
    }
    draft.ledger.claimed_journal_sha256 = journal_digest;
    draft.ledger.validate(lock)?;
    if draft.ledger.state != Phase::Swapping
        || draft.ledger.transaction_id != proof.anchor.transaction
        || draft.predecessor_session != proof.predecessor_session
        || draft.witness_attempt != proof.witness_attempt
        || staged_digest(&draft.ledger, &draft.archive)? != proof.anchor.staged_digest
        || path_identity(&draft.ledger.recovery_archive)?.as_ref() != Some(&draft.archive)
    {
        return Err(invalid("Qualified Restore draft differs from its claim"));
    }
    let originals = custody.join("original");
    let replacements = custody.join("replacement");
    checked_directory(&replacements)?;
    verify_pair(&replacements, &draft.ledger.replacement)?;
    super::validate_installed_pair(&replacements).map_err(io::Error::other)?;
    // The predecessor is now gone. Capture the exact old state including
    // committed WAL records, without spending any predecessor grant time.
    fs::create_dir(&originals)?;
    for name in DATABASES {
        let path = profile.join(name);
        if path_identity(&path)?.is_some() {
            let connection = rusqlite::Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .map_err(io::Error::other)?;
            crate::backup_archive::sqlite_online_snapshot(&connection, &originals.join(name))
                .map_err(io::Error::other)?;
            drop(connection);
            normalize_image(&originals.join(name))?;
        }
    }
    sync_directory(&originals)?;
    sync_directory(&custody)?;
    draft.ledger.old = identify_pair(&originals)?;
    draft.ledger.had_library = draft.ledger.old.library.is_some();
    draft.ledger.had_history = draft.ledger.old.history.is_some();
    verify_pair(&originals, &draft.ledger.old)?;
    draft.ledger.initial_live = identify_pair(profile)?;
    for (index, name) in DATABASES.into_iter().enumerate() {
        for (sidecar_index, suffix) in SIDECARS.into_iter().enumerate() {
            draft.ledger.initial_sidecars[index][sidecar_index] =
                path_identity(&profile.join(format!("{name}{suffix}")))?;
        }
    }
    verify_initial_live(profile, &draft.ledger)?;
    // Check again next to publication. No live path has changed yet.
    require_startable(profile)?;
    draft.ledger.store(profile)?;
    for (name, replacement) in DATABASES.into_iter().zip(draft.ledger.replacement.images()) {
        restore_role(profile, &replacements, name, replacement)?;
        #[cfg(test)]
        if name == DATABASES[0] {
            test_fault(TestFault::InstallFirst)?;
        }
    }
    sync_directory(profile)?;
    verify_pair(profile, &draft.ledger.replacement)?;
    draft.ledger.state = Phase::Committed;
    draft.ledger.store(profile)?;
    recover(lock)
}

fn verify_initial_live(profile: &Path, ledger: &Ledger) -> io::Result<()> {
    for (index, name) in DATABASES.into_iter().enumerate() {
        if &path_identity(&profile.join(name))? != ledger.initial_live.images()[index] {
            return Err(invalid("Live database changed before qualified Restore"));
        }
        for (sidecar_index, suffix) in SIDECARS.into_iter().enumerate() {
            if path_identity(&profile.join(format!("{name}{suffix}")))?
                != ledger.initial_sidecars[index][sidecar_index]
            {
                return Err(invalid(
                    "Live database sidecar changed before qualified Restore",
                ));
            }
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn open_image(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(invalid("Invalid qualified Restore file identity"));
    }
    Ok(file)
}

fn identity(file: &mut File) -> io::Result<Image> {
    let mut hash = Sha256::new();
    let bytes = io::copy(file, &mut hash)?;
    Ok(Image {
        bytes,
        sha256: hash.finalize().into(),
    })
}

fn path_identity(path: &Path) -> io::Result<Option<Image>> {
    match open_image(path) {
        Ok(mut file) => identity(&mut file).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn checked_directory(path: &Path) -> io::Result<()> {
    if path.canonicalize()? != path || !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("Invalid qualified Restore directory"));
    }
    Ok(())
}

pub(super) fn require_startable(profile: &Path) -> io::Result<()> {
    if super::pending_restore_exists(profile).map_err(io::Error::other)?
        || crate::factory_reset::qualified_restore_reset_conflict(profile)
            .map_err(io::Error::other)?
    {
        return Err(invalid(
            "A legacy Restore or Reset transaction is unresolved",
        ));
    }
    Ok(())
}

impl Ledger {
    fn custody(&self, profile: &Path) -> PathBuf {
        profile.join(CUSTODY).join(self.transaction_id.to_string())
    }

    fn validate(&self, lock: &ProfileLock) -> io::Result<()> {
        let profile = &lock.profile_dir;
        let metadata = lock._file.metadata()?;
        let transaction = self.transaction_id.to_string();
        if self.phase != PHASE
            || self.transaction_id.is_nil()
            || self.snapshot_id.is_nil()
            || self.claimed_journal_sha256 == [0; 32]
            || (self.profile_device, self.profile_inode) != (metadata.dev(), metadata.ino())
            || self.stage_directory != profile.join(".backup-restore-stage").join(&transaction)
            || self.recovery_directory
                != profile.join(".backup-restore-recovery").join(&transaction)
            || self.recovery_archive
                != profile
                    .join("backup-recovery")
                    .join(format!("pre-restore-{transaction}.burrata-backup"))
            || self.had_library != self.old.library.is_some()
            || self.had_history != self.old.history.is_some()
            || self
                .replacement
                .images()
                .iter()
                .any(|image| image.is_none())
        {
            return Err(invalid(
                "Qualified Restore ledger does not belong to this profile",
            ));
        }
        Ok(())
    }

    fn store(&self, profile: &Path) -> io::Result<()> {
        atomic_json(&profile.join(PENDING_RESTORE_FILE), self).map_err(io::Error::other)
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn clear_sidecars(profile: &Path, name: &str) -> io::Result<()> {
    for suffix in SIDECARS {
        let path = profile.join(format!("{name}{suffix}"));
        match path_identity(&path)? {
            Some(_) => remove_file(&path)?,
            None => {}
        }
    }
    Ok(())
}

fn verify_pair(profile: &Path, pair: &Pair) -> io::Result<()> {
    for (name, expected) in DATABASES.into_iter().zip(pair.images()) {
        if &path_identity(&profile.join(name))? != expected {
            return Err(invalid("Qualified Restore database identity differs"));
        }
        for suffix in SIDECARS {
            if path_identity(&profile.join(format!("{name}{suffix}")))?.is_some() {
                return Err(invalid(
                    "Unexpected sidecar in qualified Restore terminal pair",
                ));
            }
        }
    }
    Ok(())
}

fn verify_interrupted_live(profile: &Path, ledger: &Ledger) -> io::Result<()> {
    for (index, name) in DATABASES.into_iter().enumerate() {
        let actual = path_identity(&profile.join(name))?;
        if actual.is_some()
            && &actual != ledger.initial_live.images()[index]
            && &actual != ledger.old.images()[index]
            && &actual != ledger.replacement.images()[index]
        {
            return Err(invalid(
                "Foreign live database in qualified Restore recovery",
            ));
        }
        for (sidecar_index, suffix) in SIDECARS.into_iter().enumerate() {
            let path = profile.join(format!("{name}{suffix}"));
            let actual = path_identity(&path)?;
            if actual.is_some() && actual != ledger.initial_sidecars[index][sidecar_index] {
                return Err(invalid("Foreign sidecar in qualified Restore recovery"));
            }
        }
    }
    Ok(())
}

fn restore_role(
    profile: &Path,
    sources: &Path,
    name: &str,
    expected: &Option<Image>,
) -> io::Result<()> {
    clear_sidecars(profile, name)?;
    let target = profile.join(name);
    if expected.is_none() {
        path_identity(&target)?;
        return remove_file(&target);
    }
    let mut source = open_image(&sources.join(name))?;
    // Copy through an owned temporary. Never consume the immutable rollback source.
    let mut replacement = NamedTempFile::new_in(profile)?;
    io::copy(&mut source, replacement.as_file_mut())?;
    replacement.as_file().sync_all()?;
    let mut check = replacement.reopen()?;
    if Some(identity(&mut check)?) != *expected {
        return Err(invalid("Qualified Restore recovery image changed"));
    }
    path_identity(&target)?;
    replacement.persist(&target).map_err(|error| error.error)?;
    sync_directory(profile)
}

fn remove_owned_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(_) => {
            checked_directory(path)?;
            fs::remove_dir_all(path)?;
        }
    }
    if let Some(parent) = path.parent().filter(|parent| parent.is_dir()) {
        checked_directory(parent)?;
        sync_directory(parent)?;
    }
    Ok(())
}

/// Must run under the existing profile lock before any mutable database open,
/// reset, or abandoned-stage cleanup. Legacy journals are left to their reader.
pub(super) fn recover(lock: &ProfileLock) -> io::Result<bool> {
    let profile = &lock.profile_dir;
    let path = profile.join(PENDING_RESTORE_FILE);
    let bytes = match bounded_bytes(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let envelope: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if envelope.get("phase").and_then(serde_json::Value::as_str) != Some(PHASE) {
        return Ok(false);
    }
    let mut ledger: Ledger = serde_json::from_value(envelope).map_err(io::Error::other)?;
    ledger.validate(lock)?;
    if crate::factory_reset::qualified_restore_reset_conflict(profile).map_err(io::Error::other)? {
        return Err(invalid(
            "Qualified Restore and unresolved Reset cannot share the profile",
        ));
    }
    let custody = ledger.custody(profile);
    let originals = custody.join("original");
    if matches!(ledger.state, Phase::Swapping | Phase::RollingBack) {
        checked_directory(&originals)?;
        // Refuse before changing either live role if an original is missing.
        verify_pair(&originals, &ledger.old)?;
        verify_interrupted_live(profile, &ledger)?;
        ledger.state = Phase::RollingBack;
        ledger.store(profile)?;
        for (name, original) in DATABASES.into_iter().zip(ledger.old.images()) {
            restore_role(profile, &originals, name, original)?;
            #[cfg(test)]
            if name == DATABASES[0] {
                test_fault(TestFault::RollbackFirst)?;
            }
        }
        sync_directory(profile)?;
        verify_pair(profile, &ledger.old)?;
        ledger.state = Phase::RolledBack;
        ledger.store(profile)?;
    }
    let committed = ledger.state == Phase::Committed;
    let selected = if committed {
        &ledger.replacement
    } else {
        &ledger.old
    };
    verify_pair(profile, selected)?;
    // A visible terminal rename may have preceded a directory sync error.
    sync_directory(profile)?;
    remove_owned_directory(&custody)?;
    remove_file(&path)?;
    sync_directory(profile)?;
    Ok(committed)
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestFault {
    DraftSync,
    CommitSync,
    InstallFirst,
    RollbackFirst,
}

#[cfg(test)]
thread_local! {
    static TEST_FAULT: std::cell::Cell<Option<TestFault>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn test_fault(point: TestFault) -> io::Result<()> {
    if !TEST_FAULT.with(|slot| slot.get() == Some(point)) {
        return Ok(());
    }
    TEST_FAULT.with(|slot| slot.set(None));
    if point == TestFault::RollbackFirst {
        // Only the explicitly selected fixture child arms this fault.
        std::process::exit(77);
    }
    Err(io::Error::other(
        "injected qualified Restore durability fault",
    ))
}

#[cfg(test)]
pub(super) fn test_after_journal_rename(path: &Path) -> io::Result<()> {
    if TEST_FAULT.with(|slot| slot.get() == Some(TestFault::CommitSync))
        && path.file_name().and_then(|name| name.to_str()) == Some(PENDING_RESTORE_FILE)
        && serde_json::from_slice::<Ledger>(&bounded_bytes(path)?)
            .map_err(io::Error::other)?
            .state
            == Phase::Committed
    {
        test_fault(TestFault::CommitSync)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup_manager::{acquire_profile_lock, apply_pending_restore_with_admission};

    fn images(dir: &Path, values: [&[u8]; 2]) -> Pair {
        fs::create_dir_all(dir).unwrap();
        for (name, value) in DATABASES.into_iter().zip(values) {
            fs::write(dir.join(name), value).unwrap();
        }
        Pair {
            library: path_identity(&dir.join(DATABASES[0])).unwrap(),
            history: path_identity(&dir.join(DATABASES[1])).unwrap(),
        }
    }

    fn fixture(lock: &ProfileLock, state: Phase) -> Ledger {
        let transaction_id = Uuid::new_v4();
        let transaction = transaction_id.to_string();
        let profile = &lock.profile_dir;
        let stage_directory = profile.join(".backup-restore-stage").join(&transaction);
        let recovery_directory = profile.join(".backup-restore-recovery").join(&transaction);
        let custody = profile.join(CUSTODY).join(&transaction);
        let old = images(&custody.join("original"), [b"old library", b"old history"]);
        let replacement = images(
            &custody.join("replacement"),
            [b"new library", b"new history"],
        );
        let metadata = lock._file.metadata().unwrap();
        Ledger {
            transaction_id,
            snapshot_id: Uuid::new_v4(),
            stage_directory,
            recovery_directory,
            recovery_archive: profile
                .join("backup-recovery")
                .join(format!("pre-restore-{transaction}.burrata-backup")),
            mode: super::super::RestoreMode::Replace,
            phase: PHASE.into(),
            had_library: true,
            had_history: true,
            profile_device: metadata.dev(),
            profile_inode: metadata.ino(),
            claimed_journal_sha256: [1; 32],
            state,
            initial_live: old.clone(),
            initial_sidecars: [[None, None, None], [None, None, None]],
            old,
            replacement,
        }
    }

    fn sqlite_pair(directory: &Path, label: &str) {
        fs::create_dir_all(directory).unwrap();
        for name in DATABASES {
            let db = rusqlite::Connection::open(directory.join(name)).unwrap();
            db.execute("CREATE TABLE fixture (value TEXT NOT NULL)", [])
                .unwrap();
            db.execute("INSERT INTO fixture VALUES (?1)", [label])
                .unwrap();
        }
    }

    #[test]
    fn qualified_draft_applies_only_with_exact_successor_authority() {
        for outcome in ["no_claim", "wrong_claim", "wrong_session", "exact"] {
            let temporary = tempfile::tempdir().unwrap();
            let lock = acquire_profile_lock(temporary.path()).unwrap();
            let profile = &lock.profile_dir;
            let transaction = Uuid::new_v4();
            let snapshot = Uuid::new_v4();
            let stage = profile
                .join(".backup-restore-stage")
                .join(transaction.to_string());
            let recovery = profile
                .join(".backup-restore-recovery")
                .join(transaction.to_string());
            let archive = profile
                .join("backup-recovery")
                .join(format!("pre-restore-{transaction}.burrata-backup"));
            fs::create_dir_all(archive.parent().unwrap()).unwrap();
            fs::write(&archive, b"verified recovery archive fixture").unwrap();
            sqlite_pair(profile, "old");
            sqlite_pair(&stage, "new");
            let pending = super::super::PendingRestoreWire {
                transaction_id: transaction.to_string(),
                snapshot_id: snapshot.to_string(),
                stage_directory: stage.to_str().unwrap().into(),
                recovery_directory: recovery.to_str().unwrap().into(),
                recovery_archive: archive.to_str().unwrap().into(),
                mode: super::super::RestoreMode::Replace,
                phase: "prepared".into(),
                had_library: true,
                had_history: true,
            };
            let draft = PreparedDraft::new(&lock, &pending).unwrap();
            let request =
                ExitRequestFrame::first_at(Uuid::new_v4(), 1).with_restore(draft.anchor());
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            let mut proof = draft.publish(profile, request, deadline).unwrap();
            let session = Uuid::new_v4();
            assert!(verify_work_journal(profile, &proof).unwrap());
            assert!(!recover(&lock).unwrap());
            match outcome {
                "no_claim" => {}
                "wrong_claim" => {
                    proof.journal_digest[0] ^= 1;
                    assert!(first_apply(
                        &lock,
                        session,
                        RestoreAuthorization::fixture(proof, session)
                    )
                    .is_err());
                }
                "wrong_session" => {
                    assert!(first_apply(
                        &lock,
                        Uuid::new_v4(),
                        RestoreAuthorization::fixture(proof, session)
                    )
                    .is_err());
                }
                "exact" => {
                    assert!(first_apply(
                        &lock,
                        session,
                        RestoreAuthorization::fixture(proof, session)
                    )
                    .unwrap());
                    assert!(!first_apply(
                        &lock,
                        session,
                        RestoreAuthorization::fixture(proof, session)
                    )
                    .unwrap_or(false));
                }
                _ => unreachable!(),
            }
            for name in DATABASES {
                let db = rusqlite::Connection::open(profile.join(name)).unwrap();
                let label: String = db
                    .query_row("SELECT value FROM fixture", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(label, if outcome == "exact" { "new" } else { "old" });
            }
            assert!(!profile.join(PENDING_RESTORE_FILE).exists());
        }
    }

    const DURABILITY_CHILD: &str = "BURRATA_TEST_RESTORE_DURABILITY_CHILD";
    const DURABILITY_PROFILE: &str = "BURRATA_TEST_RESTORE_DURABILITY_PROFILE";

    #[test]
    fn qualified_restore_durability_child() {
        let Ok(mode) = std::env::var(DURABILITY_CHILD) else {
            return;
        };
        let profile = PathBuf::from(std::env::var_os(DURABILITY_PROFILE).unwrap());
        let lock = acquire_profile_lock(&profile).unwrap();
        match mode.as_str() {
            "wal" => {
                let mut writers = Vec::new();
                for (index, name) in DATABASES.into_iter().enumerate() {
                    let db = rusqlite::Connection::open(profile.join(name)).unwrap();
                    db.execute_batch(
                        "CREATE TABLE fixture(value TEXT NOT NULL);
                         PRAGMA journal_mode=WAL;
                         PRAGMA synchronous=FULL;
                         PRAGMA wal_autocheckpoint=0;",
                    )
                    .unwrap();
                    db.execute(
                        "INSERT INTO fixture VALUES (?1)",
                        [format!("wal-old-{index}")],
                    )
                    .unwrap();
                    writers.push(db);
                }
                assert_eq!(writers.len(), DATABASES.len());
                // Leave the committed WAL unread by a close-time checkpoint.
                std::process::exit(76);
            }
            "rollback" => {
                TEST_FAULT.with(|slot| slot.set(Some(TestFault::RollbackFirst)));
                recover(&lock).unwrap();
                panic!("first rollback placement did not terminate the child");
            }
            _ => panic!("unexpected durability child mode"),
        }
    }

    fn durability_child(profile: &Path, mode: &str, code: i32) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "backup_manager::qualified_restore_swap::tests::qualified_restore_durability_child",
            ])
            .env(DURABILITY_CHILD, mode)
            .env(DURABILITY_PROFILE, profile)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code), "durability child {mode}");
    }

    fn durability_draft(lock: &ProfileLock) -> PreparedDraft {
        let profile = &lock.profile_dir;
        let transaction = Uuid::new_v4().to_string();
        let stage = profile.join(".backup-restore-stage").join(&transaction);
        fs::create_dir_all(&stage).unwrap();
        for (index, name) in DATABASES.into_iter().enumerate() {
            let db = rusqlite::Connection::open(stage.join(name)).unwrap();
            db.execute("CREATE TABLE fixture(value TEXT NOT NULL)", [])
                .unwrap();
            db.execute(
                "INSERT INTO fixture VALUES (?1)",
                [format!("replacement-{index}")],
            )
            .unwrap();
        }
        let archive = profile
            .join("backup-recovery")
            .join(format!("pre-restore-{transaction}.burrata-backup"));
        fs::create_dir_all(archive.parent().unwrap()).unwrap();
        fs::write(&archive, b"qualified durability archive identity fixture").unwrap();
        PreparedDraft::new(
            lock,
            &super::super::PendingRestoreWire {
                transaction_id: transaction.clone(),
                snapshot_id: Uuid::new_v4().to_string(),
                stage_directory: stage.to_str().unwrap().into(),
                recovery_directory: profile
                    .join(".backup-restore-recovery")
                    .join(transaction)
                    .to_str()
                    .unwrap()
                    .into(),
                recovery_archive: archive.to_str().unwrap().into(),
                mode: super::super::RestoreMode::Replace,
                phase: "prepared".into(),
                had_library: true,
                had_history: true,
            },
        )
        .unwrap()
    }

    #[test]
    fn qualified_restore_durability_reopens_exact_wal_or_committed_pair() {
        for case in [
            "clean",
            "draft_sync",
            "commit_visible",
            "commit_lost",
            "rollback_exit",
        ] {
            let profile_dir = tempfile::tempdir().unwrap();
            let profile = profile_dir.path();
            durability_child(profile, "wal", 76);
            let main_only = tempfile::tempdir().unwrap();
            for name in DATABASES {
                assert!(
                    profile
                        .join(format!("{name}-wal"))
                        .metadata()
                        .unwrap()
                        .len()
                        > 32
                );
                let path = main_only.path().join(name);
                fs::copy(profile.join(name), &path).unwrap();
                let db = rusqlite::Connection::open(path).unwrap();
                assert_eq!(
                    db.query_row("SELECT count(*) FROM fixture", [], |r| r.get::<_, i64>(0))
                        .unwrap(),
                    0
                );
            }

            let lock = acquire_profile_lock(profile).unwrap();
            let draft = durability_draft(&lock);
            let draft_path = draft.ledger.custody(profile).join(DRAFT);
            let original_main = identify_pair(profile).unwrap();
            let replacement = draft.ledger.replacement.clone();
            let mut rolled_back = None;
            let request =
                ExitRequestFrame::first_at(Uuid::new_v4(), 1).with_restore(draft.anchor());
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            let ledger_path = profile.join(PENDING_RESTORE_FILE);
            if case == "draft_sync" {
                TEST_FAULT.with(|slot| slot.set(Some(TestFault::DraftSync)));
                assert_eq!(
                    draft
                        .publish(profile, request, deadline)
                        .unwrap_err()
                        .to_string(),
                    "injected qualified Restore durability fault"
                );
                assert!(draft_path.is_file());
                // No proof is returned to the Work/claim producer.
                assert!(!ledger_path.exists());
            } else {
                let proof = draft.publish(profile, request, deadline).unwrap();
                let session = Uuid::new_v4();
                let fault = match case {
                    "commit_visible" | "commit_lost" => Some(TestFault::CommitSync),
                    "rollback_exit" => Some(TestFault::InstallFirst),
                    _ => None,
                };
                TEST_FAULT.with(|slot| slot.set(fault));
                let outcome = first_apply(
                    &lock,
                    session,
                    RestoreAuthorization::fixture(proof, session),
                );
                if fault.is_none() {
                    assert!(outcome.unwrap());
                } else {
                    assert!(outcome
                        .unwrap_err()
                        .to_string()
                        .contains("injected qualified Restore durability fault"));
                    let mut ledger: Ledger =
                        serde_json::from_slice(&bounded_bytes(&ledger_path).unwrap()).unwrap();
                    assert_eq!(
                        ledger.state,
                        if case == "rollback_exit" {
                            Phase::Swapping
                        } else {
                            Phase::Committed
                        }
                    );
                    rolled_back = Some(ledger.old.clone());
                    if case == "rollback_exit" {
                        let mixed = identify_pair(profile).unwrap();
                        assert_eq!(mixed.library, replacement.library);
                        assert_eq!(mixed.history, original_main.history);
                    }
                    if case == "commit_lost" {
                        // Model the previously durable name surviving the unsynced rename.
                        ledger.state = Phase::Swapping;
                        ledger.store(profile).unwrap();
                    }
                }
            }
            drop(lock);
            if case == "rollback_exit" {
                durability_child(profile, "rollback", 77);
                let ledger: Ledger =
                    serde_json::from_slice(&bounded_bytes(&ledger_path).unwrap()).unwrap();
                assert_eq!(ledger.state, Phase::RollingBack);
                for (index, name) in DATABASES.into_iter().enumerate() {
                    let expected = if index == 0 {
                        &ledger.old
                    } else {
                        &ledger.initial_live
                    };
                    assert_eq!(
                        &path_identity(&profile.join(name)).unwrap(),
                        expected.images()[index]
                    );
                }
            }

            for reopen in 0..2 {
                let lock = acquire_profile_lock(profile).unwrap();
                assert_eq!(
                    recover(&lock).unwrap(),
                    reopen == 0 && case == "commit_visible",
                    "{case}/{reopen}",
                );
                assert!(!ledger_path.exists(), "{case}/{reopen}");
                let expected = if matches!(case, "clean" | "commit_visible") {
                    verify_pair(profile, &replacement).unwrap();
                    "replacement"
                } else {
                    if case == "draft_sync" {
                        assert_eq!(
                            identify_pair(profile).unwrap().images(),
                            original_main.images()
                        );
                        assert!(draft_path.is_file());
                    } else {
                        verify_pair(profile, rolled_back.as_ref().unwrap()).unwrap();
                    }
                    "wal-old"
                };
                for (index, name) in DATABASES.into_iter().enumerate() {
                    let db = rusqlite::Connection::open_with_flags(
                        profile.join(name),
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )
                    .unwrap();
                    let rows: (i64, String) = db
                        .query_row("SELECT count(*), min(value) FROM fixture", [], |row| {
                            Ok((row.get(0)?, row.get(1)?))
                        })
                        .unwrap();
                    assert_eq!(rows, (1, format!("{expected}-{index}")), "{case}/{reopen}");
                }
            }
        }
    }

    #[test]
    fn qualified_swap_fault_prefixes_recover_before_open() {
        for (state, live, committed) in [
            (
                Phase::Swapping,
                [b"new library".as_slice(), b"old history"],
                false,
            ),
            (
                Phase::RollingBack,
                [b"old library".as_slice(), b"new history"],
                false,
            ),
            (
                Phase::Committed,
                [b"new library".as_slice(), b"new history"],
                true,
            ),
            (
                Phase::RolledBack,
                [b"old library".as_slice(), b"old history"],
                false,
            ),
        ] {
            let temporary = tempfile::tempdir().unwrap();
            let lock = acquire_profile_lock(temporary.path()).unwrap();
            let profile = &lock.profile_dir;
            let ledger = fixture(&lock, state);
            images(profile, live);
            ledger.store(profile).unwrap();
            let staging = crate::backup_staging::BackupStaging::open(profile).unwrap();
            let abandoned = staging.create_profile_stage("sqlite-snapshot").unwrap();
            let abandoned_path = abandoned.path().to_owned();
            std::mem::forget(abandoned);
            let restore_pending = super::super::pending_restore_exists(profile).unwrap();
            assert!(matches!(
                crate::factory_reset::prepare_startup_with_admission(
                    profile,
                    restore_pending,
                    true
                )
                .unwrap(),
                crate::factory_reset::Startup::Idle
            ));
            staging.cleanup_abandoned().unwrap();
            assert!(!abandoned_path.exists());
            assert!(ledger
                .custody(profile)
                .join("original")
                .join(DATABASES[0])
                .exists());
            let refusal =
                apply_pending_restore_with_admission(profile, &staging, true).unwrap_err();
            assert_eq!(refusal, "Pending restore phase is invalid");
            if matches!(state, Phase::Committed | Phase::RolledBack) {
                fs::remove_file(ledger.custody(profile).join("original").join(DATABASES[0]))
                    .unwrap();
            }
            assert_eq!(recover(&lock).unwrap(), committed);
            let selected = if committed {
                &ledger.replacement
            } else {
                &ledger.old
            };
            verify_pair(profile, selected).unwrap();
            assert!(!profile.join(PENDING_RESTORE_FILE).exists());
            assert!(!recover(&lock).unwrap());
            verify_pair(profile, selected).unwrap();
        }
    }

    #[test]
    fn qualified_publication_refuses_pending_legacy_restore_and_reset() {
        let temporary = tempfile::tempdir().unwrap();
        let lock = acquire_profile_lock(temporary.path()).unwrap();
        let profile = &lock.profile_dir;
        require_startable(profile).unwrap();
        let pending = profile.join(PENDING_RESTORE_FILE);
        fs::write(&pending, b"legacy pending").unwrap();
        assert!(require_startable(profile).is_err());
        fs::remove_file(pending).unwrap();
        crate::factory_reset::stage(profile, &[]).unwrap();
        assert!(require_startable(profile).is_err());
    }

    #[test]
    fn qualified_swap_refuses_foreign_live_role_before_replacing_the_other() {
        let temporary = tempfile::tempdir().unwrap();
        let lock = acquire_profile_lock(temporary.path()).unwrap();
        let profile = &lock.profile_dir;
        let ledger = fixture(&lock, Phase::RollingBack);
        let mixed = images(profile, [b"new library", b"unrelated history"]);
        ledger.store(profile).unwrap();
        assert!(recover(&lock).is_err());
        verify_pair(profile, &mixed).unwrap();
    }

    #[test]
    fn qualified_swap_refuses_corrupt_rollback_copy_before_touching_live_pair() {
        let temporary = tempfile::tempdir().unwrap();
        let lock = acquire_profile_lock(temporary.path()).unwrap();
        let profile = &lock.profile_dir;
        let ledger = fixture(&lock, Phase::RollingBack);
        let mixed = images(profile, [b"old library", b"new history"]);
        fs::write(
            ledger.custody(profile).join("original").join(DATABASES[1]),
            b"foreign",
        )
        .unwrap();
        ledger.store(profile).unwrap();
        assert!(recover(&lock).is_err());
        verify_pair(profile, &mixed).unwrap();
        assert!(profile.join(PENDING_RESTORE_FILE).exists());
    }
}
