//! Unix executable fixtures shared by unit and integration tests.

use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Only the child opens the script for writing. A concurrent fork in the test
/// runner could otherwise inherit the descriptor and cause ETXTBSY at exec,
/// even after the writer closes or renames the script.
pub(crate) fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let mut writer = Command::new("tee")
        .arg(path.as_ref())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let result = writer.stdin.take().unwrap().write_all(contents.as_ref());
    let status = writer.wait()?;
    result?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "writing test script failed: {status}"
        )));
    }
    Ok(())
}
