//! The daemon's side of the window's local-file tools (`handlers/local_files`).
use burrata_service::handlers::LocalFilesHost;
use std::sync::Mutex;

#[derive(Default)]
pub struct DaemonLocalFiles {
    diagnostics: Mutex<Vec<String>>,
}

impl DaemonLocalFiles {
    /// Remember a problem of this start for the window to show.
    pub fn note(&self, issue: &str) {
        if let Ok(mut diagnostics) = self.diagnostics.lock() {
            diagnostics.push(issue.to_owned());
        }
    }
}

impl LocalFilesHost for DaemonLocalFiles {
    fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|diagnostics| diagnostics.clone())
            .unwrap_or_default()
    }
}
