//! Agents driving the window (group D) over the real wire: who may, what the window answers, and
//! every way a request ends.
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_service::discovery::read_window;
use reqwest::{Client, Response};
use serde_json::{json, Value};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const PAGE_TOOLS: &[&str] = burrata_service::handlers::PAGE_TOOLS;

async fn daemon(data: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(data.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = true;
    start(config).await.unwrap()
}

struct Caller {
    http: Client,
    url: String,
    window: String,
    tool: String,
}

impl Caller {
    fn open(daemon: &RunningDaemon, data: &Path) -> Self {
        let (url, value) = read_window(data).expect("the window's value");
        Self {
            http: Client::new(),
            url,
            window: value.expose().to_owned(),
            tool: daemon.tokens.full.clone(),
        }
    }

    async fn post(&self, path: &str, token: &str, body: Value) -> Value {
        self.http
            .post(format!("{}{path}", self.url))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    /// A call by the window.
    async fn window(&self, name: &str, arguments: Value) -> Value {
        let body = json!({"name":name,"arguments":arguments});
        let reply = self.post("/v1/window/call", &self.window, body).await;
        assert_eq!(reply["isError"], false, "{name}: {reply}");
        reply["structuredContent"]["result"].clone()
    }

    /// A call by an assistant of this computer.
    async fn assistant(&self, name: &str, arguments: Value) -> Value {
        let body = json!({"name":name,"arguments":arguments});
        self.post("/v1/call", &self.tool, body).await
    }

    async fn allow_ui(&self, allowed: bool) {
        self.window(
            "set_automation_permissions",
            json!({"control":true,"manage":true,"uiControl":allowed}),
        )
        .await;
    }

    async fn listen(&self) -> Events {
        let response = self
            .http
            .get(format!("{}/v1/window/events", self.url))
            .bearer_auth(&self.window)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        Events {
            response,
            buffer: String::new(),
        }
    }
}

struct Events {
    response: Response,
    buffer: String,
}

impl Events {
    /// The payload of the next event of this name.
    async fn next(&mut self, name: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                while let Some(end) = self.buffer.find("\n\n") {
                    let frame: String = self.buffer.drain(..end + 2).collect();
                    for line in frame.lines() {
                        let Some(data) = line.strip_prefix("data:") else {
                            continue;
                        };
                        let event: Value = serde_json::from_str(data.trim()).unwrap();
                        if event["name"] == name {
                            return event["payload"].clone();
                        }
                    }
                }
                let chunk = self.response.chunk().await.unwrap().expect("stream ended");
                self.buffer.push_str(std::str::from_utf8(&chunk).unwrap());
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {name} event"))
    }
}

fn code(reply: &Value) -> &str {
    assert_eq!(reply["isError"], true, "{reply}");
    reply["structuredContent"]["error"]["code"]
        .as_str()
        .unwrap_or_default()
}

fn drives_ui() -> Vec<&'static str> {
    burrata_service::catalog::registry()
        .list()
        .iter()
        .filter(|spec| spec.drives_ui())
        .map(|spec| spec.name.as_str())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_switch_off_no_assistant_reaches_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data).await;
    let caller = Caller::open(&daemon, &data);
    let _window = caller.listen().await;
    caller
        .window("set_automation_frontend_ready", json!({"ready":true}))
        .await;

    // Off is the default.
    let status = caller.window("get_automation_status", json!({})).await;
    assert_eq!(status["permissions"]["uiControl"], false, "{status}");
    caller.allow_ui(false).await;
    for name in drives_ui() {
        let reply = caller.assistant(name, json!({})).await;
        let refused = code(&reply);
        if PAGE_TOOLS.contains(&name) {
            assert_eq!(refused, "UI_CONTROL_DISABLED", "{name}: {reply}");
        } else {
            assert_eq!(refused, "UNSUPPORTED", "{name}: {reply}");
        }
    }

    // The assistant cannot turn it on, and does not see that it could.
    let reply = caller
        .assistant(
            "set_automation_permissions",
            json!({"control":true,"manage":true,"uiControl":true}),
        )
        .await;
    assert_eq!(code(&reply), "UNKNOWN_TOOL", "{reply}");
    let status = caller.window("get_automation_status", json!({})).await;
    assert_eq!(status["permissions"]["uiControl"], false, "{status}");

    // A paired device stays out with the switch on.
    caller.allow_ui(true).await;
    let paired = caller
        .post(
            "/v1/tokens",
            &caller.tool,
            json!({"name":"made-up phone","tier":"manage"}),
        )
        .await;
    let paired = paired["token"].as_str().unwrap().to_owned();
    for name in PAGE_TOOLS {
        let reply = caller
            .post("/v1/call", &paired, json!({"name":name,"arguments":{}}))
            .await;
        assert_eq!(reply["isError"], true, "{name}: {reply}");
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_answered_by_the_window_or_ends_plainly() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data).await;
    let caller = Caller::open(&daemon, &data);
    caller.allow_ui(true).await;
    let panel = json!({"panel":"queue"});

    // No window: at once.
    let asked = Instant::now();
    let reply = caller.assistant("set_player_panel", panel.clone()).await;
    assert!(reply.to_string().contains("No Burrata window"), "{reply}");
    assert!(asked.elapsed() < Duration::from_secs(2));

    let mut window = caller.listen().await;
    let reply = caller.assistant("set_player_panel", panel.clone()).await;
    assert_eq!(code(&reply), "FRONTEND_NOT_READY", "{reply}");
    caller
        .window("set_automation_frontend_ready", json!({"ready":true}))
        .await;

    // A reply for an id nobody asked about is ignored.
    caller
        .window(
            "automation_player_panel_complete",
            json!({"requestId":"nobody","panel":"queue","status":"complete"}),
        )
        .await;

    // Answered.
    let (reply, ()) = tokio::join!(caller.assistant("set_player_panel", panel.clone()), async {
        let request = window.next("automation-player-panel").await;
        assert_eq!(request["panel"], "queue");
        let answer = json!({"requestId":request["requestId"],"panel":"queue","status":"complete"});
        caller
            .window("automation_player_panel_complete", answer.clone())
            .await;
        // A second answer is ignored.
        caller
            .window("automation_player_panel_complete", answer)
            .await;
    });
    assert_eq!(reply["isError"], false, "{reply}");
    assert_eq!(
        reply["structuredContent"]["result"],
        json!({"panel":"queue","status":"complete"})
    );

    // Not answered: the app's time limit of five seconds.
    let reply = caller.assistant("set_player_panel", panel.clone()).await;
    assert_eq!(code(&reply), "TIMEOUT", "{reply}");

    // A second window: at once.
    let second = caller.listen().await;
    let reply = caller.assistant("set_player_panel", panel.clone()).await;
    assert!(reply.to_string().contains("More than one"), "{reply}");
    drop(second);
    // Its stream is noticed to be gone at the next keep-alive.
    tokio::time::sleep(Duration::from_secs(5)).await;

    // The window closes while it is asked: the request ends with it. First the unanswered one
    // of before is read off the stream.
    window.next("automation-player-panel").await;
    let asked = Instant::now();
    let (reply, ()) = tokio::join!(caller.assistant("set_player_panel", panel.clone()), async {
        window.next("automation-player-panel").await;
        drop(window);
    });
    assert_eq!(reply["isError"], true, "{reply}");
    assert!(asked.elapsed() < Duration::from_secs(5), "{reply}");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_process_is_asked_and_answers_once() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data).await;
    let caller = Caller::open(&daemon, &data);
    let host = daemon.service.ctx.window_bridge.clone().unwrap();
    let limit = Duration::from_secs(5);

    let refused = host.ask_app("made.up", json!({}), limit).await;
    assert!(refused.unwrap_err().message.contains("No Burrata window"));

    let mut window = caller.listen().await;
    let (answer, ()) = tokio::join!(host.ask_app("made.up", json!({"n":1}), limit), async {
        let request = window.next("window-app-request").await;
        assert_eq!(request["kind"], "made.up");
        assert_eq!(request["payload"], json!({"n":1}));
        caller
            .window(
                "window_reply",
                json!({"requestId":request["requestId"],"result":{"n":2}}),
            )
            .await;
    });
    assert_eq!(answer.unwrap(), json!({"n":2}));

    let (answer, ()) = tokio::join!(
        host.ask_app("made.up", json!({}), Duration::from_millis(500)),
        async {
            window.next("window-app-request").await;
            window.next("window-app-request-cancelled").await;
        }
    );
    assert_eq!(answer.unwrap_err().code.as_str(), "TIMEOUT");
    daemon.shutdown().await;
}
