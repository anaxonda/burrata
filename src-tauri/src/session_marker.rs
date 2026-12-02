//! Profile-local crash marker. The caller must hold the existing ProfileLock.

use super::ProfileLock;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

// The archive writer projects SQLite/settings/history/playback components. This
// operational file stays at the profile root and is never one of those inputs.
const FILE_NAME: &str = ".burrata-session-marker.json";
const VERSION: u8 = 1;
const MAX_BYTES: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviousSession {
    FirstUse,
    Clean,
    Unclean,
    Unreadable,
}

#[derive(Debug)]
pub(crate) struct ArmedSession {
    id: Uuid,
    pub(crate) previous: PreviousSession,
}

impl ArmedSession {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Marker {
    version: u8,
    session_id: Uuid,
    phase: Phase,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Armed,
    Clean,
}

enum ReadMarker {
    Missing,
    Valid(Marker),
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteStep {
    BeforeReplace,
    BeforeDirectorySync,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl ProfileLock {
    #[cfg(target_os = "linux")]
    pub(crate) fn previous_armed_session(&self) -> io::Result<Option<Uuid>> {
        Ok(match read_marker(&self.profile_dir.join(FILE_NAME))? {
            ReadMarker::Valid(marker) if marker.phase == Phase::Armed => Some(marker.session_id),
            _ => None,
        })
    }

    pub(crate) fn arm_session_marker(&self) -> io::Result<ArmedSession> {
        self.arm_marker_with(|_| Ok(()))
    }

    fn arm_marker_with(
        &self,
        step: impl FnMut(WriteStep) -> io::Result<()>,
    ) -> io::Result<ArmedSession> {
        let mut owner = self
            .marker_owner
            .lock()
            .map_err(|_| invalid("Session marker lock poisoned"))?;
        if owner.is_some() {
            return Err(invalid("This profile lock already armed a session"));
        }
        let path = self.profile_dir.join(FILE_NAME);
        let previous = match read_marker(&path)? {
            ReadMarker::Missing => PreviousSession::FirstUse,
            ReadMarker::Valid(marker) if marker.phase == Phase::Clean => PreviousSession::Clean,
            ReadMarker::Valid(_) => PreviousSession::Unclean,
            ReadMarker::Unreadable => PreviousSession::Unreadable,
        };
        let id = Uuid::new_v4();
        write_marker(
            &path,
            Marker {
                version: VERSION,
                session_id: id,
                phase: Phase::Armed,
            },
            step,
        )?;
        *owner = Some(id);
        Ok(ArmedSession { id, previous })
    }

    /// The shutdown coordinator calls this once its checkpoint and shutdown
    /// barrier succeeds. Merely dropping the lock or token leaves it armed.
    pub(crate) fn mark_session_clean(&self, session: &ArmedSession) -> io::Result<()> {
        self.clean_marker_with(session, |_| Ok(()))
    }

    fn clean_marker_with(
        &self,
        session: &ArmedSession,
        step: impl FnMut(WriteStep) -> io::Result<()>,
    ) -> io::Result<()> {
        let owner = self
            .marker_owner
            .lock()
            .map_err(|_| invalid("Session marker lock poisoned"))?;
        let path = self.profile_dir.join(FILE_NAME);
        let armed = Marker {
            version: VERSION,
            session_id: session.id,
            phase: Phase::Armed,
        };
        if *owner != Some(session.id)
            || !matches!(read_marker(&path)?, ReadMarker::Valid(current) if current == armed)
        {
            return Err(invalid("Session does not own the armed marker"));
        }
        let clean = Marker {
            phase: Phase::Clean,
            ..armed
        };
        if let Err(error) = write_marker(&path, clean, step) {
            // A directory-sync failure can occur after publication. Re-arm
            // that same incarnation before releasing its profile lock.
            if matches!(read_marker(&path), Ok(ReadMarker::Valid(current)) if current == clean) {
                write_marker(&path, armed, |_| Ok(())).map_err(|restore_error| {
                    io::Error::new(
                        restore_error.kind(),
                        "Clean marker durability and re-arm failed",
                    )
                })?;
            }
            return Err(error);
        }
        Ok(())
    }
}

fn regular(metadata: &Metadata) -> bool {
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    true
}

fn read_marker(path: &Path) -> io::Result<ReadMarker> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ReadMarker::Missing),
        Err(error) => return Err(error),
    };
    if !regular(&metadata) {
        return Err(invalid(
            "Session marker is not an ordinary single-link file",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Ok(ReadMarker::Unreadable);
        }
        Err(error) => return Err(error),
    };
    let opened = file.metadata()?;
    if !regular(&opened) || !single_link(&file)? {
        return Err(invalid("Session marker changed or points elsewhere"));
    }
    if opened.len() > MAX_BYTES {
        return Ok(ReadMarker::Unreadable);
    }
    let mut bytes = Vec::new();
    if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_BYTES {
        return Ok(ReadMarker::Unreadable);
    }
    match serde_json::from_slice::<Marker>(&bytes) {
        Ok(marker) if marker.version == VERSION && !marker.session_id.is_nil() => {
            Ok(ReadMarker::Valid(marker))
        }
        _ => Ok(ReadMarker::Unreadable),
    }
}

#[cfg(not(windows))]
fn single_link(_: &File) -> io::Result<bool> {
    Ok(true) // Unix link count is already checked by regular().
}

#[cfg(windows)]
fn single_link(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: File owns a live handle; Windows initializes the struct on success.
    unsafe {
        if GetFileInformationByHandle(file.as_raw_handle() as _, information.as_mut_ptr()) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(information.assume_init().nNumberOfLinks == 1)
    }
}

fn write_marker(
    path: &Path,
    marker: Marker,
    mut step: impl FnMut(WriteStep) -> io::Result<()>,
) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| invalid("Missing marker parent"))?;
    let mut temp = NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut temp, &marker)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    step(WriteStep::BeforeReplace)?;
    replace_marker(temp, path)?;
    step(WriteStep::BeforeDirectorySync)?;
    crate::backup_archive::sync_directory(directory)
}

#[cfg(not(windows))]
fn replace_marker(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    temp.persist(path).map(|_| ()).map_err(|error| error.error)
}

#[cfg(windows)]
fn replace_marker(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let source_path = temp.into_temp_path();
    let source: Vec<u16> = source_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: The paths are NUL-terminated UTF-16 owned by this function.
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup_manager::acquire_profile_lock;

    fn fail_at(target: WriteStep) -> impl FnMut(WriteStep) -> io::Result<()> {
        move |step| {
            if step == target {
                return Err(io::Error::other("controlled marker failure"));
            }
            Ok(())
        }
    }

    #[test]
    fn boot_classification_uses_durable_arm_and_fails_closed_on_io_error() {
        use crate::recovery_mode::{classify_boot_marker, RecoveryMode};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let lock = acquire_profile_lock(dir.path()).unwrap();
        let (mode, first) = classify_boot_marker(lock.arm_session_marker());
        assert_eq!(mode, RecoveryMode::Normal);
        let first = first.unwrap();
        assert_eq!(first.previous, PreviousSession::FirstUse);
        lock.mark_session_clean(&first).unwrap();
        drop(lock);

        let lock = acquire_profile_lock(dir.path()).unwrap();
        let (mode, clean) = classify_boot_marker(lock.arm_session_marker());
        assert_eq!(mode, RecoveryMode::Normal);
        assert_eq!(clean.unwrap().previous, PreviousSession::Clean);
        drop(lock);

        let lock = acquire_profile_lock(dir.path()).unwrap();
        let (mode, unclean) = classify_boot_marker(lock.arm_session_marker());
        assert_eq!(mode, RecoveryMode::Safe);
        assert_eq!(unclean.unwrap().previous, PreviousSession::Unclean);
        drop(lock);

        fs::write(&path, b"invalid marker").unwrap();
        let lock = acquire_profile_lock(dir.path()).unwrap();
        let (mode, unreadable) = classify_boot_marker(lock.arm_session_marker());
        assert_eq!(mode, RecoveryMode::Safe);
        assert_eq!(unreadable.unwrap().previous, PreviousSession::Unreadable);
        drop(lock);

        let lock = acquire_profile_lock(dir.path()).unwrap();
        let before = fs::read(&path).unwrap();
        let (mode, rejected) =
            classify_boot_marker(lock.arm_marker_with(fail_at(WriteStep::BeforeReplace)));
        assert_eq!(mode, RecoveryMode::Safe);
        assert!(rejected.is_none());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn first_clean_unclean_and_stale_token() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire_profile_lock(dir.path()).unwrap();
        let first = lock.arm_session_marker().unwrap();
        assert_eq!(first.previous, PreviousSession::FirstUse);
        assert!(lock.arm_session_marker().is_err());
        lock.mark_session_clean(&first).unwrap();
        drop(lock);
        let lock = acquire_profile_lock(dir.path()).unwrap();
        let next = lock.arm_session_marker().unwrap();
        assert_eq!(next.previous, PreviousSession::Clean);
        assert!(lock.mark_session_clean(&first).is_err());
        drop(lock);
        let lock = acquire_profile_lock(dir.path()).unwrap();
        assert_eq!(
            lock.arm_session_marker().unwrap().previous,
            PreviousSession::Unclean
        );
    }

    #[test]
    fn malformed_or_future_marker_is_unreadable() {
        for bytes in [
            b"broken".to_vec(),
            vec![b'x'; MAX_BYTES as usize + 1],
            br#"{"version":2,"sessionId":"11111111-1111-4111-8111-111111111111","phase":"clean"}"#
                .to_vec(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(FILE_NAME), bytes).unwrap();
            let lock = acquire_profile_lock(dir.path()).unwrap();
            assert_eq!(
                lock.arm_session_marker().unwrap().previous,
                PreviousSession::Unreadable
            );
        }
    }

    #[test]
    fn write_failures_preserve_or_rearm() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire_profile_lock(dir.path()).unwrap();
        let path = dir.path().join(FILE_NAME);
        assert!(lock
            .arm_marker_with(fail_at(WriteStep::BeforeReplace))
            .is_err());
        assert!(matches!(read_marker(&path).unwrap(), ReadMarker::Missing));
        let session = lock.arm_session_marker().unwrap();
        let original = fs::read(&path).unwrap();
        for point in [WriteStep::BeforeReplace, WriteStep::BeforeDirectorySync] {
            assert!(lock.clean_marker_with(&session, fail_at(point)).is_err());
            assert_eq!(fs::read(&path).unwrap(), original);
        }
        lock.mark_session_clean(&session).unwrap();
    }

    #[test]
    fn nonregular_marker_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        fs::create_dir(&path).unwrap();
        let lock = acquire_profile_lock(dir.path()).unwrap();
        assert!(lock.arm_session_marker().is_err());
        assert!(path.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_and_hardlink_markers_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("sentinel");
        let marker = dir.path().join(FILE_NAME);
        fs::write(&other, "unchanged").unwrap();
        let lock = acquire_profile_lock(dir.path()).unwrap();
        std::os::unix::fs::symlink(&other, &marker).unwrap();
        assert!(lock.arm_session_marker().is_err());
        fs::remove_file(&marker).unwrap();
        fs::hard_link(&other, &marker).unwrap();
        assert!(lock.arm_session_marker().is_err());
        assert_eq!(fs::read_to_string(&other).unwrap(), "unchanged");
    }
}
