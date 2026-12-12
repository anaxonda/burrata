//! Version negotiation between Burrata clients (CLI, desktop remote mode, web
//! UI) and the headless daemon.
//!
//! Std only, so the thin CLI can include this file directly (`#[path]`) and
//! every side judges compatibility with the same rules.
//!
//! * The daemon reports [`ServerInfo`]: app version, build id (git sha),
//!   `contractVersion` and `minClientContract`. It sends it on every response
//!   in the `X-Burrata-Server` header and in `get_capabilities`.
//! * Clients send [`ClientInfo`] in `X-Burrata-Client`. A daemon refuses
//!   (HTTP 426, code `UPDATE_NEEDED`) a client whose contract is below its
//!   `minClientContract`.
//! * Clients call [`check`]: a contract mismatch is an error ("update needed
//!   (server X, client Y)"), a different app version or build with the same
//!   contract is only a warning.

/// Bumped when the tool/envelope contract changes incompatibly.
pub const CONTRACT_VERSION: u32 = 1;
/// The oldest client contract this server still serves.
pub const MIN_CLIENT_CONTRACT: u32 = 1;
pub const SERVER_HEADER: &str = "X-Burrata-Server";
pub const CLIENT_HEADER: &str = "X-Burrata-Client";
pub const UPDATE_NEEDED_CODE: &str = "UPDATE_NEEDED";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub app_version: String,
    pub build_id: String,
    pub contract_version: u32,
    pub min_client_contract: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub app_version: String,
    pub build_id: String,
    pub contract_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compatibility {
    Compatible,
    /// Works, but the two sides are different builds.
    Warning(String),
    /// Must not talk to each other until one side is updated.
    UpdateNeeded(String),
}

impl Compatibility {
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Compatible => None,
            Self::Warning(message) | Self::UpdateNeeded(message) => Some(message),
        }
    }
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
        .take(64)
        .collect()
}

fn fields(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.split(';')
        .filter_map(|part| part.trim().split_once('='))
}

impl ServerInfo {
    pub fn header_value(&self) -> String {
        format!(
            "app={}; build={}; contract={}; min-client={}",
            clean(&self.app_version),
            clean(&self.build_id),
            self.contract_version,
            self.min_client_contract
        )
    }

    /// What an unauthenticated caller may learn: the contract range needed to
    /// decide compatibility, not the exact app version or build.
    pub fn public_header_value(&self) -> String {
        format!(
            "app=unknown; contract={}; min-client={}",
            self.contract_version, self.min_client_contract
        )
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (mut app, mut build, mut contract, mut min) = (None, None, None, None);
        for (key, value) in fields(text) {
            match key.trim() {
                "app" => app = Some(clean(value)),
                "build" => build = Some(clean(value)),
                "contract" => contract = value.trim().parse().ok(),
                "min-client" => min = value.trim().parse().ok(),
                _ => {}
            }
        }
        Some(Self {
            app_version: app?,
            build_id: build.unwrap_or_default(),
            contract_version: contract?,
            min_client_contract: min.unwrap_or(1),
        })
    }

    /// `0.1.67 (abc123def456)`, for messages.
    pub fn describe(&self) -> String {
        describe(&self.app_version, &self.build_id)
    }
}

impl ClientInfo {
    pub fn header_value(&self) -> String {
        format!(
            "app={}; build={}; contract={}",
            clean(&self.app_version),
            clean(&self.build_id),
            self.contract_version
        )
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (mut app, mut build, mut contract) = (None, None, None);
        for (key, value) in fields(text) {
            match key.trim() {
                "app" => app = Some(clean(value)),
                "build" => build = Some(clean(value)),
                "contract" => contract = value.trim().parse().ok(),
                _ => {}
            }
        }
        Some(Self {
            app_version: app?,
            build_id: build.unwrap_or_default(),
            contract_version: contract?,
        })
    }

    pub fn describe(&self) -> String {
        describe(&self.app_version, &self.build_id)
    }
}

fn describe(app: &str, build: &str) -> String {
    if build.is_empty() || build == "unknown" {
        app.to_owned()
    } else {
        format!("{app} ({build})")
    }
}

/// Judge a client against a server (the check both sides run).
pub fn check(client: &ClientInfo, server: &ServerInfo) -> Compatibility {
    if client.contract_version < server.min_client_contract {
        return Compatibility::UpdateNeeded(format!(
            "Update needed: the server ({}) no longer supports this client ({}). Update the client.",
            server.describe(),
            client.describe()
        ));
    }
    if client.contract_version > server.contract_version {
        return Compatibility::UpdateNeeded(format!(
            "Update needed: the server ({}) is older than this client ({}). Update the server.",
            server.describe(),
            client.describe()
        ));
    }
    let build_differs = !client.build_id.is_empty()
        && client.build_id != "unknown"
        && !server.build_id.is_empty()
        && server.build_id != "unknown"
        && client.build_id != server.build_id;
    if client.app_version != server.app_version || build_differs {
        return Compatibility::Warning(format!(
            "Server {} and client {} are different versions; some features may not work until both are updated.",
            server.describe(),
            client.describe()
        ));
    }
    Compatibility::Compatible
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(contract: u32, min: u32, app: &str, build: &str) -> ServerInfo {
        ServerInfo {
            app_version: app.into(),
            build_id: build.into(),
            contract_version: contract,
            min_client_contract: min,
        }
    }

    fn client(contract: u32, app: &str, build: &str) -> ClientInfo {
        ClientInfo {
            app_version: app.into(),
            build_id: build.into(),
            contract_version: contract,
        }
    }

    #[test]
    fn headers_round_trip() {
        let s = server(3, 2, "0.1.67", "abc123");
        assert_eq!(ServerInfo::parse(&s.header_value()), Some(s));
        let c = client(3, "0.1.67", "abc123");
        assert_eq!(ClientInfo::parse(&c.header_value()), Some(c));
        assert_eq!(ServerInfo::parse("garbage"), None);
        assert_eq!(ClientInfo::parse("app=1"), None);
    }

    #[test]
    fn contract_mismatch_needs_an_update_and_build_difference_only_warns() {
        let s = server(3, 2, "0.1.67", "aaaa");
        assert_eq!(
            check(&client(3, "0.1.67", "aaaa"), &s),
            Compatibility::Compatible
        );
        let old_client = check(&client(1, "0.1.60", "bbbb"), &s);
        let Compatibility::UpdateNeeded(message) = old_client else {
            panic!("an old client must need an update")
        };
        assert!(
            message.contains("server (0.1.67 (aaaa))")
                && message.contains("client (0.1.60 (bbbb))")
        );
        assert!(matches!(
            check(&client(4, "0.2.0", "cccc"), &s),
            Compatibility::UpdateNeeded(m) if m.contains("Update the server")
        ));
        assert!(matches!(
            check(&client(3, "0.1.68", "aaaa"), &s),
            Compatibility::Warning(_)
        ));
        assert!(matches!(
            check(&client(2, "0.1.67", "bbbb"), &s),
            Compatibility::Warning(_)
        ));
        // An unknown build id never warns by itself.
        assert_eq!(
            check(&client(3, "0.1.67", "unknown"), &s),
            Compatibility::Compatible
        );
    }
}
