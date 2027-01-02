//! Credentials of programs on this computer, new at every start of the player and valid for that
//! process alone. There are two, in the one discovery file ([`crate::discovery`]): tools (CLI,
//! MCP, daemon admin) read `token`, the owner's window reads `windowToken`. Neither is accepted on
//! the other's routes. Threat model: `docs/specs/player-split-functions.md`.
use axum::http::{header, HeaderMap};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{fs::File, io, path::Path};

/// 256 bits, written as hex.
const VALUE_LENGTH: usize = 64;

// A discovery file outlives a player that crashed, and another program may then listen on its
// port. So before a value is sent, the listener proves that it holds it: a program asks
// `/v1/window/hello` with a fresh nonce and no value, and checks the answer. The port is part of
// what is signed, so the proof of the real player cannot be handed on from another port.
/// The label of the proof for the owner's window.
pub const WINDOW_HELLO: &str = "burrata-window-hello";
/// The label of the proof for a local tool, with the value of its own file.
pub const TOOL_HELLO: &str = "burrata-tool-hello";

/// A fresh value to be proven against.
pub fn nonce() -> Result<[u8; 32], String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "the system gave no random numbers".to_owned())?;
    Ok(bytes)
}

/// The build a player names in its answer, as it is signed.
pub fn hello_build(server: &serde_json::Value) -> String {
    format!(
        "{}/{}",
        server["appVersion"].as_str().unwrap_or_default(),
        server["buildId"].as_str().unwrap_or_default()
    )
}

/// No `Debug`: the value must not reach a log.
#[derive(Clone)]
pub struct LocalCredential(String);

impl LocalCredential {
    pub fn generate() -> Result<Self, String> {
        let mut bytes = [0u8; VALUE_LENGTH / 2];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "the system gave no random numbers".to_owned())?;
        Ok(Self(hex(&bytes)))
    }

    /// For a program that read the value from the player's file.
    pub fn from_value(value: String) -> Option<Self> {
        (value.len() == VALUE_LENGTH && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then_some(Self(value))
    }

    fn signed(label: &str, nonce: &[u8], port: u16, build: &str) -> Vec<u8> {
        [
            label.as_bytes(),
            nonce,
            &port.to_be_bytes(),
            build.as_bytes(),
        ]
        .concat()
    }

    /// HMAC-SHA256 with this value, as hex: that the listener on `port` holds it.
    pub fn prove(&self, label: &str, nonce: &[u8], port: u16, build: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.0.as_bytes());
        hex(hmac::sign(&key, &Self::signed(label, nonce, port, build)).as_ref())
    }

    /// Whether `proof` is that, compared in constant time.
    pub fn verifies(&self, label: &str, nonce: &[u8], port: u16, build: &str, proof: &str) -> bool {
        let Some(proof) = unhex(proof) else {
            return false;
        };
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.0.as_bytes());
        hmac::verify(&key, &Self::signed(label, nonce, port, build), &proof).is_ok()
    }

    /// The value itself, for the player's file and the `Authorization` header only.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Exactly one `Authorization: Bearer` with this value, compared in constant time.
    pub fn accepts(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let presented = values
            .next()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        values.next().is_none()
            && presented.is_some_and(|presented| {
                crate::auth::constant_time_eq(presented.as_bytes(), self.0.as_bytes())
            })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 32 bytes written as 64 hex digits, or nothing.
pub fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}

/// Lowercase hex, for a nonce in an address.
pub fn nonce_text(nonce: &[u8]) -> String {
    hex(nonce)
}

/// A request made by a program and addressed to this loopback listener: no web page (`Origin`, a
/// foreign `Host`) and nothing passed on by a proxy. The listener itself must be a loopback one.
pub fn direct_local_request(headers: &HeaderMap, expected_host: &str) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let named = hosts.next().and_then(|value| value.to_str().ok()) == Some(expected_host);
    named
        && hosts.next().is_none()
        && !headers.contains_key(header::ORIGIN)
        && !headers.keys().any(|name| {
            let name = name.as_str();
            matches!(name, "forwarded" | "via" | "x-real-ip") || name.starts_with("x-forwarded-")
        })
}

/// A new file only this user can read, from the moment it exists. Fails when it exists.
#[cfg(unix)]
pub fn create_private_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    // A restrictive umask may have taken the owner's own bits.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

/// A new file only this user can read, from the moment it exists: a protected access list that
/// names the current user and inherits nothing from the folder. Fails when it exists.
#[cfg(windows)]
pub fn create_private_file(path: &Path) -> io::Result<File> {
    windows::create(path)
}

#[cfg(not(any(unix, windows)))]
pub fn create_private_file(_: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
mod windows {
    use std::{
        fs::File,
        io::{Error, Result},
        os::windows::{ffi::OsStrExt, io::FromRawHandle},
        path::Path,
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER,
        },
        Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    pub(super) fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn checked(ok: i32) -> Result<()> {
        if ok == 0 {
            Err(Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// The current user's SID in text form.
    pub(super) fn user_sid() -> Result<String> {
        // SAFETY: every pointer names a local of the size the call is told; the token handle and
        // the string the system allocates are released before returning.
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            checked(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            // Eight-byte units keep TOKEN_USER aligned; a SID is at most 68 bytes.
            let mut buffer = [0u64; 32];
            let mut used = 0;
            let read = checked(GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&buffer) as u32,
                &mut used,
            ));
            CloseHandle(token);
            read?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text: *mut u16 = ptr::null_mut();
            checked(ConvertSidToStringSidW(user.User.Sid, &mut text))?;
            let length = (0..).take_while(|&at| *text.add(at) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    pub(super) fn create(path: &Path) -> Result<File> {
        let sid = user_sid()?;
        let sddl = format!("O:{sid}D:P(A;;FA;;;{sid})");
        let sddl = wide(std::ffi::OsStr::new(&sddl));
        let path = wide(path.as_os_str());
        // SAFETY: both strings end in NUL and outlive the calls; the descriptor is freed once and
        // the new handle is owned by the returned `File` alone.
        unsafe {
            let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
            checked(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            ))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                0,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            );
            let failed = (handle == INVALID_HANDLE_VALUE).then(Error::last_os_error);
            LocalFree(descriptor);
            match failed {
                Some(error) => Err(error),
                None => Ok(File::from_raw_handle(handle)),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::Security::{
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
                SE_FILE_OBJECT,
            },
            DACL_SECURITY_INFORMATION,
        };

        /// The access list in text form; releases the descriptor.
        fn describe(descriptor: PSECURITY_DESCRIPTOR) -> String {
            // SAFETY: `descriptor` is valid and is released here, with the string.
            unsafe {
                let mut text: *mut u16 = ptr::null_mut();
                assert_ne!(
                    ConvertSecurityDescriptorToStringSecurityDescriptorW(
                        descriptor,
                        SDDL_REVISION_1,
                        DACL_SECURITY_INFORMATION,
                        &mut text,
                        ptr::null_mut(),
                    ),
                    0
                );
                let length = (0..).take_while(|&at| *text.add(at) != 0).count();
                let list = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
                LocalFree(text.cast());
                LocalFree(descriptor);
                list
            }
        }

        #[test]
        fn the_file_names_the_current_user_alone() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("secret");
            drop(create(&path).unwrap());
            assert!(create(&path).is_err(), "an existing file is never reused");
            // The system may write a well-known user as two letters, so compare its own
            // spelling of the list it was given.
            let given = wide(std::ffi::OsStr::new(&format!(
                "D:P(A;;FA;;;{})",
                user_sid().unwrap()
            )));
            let name = wide(path.as_os_str());
            let (mut expected, mut found) = (ptr::null_mut(), ptr::null_mut());
            // SAFETY: both strings end in NUL; `describe` releases each descriptor.
            unsafe {
                assert_ne!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        given.as_ptr(),
                        SDDL_REVISION_1,
                        &mut expected,
                        ptr::null_mut(),
                    ),
                    0
                );
                assert_eq!(
                    GetNamedSecurityInfoW(
                        name.as_ptr(),
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        &mut found,
                    ),
                    0
                );
            }
            assert_eq!(describe(found), describe(expected));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        map
    }

    #[test]
    fn only_a_direct_request_to_this_listener_counts() {
        let host = "127.0.0.1:4000";
        assert!(direct_local_request(&headers(&[("host", host)]), host));
        assert!(!direct_local_request(&headers(&[]), host));
        for refused in [
            [("host", "localhost:4000"), ("accept", "*/*")],
            [("host", "rebound.example:4000"), ("accept", "*/*")],
            [("host", host), ("host", host)],
            [("host", host), ("origin", "http://127.0.0.1:4000")],
            [("host", host), ("origin", "null")],
            [("host", host), ("forwarded", "for=1.2.3.4")],
            [("host", host), ("x-forwarded-for", "1.2.3.4")],
            [("host", host), ("x-forwarded-host", host)],
            [("host", host), ("x-real-ip", "1.2.3.4")],
            [("host", host), ("via", "1.1 proxy")],
        ] {
            assert!(
                !direct_local_request(&headers(&refused), host),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_new_value_each_time_and_only_that_one_is_accepted() {
        let one = LocalCredential::generate().unwrap();
        let two = LocalCredential::generate().unwrap();
        assert_eq!(one.expose().len(), 64);
        assert_ne!(one.expose(), two.expose());
        let bearer = format!("Bearer {}", one.expose());
        assert!(one.accepts(&headers(&[("authorization", &bearer)])));
        assert!(!two.accepts(&headers(&[("authorization", &bearer)])));
        assert!(!one.accepts(&headers(&[("authorization", one.expose())])));
        assert!(!one.accepts(&headers(&[("authorization", "Bearer ")])));
        assert!(!one.accepts(&headers(&[
            ("authorization", &bearer),
            ("authorization", "Bearer x")
        ])));
        assert!(LocalCredential::from_value(one.expose().to_owned()).is_some());
        assert!(LocalCredential::from_value("short".into()).is_none());
        assert!(LocalCredential::from_value("g".repeat(64)).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_new_and_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        drop(create_private_file(&path).unwrap());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(create_private_file(&path).is_err());
    }
}

#[cfg(test)]
mod hello_tests {
    use super::*;

    #[test]
    fn a_proof_holds_for_its_value_label_nonce_port_and_build_only() {
        let value = LocalCredential::generate().unwrap();
        let other = LocalCredential::generate().unwrap();
        let nonce = [7u8; 32];
        let proof = value.prove(WINDOW_HELLO, &nonce, 4000, "0.1.69/a");
        let holds = |who: &LocalCredential, label, nonce: &[u8; 32], port, build| {
            who.verifies(label, nonce, port, build, &proof)
        };
        assert!(holds(&value, WINDOW_HELLO, &nonce, 4000, "0.1.69/a"));
        assert!(!holds(&other, WINDOW_HELLO, &nonce, 4000, "0.1.69/a"));
        assert!(!holds(&value, TOOL_HELLO, &nonce, 4000, "0.1.69/a"));
        assert!(!holds(&value, WINDOW_HELLO, &[8; 32], 4000, "0.1.69/a"));
        assert!(!holds(&value, WINDOW_HELLO, &nonce, 4001, "0.1.69/a"));
        assert!(!holds(&value, WINDOW_HELLO, &nonce, 4000, "0.1.69/b"));
        assert!(!value.verifies(WINDOW_HELLO, &nonce, 4000, "0.1.69/a", "00"));
    }
}
