//! Explicit process environment for provider code: bundled-tool root, the
//! application version shown in user agents, and the target triple.
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderEnv {
    pub resource_dir: PathBuf,
    /// The application's version (not this crate's), e.g. `0.1.67`.
    pub app_version: &'static str,
    pub target_triple: &'static str,
    /// The AcoustID application key embedded by the app's build, if any.
    pub builtin_acoustid_key: Option<&'static str>,
}

impl ProviderEnv {
    pub fn new(
        resource_dir: PathBuf,
        app_version: &'static str,
        target_triple: &'static str,
    ) -> Self {
        Self {
            resource_dir,
            app_version,
            target_triple,
            builtin_acoustid_key: None,
        }
    }

    pub fn with_builtin_acoustid_key(mut self, key: Option<&'static str>) -> Self {
        self.builtin_acoustid_key = key;
        self
    }

    pub fn user_agent(&self) -> String {
        user_agent(self.app_version)
    }
}

/// The `Burrata/<version>` user agent used by provider HTTP clients.
pub fn user_agent(app_version: &str) -> String {
    format!("Burrata/{app_version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_uses_the_injected_app_version_not_the_crate_version() {
        let env = ProviderEnv::new(
            PathBuf::from("/resources"),
            "0.1.67",
            "x86_64-unknown-linux-gnu",
        );
        assert_eq!(env.user_agent(), "Burrata/0.1.67");
        assert_eq!(user_agent("9.9.9"), "Burrata/9.9.9");
        assert_ne!(
            env.user_agent(),
            format!("Burrata/{}", env!("CARGO_PKG_VERSION"))
        );
    }
}
