//! The player this window talks to: found or started, started again when it dies, and replaced
//! when it is from an older build.
use super::{discovery, player_command};
use burrata_service::local_credential::{self, LocalCredential, WINDOW_HELLO};
use futures_util::StreamExt as _;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const DISCOVERY_FILE: &str = "automation.json";
// What the failure screen says; the technical cause goes to the log.
const NOT_STARTED: &str = "The part of Burrata that plays music did not start.";
const KEEPS_STOPPING: &str = "The part of Burrata that plays music keeps stopping.";
const NEWER: &str = "A newer version of Burrata is already playing your music.";
const OLDER: &str = "An older version of Burrata is still playing your music and did not stop.";
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// A player that keeps dying is not started again and again.
const RESTART_EVERY: Duration = Duration::from_secs(60);

pub(super) struct Link {
    /// `http://127.0.0.1:port`.
    base: String,
    window: LocalCredential,
    /// The build that player is, as `server_json` gives it.
    server: Value,
    /// Cleared when the player is lost: nothing more is sent on the old proof.
    alive: AtomicBool,
}

#[derive(Default)]
struct Health {
    /// The last state the player sent said sound is wanted.
    sounding: bool,
    /// It was sounding when it was lost or replaced; the next one plays on.
    resume: bool,
    started: Option<Instant>,
    /// Counts the players connected to, so that a new one is told again what it must know.
    generation: u64,
    failure: Option<String>,
}

pub(super) struct Player {
    pub profile: PathBuf,
    pub resources: PathBuf,
    /// [`player_command`]; a test starts something else.
    command: fn(&Path, &Path) -> std::io::Result<Command>,
    http: reqwest::Client,
    link: tokio::sync::Mutex<Option<Arc<Link>>>,
    health: Mutex<Health>,
}

/// What to do with a running player.
#[derive(Debug, PartialEq, Eq)]
enum Build {
    Same,
    Replace,
    Newer,
}

fn compare(theirs: &Value, ours: &Value) -> Build {
    let numbers = |server: &Value| -> Vec<u64> {
        server["appVersion"]
            .as_str()
            .unwrap_or_default()
            .split(['.', '-', '+'])
            .map_while(|part| part.parse().ok())
            .collect()
    };
    if theirs["appVersion"] == ours["appVersion"] && theirs["buildId"] == ours["buildId"] {
        Build::Same
    } else if numbers(theirs) > numbers(ours) {
        Build::Newer
    } else {
        Build::Replace
    }
}

/// Whether a state the player sent wants sound.
fn wants_sound(state: &Value) -> bool {
    state["playWhenReady"] == true && state["status"] != "ended"
}

struct SendError {
    message: String,
    /// Nothing answers there any more.
    gone: bool,
}

impl SendError {
    fn here(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            gone: false,
        }
    }
}

impl Player {
    pub(super) fn new(profile: PathBuf, resources: PathBuf) -> reqwest::Result<Self> {
        Ok(Self {
            profile,
            resources,
            command: player_command,
            // The player is on this computer: never through a proxy, and never sent elsewhere.
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            link: Default::default(),
            health: Default::default(),
        })
    }

    fn health(&self) -> std::sync::MutexGuard<'_, Health> {
        self.health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn generation(&self) -> u64 {
        self.health().generation
    }

    /// Why there is no player, while there is none.
    pub(super) fn failure(&self) -> Option<String> {
        self.health().failure.clone()
    }

    /// The owner asks for another try: no waiting.
    pub(super) fn retry(&self) {
        let mut health = self.health();
        health.started = None;
        health.failure = None;
    }

    /// The running player of this library, or a new one.
    pub(super) async fn link(&self) -> Result<Arc<Link>, String> {
        let mut slot = self.link.lock().await;
        if let Some(link) = slot.as_ref() {
            return Ok(link.clone());
        }
        match self.attach().await {
            Ok(link) => {
                let link = Arc::new(link);
                *slot = Some(link.clone());
                let mut health = self.health();
                health.generation += 1;
                health.failure = None;
                Ok(link)
            }
            Err(error) => {
                self.health().failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// `link` stopped answering: the next call looks again.
    async fn lost(&self, link: &Arc<Link>) {
        let mut slot = self.link.lock().await;
        if slot.as_ref().is_some_and(|held| Arc::ptr_eq(held, link)) {
            *slot = None;
            link.alive.store(false, Ordering::Release);
            let mut health = self.health();
            health.resume |= health.sounding;
            health.sounding = false;
        }
    }

    /// The player of this library, once it has proved to be it: a discovery file outlives a
    /// player that crashed, and anyone may listen on its port since. Until then nothing is sent.
    async fn answering(&self) -> Option<Link> {
        let (base, window) = discovery::read_window(&self.profile)?;
        let port: u16 = base.rsplit(':').next()?.parse().ok()?;
        let nonce = local_credential::nonce().ok()?;
        let reply: Value = self
            .http
            .get(format!(
                "{base}/v1/window/hello?nonce={}",
                local_credential::nonce_text(&nonce)
            ))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        let build = local_credential::hello_build(&reply["server"]);
        let proof = reply["proof"].as_str()?;
        window
            .verifies(WINDOW_HELLO, &nonce, port, &build, proof)
            .then(|| Link {
                base,
                window,
                server: reply["server"].clone(),
                alive: AtomicBool::new(true),
            })
    }

    async fn attach(&self) -> Result<Link, String> {
        if let Some(link) = self.answering().await {
            match compare(&link.server, &burrata_daemon::version::server_json()) {
                Build::Same => {
                    // It never stopped: there is nothing to start playing again.
                    self.health().resume = false;
                    return Ok(link);
                }
                Build::Newer => return Err(NEWER.into()),
                Build::Replace => self.replace(&link).await?,
            }
        }
        {
            let mut health = self.health();
            if health
                .started
                .is_some_and(|last| last.elapsed() < RESTART_EVERY)
            {
                return Err(KEEPS_STOPPING.into());
            }
            health.started = Some(Instant::now());
        }
        let failed = |error: std::io::Error| {
            log::warn!("Could not start the player: {error}");
            NOT_STARTED.to_owned()
        };
        // Beside the library, not in it: a player that refuses must leave it unchanged.
        let log = burrata_core::safe_file::open_log(&self.profile.with_extension("player.log"))
            .map_err(failed)?;
        let mut command = (self.command)(&self.profile, &self.resources).map_err(failed)?;
        command
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(failed)?)
            .stderr(log);
        let mut child = command.spawn().map_err(failed)?;
        let started = Instant::now();
        while started.elapsed() < START_TIMEOUT {
            if let Some(link) = self.answering().await {
                // Collect it when it ends, however long that takes.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(link);
            }
            if let Ok(Some(status)) = child.try_wait() {
                log::warn!("The player stopped while starting ({status})");
                return Err(NOT_STARTED.into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        log::warn!("The player did not answer in time");
        Err(NOT_STARTED.into())
    }

    /// End a player of an older build. It saves its queue and position as it goes.
    async fn replace(&self, link: &Link) -> Result<(), String> {
        let state = self.post(link, "get_playback_snapshot", json!({})).await;
        if state.is_ok_and(|state| wants_sound(&state)) {
            self.health().resume = true;
        }
        self.ask_to_quit(&link).await;
        let asked = Instant::now();
        while asked.elapsed() < START_TIMEOUT {
            if self.answering().await.is_none() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(OLDER.into())
    }

    /// With the window's value; a player of an older build knows only the tools' token there.
    /// Only for a player that has proved itself.
    async fn ask_to_quit(&self, link: &Link) {
        if !link.alive.load(Ordering::Acquire) {
            return;
        }
        let ask = |value: String| {
            self.http
                .post(format!("{}/automation/quit", link.base))
                .bearer_auth(value)
                .timeout(Duration::from_secs(2))
                .send()
        };
        let accepted = ask(link.window.expose().to_owned())
            .await
            .is_ok_and(|reply| reply.status().is_success());
        if !accepted {
            if let Some(token) = discovery::read_token(&self.profile, DISCOVERY_FILE) {
                let _ = ask(token).await;
            }
        }
    }

    async fn post(&self, link: &Link, tool: &str, arguments: Value) -> Result<Value, SendError> {
        if !link.alive.load(Ordering::Acquire) {
            return Err(SendError::here("The player does not answer"));
        }
        let reply: Value = self
            .http
            .post(format!("{}/v1/window/call", link.base))
            .bearer_auth(link.window.expose())
            .json(&json!({"name": tool, "arguments": arguments}))
            .send()
            .await
            .map_err(|error| SendError {
                message: "The player does not answer".into(),
                gone: error.is_connect(),
            })?
            .json()
            .await
            .map_err(|_| SendError::here("The player sent an answer that cannot be read"))?;
        super::outcome(reply).map_err(|message| SendError::here(&message))
    }

    pub(super) async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let link = self.link().await?;
        match self.post(&link, tool, arguments).await {
            Ok(result) => Ok(result),
            Err(error) => {
                // Not sent again: it may have been carried out.
                if error.gone {
                    self.lost(&link).await;
                }
                Err(error.message)
            }
        }
    }

    /// Pass the player's events on, for as long as the window runs, and keep a player there.
    pub(super) async fn follow(&self, mut deliver: impl FnMut(&str, Value)) {
        loop {
            if let Ok(link) = self.link().await {
                let resume = std::mem::take(&mut self.health().resume);
                if resume {
                    let resume = json!({"command": {"action": "resume"}});
                    if let Err(error) = self.call("playback_command", resume).await {
                        log::warn!("Could not play on after the restart: {error}");
                    }
                }
                let reply = self
                    .http
                    .get(format!("{}/v1/window/events", link.base))
                    .bearer_auth(link.window.expose())
                    .send()
                    .await;
                if let Ok(reply) = reply {
                    let mut chunks = reply.bytes_stream();
                    let mut buffer = Vec::new();
                    while let Some(Ok(chunk)) = chunks.next().await {
                        buffer.extend_from_slice(&chunk);
                        while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
                            let line: Vec<u8> = buffer.drain(..=end).collect();
                            if let Some((name, payload)) = super::event(&line) {
                                if name == "native-playback-state" {
                                    self.health().sounding = wants_sound(&payload);
                                }
                                deliver(&name, payload);
                            }
                        }
                    }
                }
                // The stream broke: whoever is there must prove itself again first.
                self.lost(&link).await;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Whether the player plays on without this window; `None` when it does not say. One that is
    /// not there is not started. `preferences`: what backups use while there is no window.
    pub(super) async fn plays_on(&self, preferences: Option<Value>) -> Option<bool> {
        let link = self.link.lock().await.clone()?;
        let arguments = match preferences {
            Some(preferences) => json!({"frontendPreferences": preferences}),
            None => json!({}),
        };
        let reply = self.post(&link, "window_closing", arguments).await.ok()?;
        reply["keepPlaying"].as_bool()
    }

    /// Ask the player to end; it was started so that its owner may.
    pub(super) async fn quit(&self) {
        let link = self.link.lock().await.clone();
        if let Some(link) = link {
            self.ask_to_quit(&link).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    /// A program on the port of a player that crashed, with its discovery file still there.
    #[tokio::test]
    async fn a_stranger_on_the_old_port_gets_a_question_and_no_value() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let hears = heard.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut head = [0u8; 4096];
                let read = stream.read(&mut head).unwrap_or(0);
                hears
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&head[..read]).to_lowercase());
                let body = format!(r#"{{"proof":"{}","server":{{}}}}"#, "0".repeat(64));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let directory = tempfile::tempdir().unwrap();
        // The player's log goes beside the library: keep both inside the temporary directory.
        let profile = directory.path().join("library");
        std::fs::create_dir(&profile).unwrap();
        let value = LocalCredential::generate().unwrap();
        discovery::write_file_for(
            &profile,
            DISCOVERY_FILE,
            &format!("http://127.0.0.1:{port}/automation"),
            &discovery::new_credential(),
            "app",
            Some(&value),
        )
        .unwrap();
        let mut player = Player::new(profile.clone(), profile).unwrap();
        // Stands for the new player the window starts instead; it ends at once.
        player.command = |_, _| Ok(Command::new("false"));
        assert_eq!(
            player.call("import_provider_session", json!({})).await,
            Err(NOT_STARTED.to_owned())
        );
        assert!(player.health().started.is_some(), "a new player is started");
        let heard = heard.lock().unwrap();
        assert!(!heard.is_empty());
        for request in heard.iter() {
            assert!(
                request.starts_with("get /v1/window/hello?nonce="),
                "{request}"
            );
            assert!(!request.contains("authorization"), "{request}");
            assert!(!request.contains(value.expose()), "{request}");
        }
    }

    #[test]
    fn only_an_older_or_other_build_is_replaced() {
        let server = |version: &str, build: &str| json!({"appVersion": version, "buildId": build});
        let ours = server("0.1.69", "b");
        assert_eq!(compare(&server("0.1.69", "b"), &ours), Build::Same);
        assert_eq!(compare(&server("0.1.68", "z"), &ours), Build::Replace);
        assert_eq!(compare(&server("0.1.69", "a"), &ours), Build::Replace);
        assert_eq!(compare(&server("0.1.100", "b"), &ours), Build::Newer);
        assert_eq!(compare(&Value::Null, &ours), Build::Replace);
    }

    #[test]
    fn sound_is_wanted_only_while_something_is_to_be_heard() {
        let state = |ready: bool, status: &str| json!({"playWhenReady": ready, "status": status});
        assert!(wants_sound(&state(true, "buffering")));
        assert!(!wants_sound(&state(false, "paused")));
        assert!(!wants_sound(&state(true, "ended")));
    }
}
