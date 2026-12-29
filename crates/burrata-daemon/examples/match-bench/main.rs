use burrata_providers::playback_sources::ai_match::match_lab::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::Write,
    sync::atomic::Ordering,
    time::Duration,
};
mod checks;
mod report;
use report::*;

fn main() {
    std::panic::set_hook(Box::new(|_| eprintln!("Benchmark stopped unexpectedly.")));
    if let Err(error) = execute(std::env::args().skip(1).collect()) {
        eprintln!("{error}");
        std::process::exit(1)
    }
}
const USAGE:&str="Use self-check, record SONGS TAPE, replay TAPE PREFIX, or live SONGS REPORT PREFIX. Online options are --gap-ms N --budget-usd N --reserve-usd N. Data directories cannot be supplied.";
fn read<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    let bytes = std::fs::read(path).map_err(|_| "Cannot read input.")?;
    serde_json::from_slice(&bytes).map_err(|_| "Invalid input JSON.".into())
}
fn write(path: &str, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|_| "Cannot create output. Choose a new file.".into())
}
fn execute(args: Vec<String>) -> Result<(), String> {
    let mode = args.first().map(String::as_str).unwrap_or("");
    let mut builder = tokio::runtime::Builder::new_current_thread();
    if mode == "self-check" && args.len() == 1 {
        let runtime = builder
            .enable_time()
            .start_paused(true)
            .build()
            .map_err(|_| "Cannot start replay.")?;
        runtime.block_on(checks::check())?;
        eprintln!("Match bench checks passed.");
        return Ok(());
    }
    if mode == "replay" && args.len() == 3 {
        let tapes: Vec<Tape> = read(&args[1])?;
        if tapes.is_empty() {
            return Err("Empty cassette.".into());
        }
        let runtime = builder
            .enable_time()
            .start_paused(true)
            .build()
            .map_err(|_| "Cannot start replay.")?;
        let report = runtime.block_on(compare(&tapes));
        return report.save(&args[2]);
    }
    let live = mode == "live";
    let required = if live { 4 } else { 3 };
    if (!live && mode != "record") || args.len() < required || (args.len() - required) % 2 != 0 {
        return Err(USAGE.into());
    }
    let mut gap = 3000u64;
    let mut dollars = 0.;
    let mut reserve = 0.01;
    for pair in args[required..].chunks_exact(2) {
        match pair[0].as_str() {
            "--gap-ms" => gap = pair[1].parse().map_err(|_| USAGE)?,
            "--budget-usd" => dollars = pair[1].parse().map_err(|_| USAGE)?,
            "--reserve-usd" => reserve = pair[1].parse().map_err(|_| USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let songs: Vec<Song> = read(&args[1])?;
    if songs.is_empty() {
        return Err("Empty song list.".into());
    }
    let mut variants = vec![Options::default()];
    if live {
        let report: Report = read(&args[2])?;
        if report.order != songs.iter().map(Song::identity).collect::<Vec<_>>() {
            return Err("Song list differs from replay.".into());
        }
        variants.extend(report.finalists);
        if !(3..=4).contains(&variants.len()) {
            return Err("Need two or three complete challengers.".into());
        }
    }
    let budget = Budget::new(dollars, reserve)?;
    eprintln!("Online runs send song details to providers. AI requests send song and upload details and may cost money.");
    let sandbox = tempfile::Builder::new()
        .prefix("match-bench-cache-")
        .tempdir()
        .map_err(|_| "Cannot create temporary profile.")?;
    // Set once before starting any runtime or credential worker.
    for name in ["XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"] {
        std::env::set_var(name, sandbox.path());
    }
    let mut tapes = vec![];
    let mut results = vec![Vec::new(); variants.len()];
    for (i, song) in songs.iter().enumerate() {
        for offset in 0..variants.len() {
            if i + offset != 0 {
                std::thread::sleep(Duration::from_millis(gap))
            }
            let index = (offset + i) % variants.len();
            let io = Online::new(song, budget.clone())?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "Cannot start measurement.")?;
            let tape = runtime.block_on(async {
                tokio::select! {biased;
                    _=budget.halt.notified()=>Tape::default(),
                    tape=measure(io,variants[index],!live)=>tape,
                }
            });
            if budget.stopped.load(Ordering::SeqCst) {
                return Err("Stopped on a rate limit or bot check.".into());
            }
            results[index].push(tape.observed.clone());
            if !live {
                tapes.push(tape)
            }
        }
    }
    if live {
        let rows = variants
            .into_iter()
            .enumerate()
            .map(|(i, o)| Summary::new(o, "live", &results[i], &results[0]))
            .collect();
        Report {
            rows,
            order: songs.iter().map(Song::identity).collect(),
            finalists: vec![],
            drift: vec![],
        }
        .save(&args[3])
    } else {
        write(&args[2], &serde_json::to_vec(&tapes).unwrap())
    }
}

#[cfg(test)]
mod tests;
