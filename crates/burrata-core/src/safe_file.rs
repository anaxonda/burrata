//! The files of a library folder that local programs share: locks, the owner marker, the
//! discovery records with their credentials, and the log beside the folder. None is ever
//! opened through a link, and a credential is used only from a file that is this user's
//! alone. The folder's own owner and permissions are not judged: shared homes, containers
//! and NAS folders are normal.
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

/// What a program says about a discovery record of an older player.
pub const OUTDATED: &str = "Restart Burrata, then try again.";

const RECORD_LIMIT: u64 = 16 * 1024;

fn refused(path: &Path, why: &str) -> io::Error {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("Burrata will not use {name} because it {why}; remove it and try again."),
    )
}

fn open(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Nonblocking: a pipe put in the file's place must not hang the program.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .open(path)
        .map_err(|error| match std::fs::symlink_metadata(path) {
            Ok(found) if !found.is_file() => refused(path, "is not a plain file"),
            _ => error,
        })?;
    let opened = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if opened.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(refused(path, "is a link"));
        }
    }
    if !opened.is_file() {
        return Err(refused(path, "is not a plain file"));
    }
    Ok(file)
}

/// A lock file, created when missing.
pub fn open_lock(path: &Path) -> io::Result<File> {
    open(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        path,
    )
}

/// A log to append to, created when missing.
pub fn open_log(path: &Path) -> io::Result<File> {
    open(OpenOptions::new().append(true).create(true), path)
}

/// An existing plain file, for reading.
pub fn open_read(path: &Path) -> io::Result<File> {
    open(OpenOptions::new().read(true), path)
}

/// The contents of a plain file of at most `limit` bytes, never through a link.
pub fn read_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    read_from(&open_read(path)?, limit)
}

fn read_from(file: &File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    Ok(bytes)
}

/// A journal of destructive work, `None` when there is none: a plain file with one name,
/// of this user, that nobody else can write. On Windows the owner is checked; the access
/// list, usually inherited from the folder, is not.
pub fn read_own(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    // Never the advice to remove it: without it a half moved library looks like any other.
    let keep = |why: &str| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Burrata opens nothing while {} {why}. It says how to finish a restore or \
                 reset, so do not delete it: make it a plain file of your user, with no \
                 second name, that only you can change, then start Burrata again.",
                path.display()
            ),
        )
    };
    let file = open_read(path).map_err(|_| keep("cannot be opened as a plain file"))?;
    if !sole_name(&file) {
        return Err(keep("has a second name"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let data = file.metadata()?;
        // SAFETY: geteuid takes nothing and cannot fail.
        if data.uid() != unsafe { libc::geteuid() } {
            return Err(keep("belongs to another user"));
        }
        if data.mode() & 0o022 != 0 {
            return Err(keep("can be changed by other users"));
        }
    }
    #[cfg(windows)]
    if !windows::owned(&file)? {
        return Err(keep("belongs to another user"));
    }
    read_from(&file, limit).map(Some)
}

/// Whether the file has no second name, so that emptying it empties nothing else.
pub fn sole_name(file: &File) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().is_ok_and(|data| data.nlink() == 1)
    }
    #[cfg(windows)]
    {
        windows::links(file).is_ok_and(|links| links == 1)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        true
    }
}

/// What tells one file or folder from another, whatever path names it. The last component
/// is not followed.
pub fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(path).map(|data| (data.dev(), data.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Backup semantics open folders too; a reparse point is not followed.
        let file = OpenOptions::new()
            .access_mode(0)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(path)?;
        windows::facts(&file).map(|facts| {
            (
                u64::from(facts.dwVolumeSerialNumber),
                u64::from(facts.nFileIndexHigh) << 32 | u64::from(facts.nFileIndexLow),
            )
        })
    }
}

/// How many names the file has.
pub fn names(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(path).map(|data| data.nlink())
    }
    #[cfg(windows)]
    {
        windows::links(&open_read(path)?).map(u64::from)
    }
}

/// Rename over whatever is there. On Windows the call returns once the move is written.
pub fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
    #[cfg(windows)]
    {
        windows::rename_through(from, to)
    }
}

/// Write a small file through a new one renamed over it, so a link there is replaced, not followed.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = path.with_file_name(name);
    let _ = std::fs::remove_file(&temp);
    let result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// The opened file belongs to this user and nobody else can read it.
pub fn check_private(file: &File, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let data = file.metadata()?;
        // SAFETY: geteuid takes nothing and cannot fail.
        if data.uid() != unsafe { libc::geteuid() } {
            return Err(refused(path, "belongs to another user"));
        }
        if data.mode() & 0o077 != 0 {
            return Err(refused(path, "can be read by other users"));
        }
    }
    #[cfg(windows)]
    {
        if !windows::owned_and_private(file)? {
            return Err(refused(path, "can be read by other users"));
        }
    }
    let _ = (file, path);
    Ok(())
}

/// A discovery record (`automation.json`) that is safe to take a credential from: a private
/// plain file holding the current format. An older player's record gives [`OUTDATED`]; its
/// token is a lasting one and is never sent.
pub fn read_record(path: &Path) -> io::Result<serde_json::Value> {
    let file = open(OpenOptions::new().read(true), path)?;
    let bytes = read_from(&file, RECORD_LIMIT)?;
    let record: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not a discovery record"))?;
    let current = record["pid"].as_u64().is_some_and(|pid| pid > 0)
        && matches!(record["identity"].as_str(), Some("app" | "server"))
        && record["token"].as_str().is_some_and(|token| {
            token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    if !current {
        return Err(io::Error::new(io::ErrorKind::Unsupported, OUTDATED));
    }
    check_private(&file, path)?;
    Ok(record)
}

#[cfg(windows)]
mod windows {
    use std::{fs::File, io, os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE},
        Security::{
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            EqualSid, GetAce, GetTokenInformation, TokenOwner, TokenUser, ACCESS_ALLOWED_ACE, ACL,
            DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION,
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    pub(super) fn links(file: &File) -> io::Result<u32> {
        facts(file).map(|facts| facts.nNumberOfLinks)
    }

    pub(super) fn rename_through(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let wide = |path: &std::path::Path| -> Vec<u16> {
            path.as_os_str().encode_wide().chain([0]).collect()
        };
        let (from, to) = (wide(from), wide(to));
        // SAFETY: both are NUL-terminated and live through the call.
        let moved = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn facts(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        // SAFETY: the structure is plain data the call fills for this open handle.
        unsafe {
            let mut facts: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(file.as_raw_handle(), &mut facts) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(facts)
        }
    }

    /// Owned by the current user, or by what this user's new files belong to.
    pub(super) fn owned(file: &File) -> io::Result<bool> {
        // SAFETY: as in `owned_and_private`; the buffers are aligned and large enough.
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut user = [0u64; 32];
            let mut default = [0u64; 32];
            let size = std::mem::size_of_val(&user) as u32;
            let mut used = 0;
            let read =
                GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size, &mut used)
                    != 0
                    && GetTokenInformation(
                        token,
                        TokenOwner,
                        default.as_mut_ptr().cast(),
                        size,
                        &mut used,
                    ) != 0;
            let failed = (!read).then(io::Error::last_os_error);
            CloseHandle(token);
            if let Some(error) = failed {
                return Err(error);
            }
            let mut owner: PSID = ptr::null_mut();
            let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
            let status = GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut descriptor,
            );
            if status != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let own = !owner.is_null()
                && (EqualSid(owner, (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid) != 0
                    || EqualSid(owner, (*default.as_ptr().cast::<TOKEN_OWNER>()).Owner) != 0);
            LocalFree(descriptor);
            Ok(own)
        }
    }

    /// Owned by the current user, with an access list of exactly one entry: that user.
    pub(super) fn owned_and_private(file: &File) -> io::Result<bool> {
        // SAFETY: every pointer names a local or memory the system returned for this handle;
        // the token handle and the descriptor are released before returning.
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            // Eight-byte units keep TOKEN_USER aligned; a SID is at most 68 bytes.
            let mut buffer = [0u64; 32];
            let mut used = 0;
            let read = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&buffer) as u32,
                &mut used,
            );
            let failed = (read == 0).then(io::Error::last_os_error);
            CloseHandle(token);
            if let Some(error) = failed {
                return Err(error);
            }
            let user = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let mut owner: PSID = ptr::null_mut();
            let mut list: *mut ACL = ptr::null_mut();
            let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
            let status = GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                &mut list,
                ptr::null_mut(),
                &mut descriptor,
            );
            if status != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let mut private = !list.is_null()
                && !owner.is_null()
                && EqualSid(owner, user) != 0
                && (*list).AceCount == 1;
            if private {
                let mut entry = ptr::null_mut();
                private = GetAce(list, 0, &mut entry) != 0 && {
                    let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                    // Type 0 is "access allowed".
                    (*entry).Header.AceType == 0
                        && EqualSid(ptr::addr_of_mut!((*entry).SidStart).cast(), user) != 0
                };
            }
            LocalFree(descriptor);
            Ok(private)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn record(dir: &Path, body: &str, mode: u32) -> std::path::PathBuf {
        let path = dir.join("automation.json");
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn nothing_is_opened_or_overwritten_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        std::fs::write(&other, "keep").unwrap();
        let link = dir.path().join("link");
        symlink(&other, &link).unwrap();
        assert!(open_lock(&link).is_err());
        assert!(open_log(&link).is_err());
        assert!(read_record(&link).is_err());
        replace(&link, b"marker").unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "marker");
        std::fs::hard_link(&other, dir.path().join("second")).unwrap();
        assert!(!sole_name(&open_log(&other).unwrap()));
    }

    #[test]
    fn a_journal_counts_only_when_nobody_else_can_have_written_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_own(&dir.path().join("none"), 64).unwrap().is_none());
        let path = record(dir.path(), "{}", 0o644);
        assert_eq!(read_own(&path, 64).unwrap().unwrap(), b"{}");
        let refused = read_own(&record(dir.path(), "{}", 0o660), 64).unwrap_err();
        assert!(
            refused.to_string().contains("do not delete it"),
            "{refused}"
        );
        let path = record(dir.path(), "{}", 0o600);
        symlink(&path, dir.path().join("link")).unwrap();
        assert!(read_own(&dir.path().join("link"), 64).is_err());
        std::fs::hard_link(&path, dir.path().join("second")).unwrap();
        assert!(read_own(&path, 64).is_err());
    }

    #[test]
    fn a_credential_comes_from_a_current_private_record_only() {
        let dir = tempfile::tempdir().unwrap();
        let current = format!(
            r#"{{"url":"u","token":"{}","pid":1,"identity":"app"}}"#,
            "a".repeat(64)
        );
        assert!(read_record(&record(dir.path(), &current, 0o600)).is_ok());
        let shared = read_record(&record(dir.path(), &current, 0o640)).unwrap_err();
        assert!(shared.to_string().contains("other users"), "{shared}");
        let old = r#"{"url":"u","token":"0123456789012345678901234567890123456789"}"#;
        let outdated = read_record(&record(dir.path(), old, 0o600)).unwrap_err();
        assert_eq!(outdated.to_string(), OUTDATED);
    }
}
