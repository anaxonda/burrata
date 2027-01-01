use super::owned_daemon::{OwnedDaemon, Start};
use super::{
    automation_endpoint, call_tool, display_text as clean, extract_items, extract_meta,
    parse_command, tool_call, Action, Call, CliError, Globals, Query,
};
use serde_json::{json, Value};
#[cfg(unix)]
use std::io::IsTerminal;
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

const PAGE: u64 = 12;
const HELP: &str = "library | search TITLE | playlists | queue | open [ROW] | select ROW | more | previous | back | refresh | help | quit\nControl mode: play [ROW] | add [ROW] | next [ROW] | pause | resume | pause-after [ROW] | clear-pause-marker";
const KEYS: &str = "↑/↓ Select · PgUp/PgDn Page · Enter Open playlist · B Back · L Library · / Search · G Playlists · U Queue · R Refresh · ? Help · Q Quit";
const CONTROL_KEYS: &str = "P Play selected · A Add to queue · N Play next · Space Pause/resume · M Mark current · Shift+M Mark queue row · C Clear marker";

#[derive(Debug, PartialEq)]
pub(super) struct Options {
    pub(super) control: bool,
    pub(super) start: Option<Start>,
    line: bool,
}

pub(super) fn parse(args: &[String]) -> Result<Options, String> {
    for option in ["--daemon", "--start-local"] {
        if args.iter().filter(|a| a.as_str() == option).count() > 1 {
            return Err(format!("{option} must appear once"));
        }
    }
    let options = super::parse_opts(
        args,
        &["--start-local", "--daemon"],
        &["--control", "--line", "--audio"],
    )?;
    if !options.pos.is_empty() {
        return Err(
            "use tui [--control] [--line] [--start-local PROFILE [--daemon PATH] [--audio]]".into(),
        );
    }
    if options
        .val("--daemon")
        .is_some_and(|path| path.trim().is_empty() || path.starts_with("--"))
    {
        return Err("--daemon requires an executable path".into());
    }
    let start = match options.val("--start-local") {
        Some(path) if !path.trim().is_empty() && !path.starts_with("--") => Some(Start {
            profile: PathBuf::from(path),
            executable: options.val("--daemon").map(PathBuf::from),
            audio: options.has("--audio"),
        }),
        Some(_) => return Err("--start-local needs a new private profile directory".into()),
        None if options.val("--daemon").is_some() || options.has("--audio") => {
            return Err("--daemon and --audio require --start-local PROFILE".into())
        }
        None => None,
    };
    Ok(Options {
        control: options.has("--control"),
        start,
        line: options.has("--line"),
    })
}

#[derive(Debug, PartialEq)]
enum View {
    Library,
    Search(String),
    Playlists,
    Playlist {
        id: String,
        name: String,
        origin_offset: u64,
    },
    Queue,
}

impl View {
    fn label(&self) -> String {
        match self {
            Self::Library => "Library".into(),
            Self::Search(query) => format!("Search · {query}"),
            Self::Playlists => "Playlists".into(),
            Self::Playlist { name, .. } => name.clone(),
            Self::Queue => "Queue".into(),
        }
    }

    fn query(&self) -> (&str, Vec<String>) {
        match self {
            Self::Library => ("library", vec![]),
            Self::Search(query) => ("search", vec![query.clone()]),
            Self::Playlists => ("playlists", vec![]),
            Self::Playlist { id, .. } => ("playlist", vec![id.clone()]),
            Self::Queue => ("queue", vec![]),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Input {
    Browse(View),
    Open(Option<usize>),
    Select(usize),
    Step(i8),
    Page(bool),
    Back,
    Refresh,
    Help,
    Quit,
    Play(Option<usize>),
    Add(Option<usize>),
    Next(Option<usize>),
    Pause,
    Resume,
    Toggle,
    PauseAfter(Option<usize>),
    ClearPauseAfter,
}

struct Browser<'a> {
    globals: &'a Globals,
    view: View,
    rows: Vec<Value>,
    selected: usize,
    offset: u64,
    has_more: bool,
    message: String,
}

impl<'a> Browser<'a> {
    fn new(globals: &'a Globals) -> Self {
        Self {
            globals,
            view: View::Library,
            rows: Vec::new(),
            selected: 0,
            offset: 0,
            has_more: false,
            message: String::new(),
        }
    }

    fn query(&self, command: &str, args: &[String]) -> Result<Query, CliError> {
        let globals = Globals {
            limit: Some(PAGE),
            offset: Some(self.offset),
            ..(*self.globals).clone()
        };
        match parse_command(command, args, &globals)? {
            Action::Query(query) => Ok(query),
            _ => Err(CliError::Usage(
                "This command is unavailable in the terminal view".into(),
            )),
        }
    }

    fn tool(&self, command: &str, args: &[String]) -> Result<Call, CliError> {
        Ok(self.query(command, args)?.call)
    }

    fn load(
        &mut self,
        request: &mut impl FnMut(Call) -> Result<Value, CliError>,
    ) -> Result<(), CliError> {
        let (command, args) = self.view.query();
        let query = self.query(command, &args)?;
        let result = request(query.call)?;
        let meta = extract_meta(&result);
        self.rows = extract_items(query.shape, &result);
        self.has_more = meta.has_more;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.message.clear();
        Ok(())
    }

    fn attach(
        &mut self,
        request: &mut impl FnMut(Call) -> Result<Value, CliError>,
    ) -> Result<(), CliError> {
        match self.load(request) {
            // A guest may have permission to open playlists and no
            // permission to browse the initial library page.
            Err(CliError::Tool(message)) if message != super::UNAUTHORIZED => {
                self.message = message;
                Ok(())
            }
            result => result,
        }
    }

    fn browse(
        &mut self,
        view: View,
        offset: u64,
        request: &mut impl FnMut(Call) -> Result<Value, CliError>,
    ) -> Result<(), CliError> {
        self.view = view;
        self.offset = offset;
        self.selected = 0;
        self.rows.clear();
        self.has_more = false;
        self.load(request)
    }

    fn row(&self, index: Option<usize>) -> Result<&Value, CliError> {
        self.rows
            .get(index.unwrap_or(self.selected))
            .ok_or_else(|| CliError::Usage("Select a row on this page first".into()))
    }

    fn mutate(
        &mut self,
        input: Input,
        request: &mut impl FnMut(Call) -> Result<Value, CliError>,
    ) -> Result<(), CliError> {
        if self.globals.read_only {
            return Err(CliError::Usage(
                "Playback needs tui --control and a control credential".into(),
            ));
        }
        let result = match input {
            Input::Pause => request(self.tool("pause", &[])?)?,
            Input::Resume => request(self.tool("resume", &[])?)?,
            Input::PauseAfter(index) => {
                let target = if let Some(index) = index {
                    if self.view != View::Queue {
                        return Err("choose a queue row for pause-after, or omit the row to mark the current track".into());
                    }
                    let entry = self.row(Some(index))?["entryId"]
                        .as_str()
                        .filter(|id| super::playback::valid_pause_entry(id))
                        .ok_or("this queue row has no exact entry ID")?;
                    // Server data is never parsed as CLI switches.
                    json!({"target":"entry","entryId":entry})
                } else {
                    json!({"target":"current"})
                };
                request(tool_call("set_pause_after", target))?
            }
            Input::ClearPauseAfter => request(self.tool("pause-after", &["--clear".into()])?)?,
            Input::Toggle => {
                let state = request(tool_call("playback_state", json!({"limit": 1})))?;
                let paused = state["paused"]
                    .as_bool()
                    .ok_or_else(|| CliError::Tool("Playback state is unavailable".into()))?;
                request(self.tool(if paused { "resume" } else { "pause" }, &[])?)?
            }
            Input::Play(index) | Input::Add(index) | Input::Next(index) => {
                if matches!(input, Input::Play(_)) && self.view == View::Queue {
                    return Err(CliError::Usage("Use pause/resume for this queue, or select a track from Library, Search or a playlist to start a new queue".into()));
                }
                let id = self.row(index)?["id"]
                    .as_str()
                    .ok_or_else(|| CliError::Usage("Select a track row first".into()))?
                    .to_string();
                let call = match input {
                    Input::Play(_) => self.tool("play", &[id])?,
                    Input::Add(_) => self.tool("queue", &["add".into(), id])?,
                    _ => self.tool("queue", &["next".into(), id])?,
                };
                request(call)?
            }
            _ => unreachable!("only playback inputs are dispatched here"),
        };
        if self.view == View::Queue {
            if let Err(error) = self.load(request) {
                self.rows.clear();
                self.has_more = false;
                self.message = format!(
                    "Playback command accepted. Queue refresh failed: {}",
                    error.message()
                );
                return Ok(());
            }
        }
        self.message = result["status"]
            .as_str()
            .unwrap_or("Playback command accepted")
            .into();
        Ok(())
    }

    fn act(
        &mut self,
        input: Input,
        request: &mut impl FnMut(Call) -> Result<Value, CliError>,
    ) -> Result<bool, CliError> {
        match input {
            Input::Quit => return Ok(false),
            Input::Browse(view) => self.browse(view, 0, request)?,
            Input::Open(index) => {
                if self.view != View::Playlists {
                    return Err(CliError::Usage("Open a row from Playlists".into()));
                }
                let row = &self.row(index)?["playlist"];
                let id = row["id"]
                    .as_str()
                    .ok_or("Playlist ID is missing")?
                    .to_owned();
                let name = row["name"].as_str().unwrap_or(&id).to_owned();
                self.browse(
                    View::Playlist {
                        id,
                        name,
                        origin_offset: self.offset,
                    },
                    0,
                    request,
                )?;
            }
            Input::Select(index) => {
                self.row(Some(index))?;
                self.selected = index;
            }
            Input::Step(delta) => {
                self.selected = self
                    .selected
                    .saturating_add_signed(delta as isize)
                    .min(self.rows.len().saturating_sub(1))
            }
            Input::Page(next) => {
                let previous = self.offset;
                if next && self.has_more {
                    self.offset = self.offset.saturating_add(PAGE);
                }
                if !next {
                    self.offset = self.offset.saturating_sub(PAGE);
                }
                if previous != self.offset {
                    if let Err(error) = self.load(request) {
                        self.offset = previous;
                        return Err(error);
                    }
                    self.selected = 0;
                }
            }
            Input::Back => {
                if let View::Playlist { origin_offset, .. } = self.view {
                    self.browse(View::Playlists, origin_offset, request)?;
                }
            }
            Input::Refresh => self.load(request)?,
            Input::Help => self.message = HELP.into(),
            action => self.mutate(action, request)?,
        }
        Ok(true)
    }
}

fn line_input(line: &str) -> Result<Input, String> {
    let (command, value) = line
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((line.trim(), ""));
    let value = value.trim();
    let row = || {
        if value.is_empty() {
            return Ok(None);
        }
        value
            .parse::<usize>()
            .ok()
            .and_then(|row| row.checked_sub(1))
            .map(Some)
            .ok_or("enter a positive row number")
    };
    let input = match command {
        "search" if !value.is_empty() && value.chars().count() <= 500 => {
            return Ok(Input::Browse(View::Search(value.into())))
        }
        "search" => {
            return Err("use search followed by a title or artist (up to 500 characters)".into())
        }
        "open" => return Ok(Input::Open(row()?)),
        "select" => return Ok(Input::Select(row()?.ok_or("select needs a row number")?)),
        "play" => return Ok(Input::Play(row()?)),
        "add" => return Ok(Input::Add(row()?)),
        "next" => return Ok(Input::Next(row()?)),
        "pause-after" => return Ok(Input::PauseAfter(row()?)),
        _ if !value.is_empty() => {
            return Err("unexpected arguments; use help for available commands".into())
        }
        "library" => Input::Browse(View::Library),
        "playlists" => Input::Browse(View::Playlists),
        "queue" => Input::Browse(View::Queue),
        "more" => Input::Page(true),
        "previous" => Input::Page(false),
        "back" => Input::Back,
        "refresh" => Input::Refresh,
        "help" | "?" => Input::Help,
        "pause" => Input::Pause,
        "resume" => Input::Resume,
        "clear-pause-marker" => Input::ClearPauseAfter,
        "quit" | "q" => Input::Quit,
        _ => return Err("unknown terminal command; use help".into()),
    };
    Ok(input)
}

#[cfg(any(unix, test))]
#[derive(Debug, PartialEq)]
enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Byte(u8),
}

#[cfg(any(unix, test))]
fn read_key(input: &mut impl Read) -> io::Result<Option<Key>> {
    let mut byte = [0];
    // Consume unsupported control sequences as a unit. In particular a
    // paste or a modified key must not trigger one-letter playback commands.
    let mut sequence = Vec::new();
    let mut pasted = 0;
    let mut escape = false;
    let mut string = false;
    let mut parameters = false;
    const END_PASTE: &[u8] = b"\x1b[201~";
    while input.read(&mut byte)? == 1 {
        let value = byte[0];
        if matches!(value, 3 | 4) {
            return Ok(Some(Key::Byte(value)));
        }
        if pasted > 0 {
            if value == END_PASTE[pasted - 1] {
                pasted += 1;
                if pasted > END_PASTE.len() {
                    pasted = 0;
                }
            } else {
                pasted = if value == 27 { 2 } else { 1 };
            }
            continue;
        }
        if string {
            if value == 7 || (escape && value == b'\\') {
                string = false;
            }
            escape = value == 27;
            continue;
        }
        if value == 27 {
            escape = true;
            parameters = false;
            sequence.clear();
        } else if escape {
            escape = false;
            parameters = matches!(value, b'[' | b'O');
            string = matches!(value, b']' | b'P' | b'X' | b'^' | b'_');
        } else if parameters {
            if (0x40..=0x7e).contains(&value) {
                parameters = false;
                match (sequence.as_slice(), value) {
                    ([], b'A') => return Ok(Some(Key::Up)),
                    ([], b'B') => return Ok(Some(Key::Down)),
                    ([b'5'], b'~') => return Ok(Some(Key::PageUp)),
                    ([b'6'], b'~') => return Ok(Some(Key::PageDown)),
                    ([b'2', b'0', b'0'], b'~') => pasted = 1,
                    _ => {}
                }
            } else if sequence.len() < 4 {
                sequence.push(value);
            }
        } else {
            return Ok(Some(Key::Byte(value)));
        }
    }
    Ok(None)
}

#[cfg(any(unix, test))]
fn keyboard_input(key: Key) -> Option<Input> {
    match key {
        Key::Up | Key::Byte(b'k') => Some(Input::Step(-1)),
        Key::Down | Key::Byte(b'j') => Some(Input::Step(1)),
        Key::PageUp => Some(Input::Page(false)),
        Key::PageDown => Some(Input::Page(true)),
        Key::Byte(b'l') => Some(Input::Browse(View::Library)),
        Key::Byte(b'g') => Some(Input::Browse(View::Playlists)),
        Key::Byte(b'u') => Some(Input::Browse(View::Queue)),
        Key::Byte(b'\n' | b'\r') => Some(Input::Open(None)),
        Key::Byte(b'b') => Some(Input::Back),
        Key::Byte(b'r') => Some(Input::Refresh),
        Key::Byte(b'?') => Some(Input::Help),
        Key::Byte(b'p') => Some(Input::Play(None)),
        Key::Byte(b'a') => Some(Input::Add(None)),
        Key::Byte(b'n') => Some(Input::Next(None)),
        Key::Byte(b' ') => Some(Input::Toggle),
        Key::Byte(b'm') => Some(Input::PauseAfter(None)),
        Key::Byte(b'c') => Some(Input::ClearPauseAfter),
        Key::Byte(b'q' | 3 | 4) => Some(Input::Quit),
        _ => None,
    }
}

fn draw(
    output: &mut impl Write,
    browser: &Browser,
    target: &str,
    terminal: bool,
    search: Option<&[u8]>,
) -> io::Result<()> {
    if terminal {
        write!(output, "\x1b[H\x1b[2J")?;
    }
    writeln!(
        output,
        "Burrata  {}  {}",
        clean(target, 256),
        if browser.globals.read_only {
            "Read-only"
        } else {
            "Control"
        }
    )?;
    writeln!(
        output,
        "{}  ·  page {}",
        clean(&browser.view.label(), 60),
        browser.offset / PAGE + 1
    )?;
    for (index, row) in browser.rows.iter().enumerate() {
        let (title, support) = if browser.view == View::Playlists {
            (
                row["playlist"]["name"]
                    .as_str()
                    .unwrap_or("Unnamed playlist"),
                "",
            )
        } else {
            (
                row["title"].as_str().unwrap_or("Untitled track"),
                row["artist"].as_str().unwrap_or(""),
            )
        };
        writeln!(
            output,
            "{} {:>2} {}{}{}",
            if index == browser.selected { ">" } else { " " },
            index + 1,
            clean(title, 41),
            if support.is_empty() {
                String::new()
            } else {
                format!(" · {}", clean(support, 27))
            },
            if row["pauseAfter"].as_bool() == Some(true) {
                " [Pause after]"
            } else {
                ""
            }
        )?;
    }
    if browser.rows.is_empty() {
        writeln!(output, "No rows on this page.")?;
    }
    if browser.has_more {
        writeln!(output, "More results on the next page.")?;
    }
    if !browser.message.is_empty() {
        if browser.message == HELP {
            writeln!(output, "{HELP}")?;
        } else {
            writeln!(output, "{}", clean(&browser.message, 320))?;
        }
    }
    if let Some(search) = search {
        write!(
            output,
            "Search: {}",
            clean(&String::from_utf8_lossy(search), 120)
        )?;
    } else if terminal {
        writeln!(output, "{KEYS}")?;
        if !browser.globals.read_only {
            writeln!(output, "{CONTROL_KEYS}")?;
        }
    } else {
        write!(output, "burrata> ")?;
    }
    output.flush()
}

fn dispatch(
    browser: &mut Browser,
    input: Result<Input, String>,
    request: &mut impl FnMut(Call) -> Result<Value, CliError>,
) -> bool {
    match input
        .map_err(CliError::Usage)
        .and_then(|input| browser.act(input, request))
    {
        Ok(keep_open) => keep_open,
        Err(error) => {
            browser.message = error.message().to_owned();
            true
        }
    }
}

fn read_command(input: &mut impl BufRead) -> io::Result<Option<String>> {
    const MAX_LINE: u64 = 2048;
    let mut bytes = Vec::new();
    if (&mut *input)
        .take(MAX_LINE + 1)
        .read_until(b'\n', &mut bytes)?
        == 0
    {
        return Ok(None);
    }
    if bytes.len() as u64 > MAX_LINE {
        if !bytes.ends_with(b"\n") {
            input.skip_until(b'\n')?;
        }
        return Ok(Some(String::new()));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn run_lines(
    mut input: impl BufRead,
    mut output: impl Write,
    mut browser: Browser,
    target: &str,
    mut request: impl FnMut(Call) -> Result<Value, CliError>,
) -> io::Result<()> {
    writeln!(output, "Type help for commands or quit to leave.")?;
    loop {
        draw(&mut output, &browser, target, false, None)?;
        let Some(line) = read_command(&mut input)? else {
            return Ok(());
        };
        if !line.trim().is_empty() && !dispatch(&mut browser, line_input(&line), &mut request) {
            return Ok(());
        }
    }
}

#[cfg(any(unix, test))]
fn run_keys(
    mut input: impl Read,
    mut output: impl Write,
    mut browser: Browser,
    target: &str,
    mut request: impl FnMut(Call) -> Result<Value, CliError>,
) -> io::Result<()> {
    let mut search: Option<Vec<u8>> = None;
    loop {
        draw(&mut output, &browser, target, true, search.as_deref())?;
        let Some(key) = read_key(&mut input)? else {
            return Ok(());
        };
        let command = match (search.as_mut(), key) {
            (Some(_), Key::Byte(4)) => return Ok(()),
            (Some(_), Key::Byte(3)) => {
                search = None;
                continue;
            }
            (Some(bytes), Key::Byte(b'\r' | b'\n')) => {
                let text = String::from_utf8_lossy(bytes).trim().to_owned();
                search = None;
                if text.is_empty() {
                    continue;
                }
                Input::Browse(View::Search(text))
            }
            (Some(bytes), Key::Byte(8 | 127)) => {
                while bytes
                    .pop()
                    .is_some_and(|byte| byte & 0b1100_0000 == 0b1000_0000)
                {}
                continue;
            }
            (Some(bytes), Key::Byte(byte)) if byte >= 32 && bytes.len() < 500 => {
                bytes.push(byte);
                continue;
            }
            (Some(_), _) => continue,
            (None, Key::Byte(b'M')) => Input::PauseAfter(Some(browser.selected)),
            (None, Key::Byte(b'/')) => {
                search = Some(Vec::new());
                continue;
            }
            (None, key) => {
                let Some(input) = keyboard_input(key) else {
                    continue;
                };
                input
            }
        };
        if !dispatch(&mut browser, Ok(command), &mut request) {
            return Ok(());
        }
    }
}

#[cfg(unix)]
struct TerminalMode(String);

#[cfg(unix)]
impl TerminalMode {
    fn enter() -> Option<Self> {
        use std::process::{Command, Stdio};
        if std::env::var_os("TERM").is_none_or(|term| term == "dumb") {
            return None;
        }
        let state = Command::new("stty")
            .arg("-g")
            .stdin(Stdio::inherit())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !state.status.success() {
            return None;
        }
        let saved = Self(String::from_utf8(state.stdout).ok()?.trim().to_owned());
        let changed = Command::new("stty")
            .args(["-icanon", "-echo", "-isig", "min", "1", "time", "0"])
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        changed.success().then_some(saved)
    }
}

#[cfg(unix)]
impl Drop for TerminalMode {
    fn drop(&mut self) {
        use std::process::{Command, Stdio};
        let _ = Command::new("stty")
            .arg(&self.0)
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub(super) fn run(options: &Options, g: &Globals) -> Result<(), CliError> {
    let mut globals = g.clone();
    let mut owned = options
        .start
        .as_ref()
        .map(OwnedDaemon::launch)
        .transpose()?;
    let (endpoint, token) = if let Some(owned) = &mut owned {
        globals.data_dir = Some(owned.profile.clone());
        owned.wait_for_endpoint(globals.read_only)?
    } else {
        automation_endpoint(&globals)?
    };
    let g = &globals;
    let mut browser = Browser::new(g);
    let target = format!(
        "{} {}:{}",
        if owned.is_some() {
            "Owned local daemon"
        } else if g.url.is_some() {
            "Configured endpoint"
        } else {
            "Local profile"
        },
        endpoint.host,
        endpoint.port
    );
    let mut request = |call| {
        if let Some(daemon) = owned.as_mut() {
            daemon.ensure_running()?;
        }
        if !automation_endpoint(g).is_ok_and(|current| current.0 == endpoint && current.1 == token)
        {
            return Err(CliError::Unreachable("The automation target or credential changed. Quit and reopen the terminal to attach again.".into()));
        }
        call_tool(&endpoint, &token, &call)
    };
    browser.attach(&mut request)?;
    let input = io::stdin();
    let output = io::stdout();
    #[cfg(not(unix))]
    let _ = options;
    #[cfg(unix)]
    if !options.line && input.is_terminal() && output.is_terminal() {
        if let Some(mode) = TerminalMode::enter() {
            let mut stdout = output.lock();
            write!(stdout, "\x1b[?1049h\x1b[?2004h").map_err(io_error)?;
            let result = run_keys(input.lock(), &mut stdout, browser, &target, request);
            let _ = write!(stdout, "\x1b[?2004l\x1b[?1049l");
            let _ = stdout.flush();
            drop(mode);
            return result.map_err(io_error);
        }
    }
    run_lines(input.lock(), output.lock(), browser, &target, request).map_err(io_error)
}

fn io_error(error: io::Error) -> CliError {
    CliError::Tool(format!("Terminal I/O failed: {}", error.kind()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_args;
    use std::io::Cursor;

    fn config(args: &[&str]) -> Globals {
        parse_args(
            &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
            None,
        )
        .unwrap()
        .g
    }

    #[test]
    fn terminal_modes_select_read_only_or_explicit_control() {
        assert!(config(&["tui"]).read_only);
        assert!(config(&["tui", "--line", "--read-only"]).read_only);
        assert!(!config(&["tui", "--control"]).read_only);
        assert!(parse_args(
            &["tui".into(), "--read-only".into(), "--control".into()],
            None
        )
        .is_err());
    }

    #[test]
    fn private_daemon_start_is_explicit_and_cannot_take_over_an_attachment() {
        let start = parse_args(
            &[
                "tui".into(),
                "--start-local".into(),
                "new-profile".into(),
                "--control".into(),
                "--audio".into(),
            ],
            Some("owner-profile".into()),
        )
        .unwrap();
        assert!(!start.g.read_only);
        assert!(start.g.data_dir.is_none());
        let Action::Terminal(Options {
            start: Some(start), ..
        }) = start.action
        else {
            panic!("expected private launch")
        };
        assert_eq!(start.profile, PathBuf::from("new-profile"));
        assert!(start.audio);
        for args in [
            &[
                "tui",
                "--start-local",
                "new-profile",
                "--url",
                "http://localhost:1234",
            ][..],
            &[
                "--data-dir",
                "owner-profile",
                "tui",
                "--start-local",
                "new-profile",
            ],
            &["tui", "--audio"],
            &["tui", "--daemon", "burrata-daemon"],
        ] {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            assert!(parse_args(&args, None).is_err(), "{args:?}");
        }
    }

    #[test]
    fn keyboard_navigation_decodes_arrow_keys_page_keys_and_line_fallback() {
        let mut input = Cursor::new(b"\x1b[A\x1b[B\x1b[5~\x1b[6~q");
        for expected in [
            Input::Step(-1),
            Input::Step(1),
            Input::Page(false),
            Input::Page(true),
            Input::Quit,
        ] {
            assert_eq!(
                keyboard_input(read_key(&mut input).unwrap().unwrap()),
                Some(expected)
            );
        }
        assert!(read_key(&mut input).unwrap().is_none());
        assert_eq!(
            line_input("search The Song").unwrap(),
            Input::Browse(View::Search("The Song".into()))
        );
        assert_eq!(line_input("open 3").unwrap(), Input::Open(Some(2)));
        assert!(line_input("quit extra").is_err());
        assert!(line_input("play 0").is_err());
    }

    #[test]
    fn read_only_terminal_refuses_playback_before_dispatch() {
        let globals = config(&["tui", "--line"]);
        let mut browser = Browser::new(&globals);
        for input in [
            Input::Toggle,
            Input::PauseAfter(None),
            Input::ClearPauseAfter,
            Input::Play(Some(0)),
            Input::Add(None),
            Input::Next(None),
            Input::Pause,
            Input::Resume,
        ] {
            let result = browser.act(input, &mut |_| {
                panic!("read-only terminal attempted a tool call")
            });
            assert!(result.unwrap_err().message().contains("--control"));
        }
    }

    #[test]
    fn read_only_queue_listing_keeps_its_granted_tool() {
        let globals = config(&["tui"]);
        let mut browser = Browser::new(&globals);
        let mut invoked = Vec::new();
        browser
            .act(Input::Browse(View::Queue), &mut |call| {
                invoked.push(call.tool);
                Ok(json!({"queue": [{"id": "q", "title": "Queued track"}], "queueHasMore": false}))
            })
            .unwrap();
        assert_eq!(invoked, ["playback_state"]);
        assert_eq!(browser.rows[0]["id"], "q");
    }

    #[test]
    fn keyboard_search_fetches_only_after_enter_and_quits_without_replay() {
        let globals = config(&["tui"]);
        let mut output = Vec::new();
        let mut calls = Vec::new();
        run_keys(
            Cursor::new(b"/Track name\r\x03"),
            &mut output,
            Browser::new(&globals),
            "local test endpoint",
            |call| {
                calls.push(call);
                Ok(json!({"items": [], "hasMore": false}))
            },
        )
        .unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool, "search_library");
        assert_eq!(calls[0].args["query"], "Track name");
    }

    #[test]
    fn attached_terminal_browses_exact_playlist_and_queues_the_selected_id() {
        let globals = config(&["tui", "--control"]);
        let mut output = Vec::new();
        let mut calls = Vec::new();
        run_lines(
            Cursor::new(b"playlists\nopen 1\nadd 1\nquit\n"), &mut output, Browser::new(&globals), "local test endpoint",
            |call| {
                let result = match call.tool.as_str() {
                    "list_playlists" => json!({"items":[{"playlist":{"id":"playlist-exact","name":"List"}}],"hasMore":false}),
                    "get_playlist" => {
                        assert_eq!(call.args["playlistId"], "playlist-exact");
                        json!({"tracks":[{"id":"track-exact","title":"Title\u{1b}[2J","artist":"Artist"}],"hasMore":false})
                    }
                    "queue_tracks" => {
                        assert_eq!(call.args, json!({"trackIds":["track-exact"],"mode":"append"}));
                        json!({"status":"queued"})
                    }
                    other => panic!("unexpected dispatch to {other}"),
                };
                calls.push(call.tool);
                Ok(result)
            },
        ).unwrap();
        assert_eq!(calls, ["list_playlists", "get_playlist", "queue_tracks"]);
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("queued"));
        assert!(!output.contains('\u{1b}'));
    }

    #[test]
    fn oversized_line_is_discarded_and_eof_stops() {
        let mut next = Cursor::new(format!("{}\nquit\n", "x".repeat(4096)));
        assert_eq!(read_command(&mut next).unwrap().as_deref(), Some(""));
        assert_eq!(read_command(&mut next).unwrap().as_deref(), Some("quit\n"));
        assert_eq!(read_command(&mut next).unwrap(), None);
    }

    #[test]
    fn row_marker_never_interprets_switches_or_guesses_an_occurrence() {
        let globals = config(&["tui", "--control"]);
        let mut browser = Browser::new(&globals);
        browser.view = View::Queue;
        for ids in [
            json!(["--clear", "b"]),
            json!(["a", "a"]),
            json!(["a"]),
            json!([" bad", "b"]),
        ] {
            browser.rows = extract_items(
                super::super::Shape::Queue,
                &json!({"queue":[{"id":"same"},{"id":"same"}],"queueEntryIds":ids}),
            );
            assert!(browser
                .act(Input::PauseAfter(Some(0)), &mut |_| panic!(
                    "unexpected mutation"
                ))
                .is_err());
        }
        browser.rows = extract_items(
            super::super::Shape::Queue,
            &json!({"queue":[{"id":"same"},{"id":"same"}],"queueEntryIds":["a","b"]}),
        );
        let mut sent = Vec::new();
        for target in [
            Input::PauseAfter(Some(1)),
            Input::PauseAfter(None),
            Input::ClearPauseAfter,
        ] {
            browser
                .act(target, &mut |call| {
                    if call.tool == "set_pause_after" {
                        sent.push(call.args);
                    } else {
                        assert_eq!(call.tool, "playback_state");
                    }
                    Ok(json!({}))
                })
                .unwrap();
        }
        assert_eq!(
            sent,
            vec![
                json!({"target":"entry","entryId":"b"}),
                json!({"target":"current"}),
                json!({"target":"clear"})
            ]
        );
    }

    #[test]
    fn failed_attachment_is_different_from_a_restricted_library() {
        let globals = config(&["tui"]);
        let mut browser = Browser::new(&globals);
        assert!(browser
            .attach(&mut |_| Err(CliError::Unreachable("closed".into())))
            .is_err());
        assert!(browser
            .attach(&mut |_| Err(CliError::Tool(crate::UNAUTHORIZED.into())))
            .is_err());
        browser
            .attach(&mut |_| Err(CliError::Tool("library denied".into())))
            .unwrap();
        assert_eq!(browser.message, "library denied");
        browser
            .act(Input::Browse(View::Playlists), &mut |call| {
                assert_eq!(call.tool, "list_playlists");
                Ok(json!({"items":[]}))
            })
            .unwrap();
    }

    #[test]
    fn pasted_keys_modified_keys_and_control_strings_do_not_issue_commands() {
        let globals = config(&["tui", "--control"]);
        let keys = b"\x1bp\x1b[1;5m\x1b]preset n pa c\x07\x1b[200~pause m c\x1b[201~q";
        run_keys(
            Cursor::new(keys),
            Vec::new(),
            Browser::new(&globals),
            "local",
            |_| panic!("unexpected dispatch"),
        )
        .unwrap();
        let mut browser = Browser::new(&globals);
        browser.message = "error\x1b[2J\nnew line".into();
        let mut output = Vec::new();
        draw(&mut output, &browser, "target\x1b[H", false, None).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(!text.contains('\x1b') && !text.contains("\nnew line"));
    }

    #[test]
    fn private_launch_requires_one_explicit_profile_and_executable() {
        for args in [
            &["--start-local", "fresh", "--daemon", "--audio"][..],
            &["--start-local", "fresh", "--start-local", "another"],
            &[
                "--start-local",
                "fresh",
                "--daemon",
                "first",
                "--daemon",
                "second",
            ],
        ] {
            assert!(parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_err());
        }
    }
}
