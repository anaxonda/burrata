//! Start a program that outlives this one and keeps none of its pipes or terminal.
use std::ffi::OsStr;
use std::fs::File;
use std::path::Path;

#[cfg(unix)]
pub(super) struct Background(std::process::Child);

/// Its own group, so Ctrl-C or a closed terminal does not stop the music. Its errors go to
/// `log`; it gets no input or output.
#[cfg(unix)]
pub(super) fn spawn(executable: &Path, args: &[&OsStr], log: File) -> std::io::Result<Background> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    Command::new(executable)
        .args(args)
        .env_remove("BURRATA_DATA_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .process_group(0)
        .spawn()
        .map(Background)
}

#[cfg(unix)]
impl Background {
    pub(super) fn exited(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(Some(_)))
    }
}

/// Windows hands a child every inheritable handle this process has, its own pipes included,
/// unless the child is given a list. The standard library cannot pass one yet.
#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::c_void;
    use std::io::Error;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};

    type Handle = *mut c_void;

    #[repr(C)]
    struct StartupInfo {
        size: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        numbers: [u32; 8],
        show_window: u16,
        reserved_size: u16,
        reserved_data: *mut u8,
        stdin: Handle,
        stdout: Handle,
        stderr: Handle,
        attributes: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        process: Handle,
        thread: Handle,
        process_id: u32,
        thread_id: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn InitializeProcThreadAttributeList(
            list: *mut c_void,
            count: u32,
            flags: u32,
            size: *mut usize,
        ) -> i32;
        fn UpdateProcThreadAttribute(
            list: *mut c_void,
            flags: u32,
            attribute: usize,
            value: *const c_void,
            size: usize,
            previous: *mut c_void,
            returned: *mut usize,
        ) -> i32;
        fn DeleteProcThreadAttributeList(list: *mut c_void);
        fn CreateProcessW(
            application: *const u16,
            command_line: *mut u16,
            process_attributes: *const c_void,
            thread_attributes: *const c_void,
            inherit: i32,
            flags: u32,
            environment: *const c_void,
            directory: *const u16,
            startup: *const StartupInfo,
            information: *mut ProcessInformation,
        ) -> i32;
        fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STARTF_USESTDHANDLES: u32 = 0x100;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;

    pub(in super::super) struct Background(Handle);

    impl Background {
        pub(in super::super) fn exited(&mut self) -> bool {
            // SAFETY: the handle is ours until drop.
            unsafe { WaitForSingleObject(self.0, 0) == 0 }
        }
    }

    impl Drop for Background {
        fn drop(&mut self) {
            // SAFETY: closed once; the process goes on.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn checked(result: i32) -> std::io::Result<()> {
        if result == 0 {
            Err(Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(in super::super) fn spawn(
        executable: &Path,
        args: &[&OsStr],
        log: File,
    ) -> std::io::Result<Background> {
        let nothing = File::options().read(true).write(true).open("NUL")?;
        let handles: [Handle; 2] = [nothing.as_raw_handle(), log.as_raw_handle()];
        for handle in handles {
            // SAFETY: an open handle of this process.
            checked(unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
            })?;
        }
        let mut size = 0usize;
        // SAFETY: the documented first call, which only reports the size.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        // Words, for the alignment the list needs.
        let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let list = storage.as_mut_ptr().cast::<c_void>();
        // SAFETY: `list` has the size asked for.
        checked(unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) })?;
        let application: Vec<u16> = executable.as_os_str().encode_wide().chain([0]).collect();
        let mut line = command_line(executable.as_os_str(), args, |text| {
            text.encode_wide().collect()
        });
        let mut startup = StartupInfo {
            size: std::mem::size_of::<StartupInfo>() as u32,
            reserved: null_mut(),
            desktop: null_mut(),
            title: null_mut(),
            numbers: [0; 8],
            show_window: 0,
            reserved_size: 0,
            reserved_data: null_mut(),
            stdin: handles[0],
            stdout: handles[0],
            stderr: handles[1],
            attributes: list,
        };
        startup.numbers[7] = STARTF_USESTDHANDLES;
        let mut information = ProcessInformation {
            process: null_mut(),
            thread: null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        // SAFETY: `handles` and `list` live until the call has returned.
        let started = checked(unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                handles.as_ptr().cast(),
                std::mem::size_of_val(&handles),
                null_mut(),
                null_mut(),
            )
        })
        .and_then(|()| {
            // SAFETY: both strings end in NUL, and `startup` is the extended structure its
            // size and the flag say it is.
            checked(unsafe {
                CreateProcessW(
                    application.as_ptr(),
                    line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    null(),
                    null(),
                    &startup,
                    &mut information,
                )
            })
        });
        // SAFETY: initialised above.
        unsafe { DeleteProcThreadAttributeList(list) };
        started?;
        // SAFETY: a handle CreateProcessW gave us and nobody else holds.
        unsafe { CloseHandle(information.thread) };
        Ok(Background(information.process))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::windows::fs::OpenOptionsExt;

        #[test]
        fn a_handle_that_was_not_listed_stays_here() {
            // In a process of its own: a child that another test starts at the same time
            // takes every inheritable handle, this one included.
            if std::env::var_os("BURRATA_HANDLE_TEST").is_none() {
                let (_, module) = module_path!().split_once("::").unwrap();
                let test = format!("{module}::a_handle_that_was_not_listed_stays_here");
                let ran = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &test, "--nocapture"])
                    .env("BURRATA_HANDLE_TEST", "1")
                    .output()
                    .unwrap();
                let said = String::from_utf8_lossy(&ran.stdout);
                assert!(ran.status.success() && said.contains("1 passed"), "{said}");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let exclusive = || {
                let mut options = File::options();
                options.read(true).write(true).create(true).share_mode(0);
                options.open(dir.path().join("other"))
            };
            let other = exclusive().unwrap();
            // SAFETY: an open handle of this process.
            unsafe { SetHandleInformation(other.as_raw_handle(), 1, 1) };
            let log = File::create(dir.path().join("log")).unwrap();
            let system = std::env::var_os("SystemRoot").unwrap();
            let ping = Path::new(&system).join("System32\\ping.exe");
            let args = ["-n", "5", "127.0.0.1"].map(OsStr::new);
            let mut child = spawn(&ping, &args, log).unwrap();
            drop(other);
            assert!(!child.exited());
            exclusive().expect("the child has no copy of the handle");
        }
    }
}

#[cfg(windows)]
pub(super) use windows::{spawn, Background};

/// One string that the C runtime splits back into exactly these arguments.
#[cfg(any(windows, test))]
fn command_line(program: &OsStr, args: &[&OsStr], wide: impl Fn(&OsStr) -> Vec<u16>) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut line = Vec::new();
    for (index, argument) in std::iter::once(&program).chain(args).enumerate() {
        if index > 0 {
            line.push(b' ' as u16);
        }
        line.push(QUOTE);
        let mut slashes = 0;
        for unit in wide(argument) {
            if unit == QUOTE {
                // Backslashes before a quote count double, and the quote is escaped.
                line.extend(std::iter::repeat_n(SLASH, slashes + 1));
            }
            slashes = if unit == SLASH { slashes + 1 } else { 0 };
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(SLASH, slashes));
        line.push(QUOTE);
    }
    line.push(0);
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_spaces_quotes_and_trailing_backslashes() {
        let args = [r"C:\My Music\", r#"a "b""#, r#"c\"d"#, ""].map(OsStr::new);
        let line = command_line(OsStr::new("p.exe"), &args, |text| {
            text.to_string_lossy().encode_utf16().collect()
        });
        assert_eq!(
            String::from_utf16(&line).unwrap(),
            "\"p.exe\" \"C:\\My Music\\\\\" \"a \\\"b\\\"\" \"c\\\\\\\"d\" \"\"\0"
        );
    }
}
