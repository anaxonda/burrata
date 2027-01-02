//! Who may call what, for every registry tool and every kind of caller, pinned in
//! `fixtures/window_rights.txt`. Any change to another caller's column is a change of
//! rights and needs a review of its own. Renew after adding a command with
//! `UPDATE_WINDOW_RIGHTS=1`.
// The listing also depends on what the host can do, so one system pins it.
#![cfg(target_os = "linux")]
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, EmbeddedHost, InviteRequest},
    start,
    tokens::Tier,
    web::Role,
    DaemonConfig, RunningDaemon,
};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fmt::Write as _, path::Path, time::Duration};

/// Refused by name to remote clients; asked as a preview, which changes nothing.
const CATASTROPHIC: [&str; 4] = [
    "restore_backup",
    "factory_reset",
    "reset_application_settings",
    "clear_playback_history",
];

enum Auth {
    Bearer(String),
    Cookie(String),
}

struct Caller {
    name: &'static str,
    base: String,
    http: Client,
    auth: Auth,
}

impl Caller {
    fn send(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.auth {
            Auth::Bearer(token) => request.bearer_auth(token),
            Auth::Cookie(cookie) => request
                .header("x-burrata-request", "1")
                .header("origin", &self.base)
                .header("cookie", cookie),
        }
    }

    async fn listed(&self) -> BTreeSet<String> {
        let reply = self
            .send(self.http.get(format!("{}/v1/tools", self.base)))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{}", self.name);
        let body: Value = reply.json().await.unwrap();
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The error code of a preview call, or `OK`.
    async fn preview(&self, name: &str) -> String {
        let reply = self
            .send(self.http.post(format!("{}/v1/call", self.base)))
            .json(&json!({"name": name, "arguments": {}, "dryRun": true}))
            .send()
            .await
            .unwrap();
        let body: Value = reply.json().await.unwrap_or(Value::Null);
        body["structuredContent"]["error"]["code"]
            .as_str()
            .or_else(|| body["error"]["code"].as_str())
            .unwrap_or("OK")
            .to_owned()
    }
}

async fn daemon(dir: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    burrata_engine::native_output::use_null_output_for_tests();
    config.start_playback = true;
    config.remote_manage = true;
    start(config).await.unwrap()
}

async fn share(source: &RunningDaemon, dir: &Path) -> EmbeddedHost {
    let mut config = EmbeddedConfig::new(dir.to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    config.remote_manage = true;
    start_embedded(source.service.ctx.clone(), source.bus.clone(), config)
        .await
        .unwrap()
}

async fn join(http: &Client, base: &str, code: &str) -> String {
    let response = http
        .post(format!("{base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base)
        .json(&json!({"code": code, "name": "Tester", "client": "client-window-0001"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

/// Every caller that exists besides the window.
async fn other_callers(
    daemon: &RunningDaemon,
    host: &EmbeddedHost,
    share_dir: &Path,
) -> Vec<Caller> {
    let local = format!("http://{}", daemon.addr);
    let network = format!("https://127.0.0.1:{}", host.addr().port());
    let plain = Client::new();
    let pem = std::fs::read(share_dir.join("tls/cert.pem")).unwrap();
    let tls = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let mut callers = Vec::new();
    let mut add = |name, base: &str, http: &Client, auth| {
        callers.push(Caller {
            name,
            base: base.to_owned(),
            http: http.clone(),
            auth,
        })
    };
    let bearer = |token: &str| Auth::Bearer(token.to_owned());
    add("automation", &local, &plain, bearer(&daemon.tokens.full));
    add(
        "automation-read",
        &local,
        &plain,
        bearer(&daemon.tokens.read_only),
    );
    for (here, there, tier) in [
        ("local-read", "net-read", Tier::Read),
        ("local-control", "net-control", Tier::Control),
        ("local-manage", "net-manage", Tier::Manage),
        ("local-admin", "net-admin", Tier::Admin),
    ] {
        let (_, token) = daemon.devices.create(here, tier).unwrap();
        add(here, &local, &plain, Auth::Bearer(token));
        let (_, token) = host.devices().create(there, tier).unwrap();
        add(there, &network, &tls, Auth::Bearer(token));
    }
    let (_, token) = daemon
        .devices
        .create_embedded("test", Tier::Manage, None)
        .unwrap();
    add("embedded", &local, &plain, Auth::Bearer(token));
    let invite = |role| {
        host.invite(InviteRequest {
            role,
            ttl: None,
            network_wide: None,
        })
        .unwrap()["code"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let guest = join(&tls, &network, &invite(Role::Guest)).await;
    add("guest", &network, &tls, Auth::Cookie(guest));
    let (_, owner) = host.devices().create("party-host", Tier::Admin).unwrap();
    let started: Value = tls
        .post(format!("{network}/v1/call"))
        .bearer_auth(&owner)
        .json(&json!({"name": "party_start", "arguments": {"autoStart": false, "shareLibrary": false}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = started["structuredContent"]["result"]["link"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_owned();
    let party = join(&tls, &network, &code).await;
    add("party-guest", &network, &tls, Auth::Cookie(party));
    callers
}

fn registry() -> Vec<String> {
    let text = include_str!("../../burrata-service/data/commands.json");
    let list: Vec<Value> = serde_json::from_str(text).unwrap();
    let mut names: Vec<String> = list
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_and_caller_keeps_its_rights() {
    let dir = tempfile::tempdir().unwrap();
    let source = daemon(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let host = share(&source, &share_dir).await;
    let callers = other_callers(&source, &host, &share_dir).await;

    let mut listed = Vec::new();
    for caller in &callers {
        listed.push(caller.listed().await);
    }
    let names = registry();
    let mut table = String::from("# listed per caller: x yes, . no. Columns:\n");
    for caller in &callers {
        writeln!(table, "#   {}", caller.name).unwrap();
    }
    for name in &names {
        let row: String = listed
            .iter()
            .map(|set| if set.contains(name) { 'x' } else { '.' })
            .collect();
        writeln!(table, "{row} {name}").unwrap();
    }
    table.push_str("# preview of the tools no remote client may run: caller tool answer\n");
    for name in CATASTROPHIC {
        for caller in &callers {
            let answer = caller.preview(name).await;
            writeln!(table, "{} {name} {answer}", caller.name).unwrap();
        }
    }

    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/window_rights.txt");
    if std::env::var_os("UPDATE_WINDOW_RIGHTS").is_some() {
        std::fs::write(&golden, &table).unwrap();
    }
    let expected = std::fs::read_to_string(&golden).unwrap_or_default();
    let changed: Vec<String> = table
        .lines()
        .filter(|line| !expected.lines().any(|old| old == *line))
        .take(20)
        .map(str::to_owned)
        .collect();
    assert!(
        table == expected,
        "rights differ from {}:\n{}",
        golden.display(),
        changed.join("\n")
    );
    source.shutdown().await;
}
