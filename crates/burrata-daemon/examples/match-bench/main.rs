use burrata_providers::playback_sources::ai_match::match_lab::*;
use futures_util::FutureExt;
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
    std::panic::set_hook(Box::new(|_| eprintln!("Benchmark trial failed.")));
    if let Err(error) = execute(std::env::args().skip(1).collect()) {
        eprintln!("{error}");
        std::process::exit(1)
    }
}
const USAGE:&str="Use self-check, record SONGS TAPE [--fill-missing-ai], replay TAPE PREFIX [--review FILE], or live SONGS REPORT PREFIX [--review FILE]. Online options are --gap-ms N --budget-usd N --reserve-usd N. Data directories cannot be supplied.";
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
async fn guarded<T>(work: impl std::future::Future<Output = T>) -> std::thread::Result<T> {
    std::panic::AssertUnwindSafe(work).catch_unwind().await
}
fn failed_run() -> Run {
    Run {
        failed: true,
        ..Default::default()
    }
}
fn failed_tape(song: u64) -> Tape {
    Tape {
        song,
        observed: failed_run(),
        ..Default::default()
    }
}
fn entries<T: serde::de::DeserializeOwned>(path: &str) -> Result<Vec<Option<T>>, String> {
    let rows: Vec<serde_json::Value> = read(path)?;
    Ok(rows
        .into_iter()
        .map(|v| serde_json::from_value(v).ok())
        .collect())
}
fn comparison(tapes: &[Tape]) -> Result<Report, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .map_err(|_| "Cannot start replay.")?;
    Ok(runtime.block_on(compare(tapes)))
}
fn missing_questions(report: &Report, tapes: &[Tape]) -> Vec<BTreeSet<Key>> {
    let mut pending = vec![BTreeSet::new(); tapes.len()];
    for row in &report.rows {
        for (number, keys) in &row.missing {
            let i = *number - 1;
            for key in keys {
                if matches!(key, Key::Ask(..))
                    && !tapes[i].observed.failed
                    && !tapes[i].samples.iter().any(|s| s.key == *key)
                {
                    pending[i].insert(key.clone());
                }
            }
        }
    }
    pending
}
fn execute(mut args: Vec<String>) -> Result<(), String> {
    let fill = args.first().is_some_and(|s| s == "record")
        && args.iter().skip(3).any(|s| s == "--fill-missing-ai");
    if fill {
        args.retain(|s| s != "--fill-missing-ai");
    }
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
    let mut review: Vec<Review> = vec![];
    if mode == "replay" {
        match args.len() {
            3 => (),
            5 if args[3] == "--review" => review = read(&args[4])?,
            _ => return Err(USAGE.into()),
        }
        let mut tapes: Vec<_> = entries::<Tape>(&args[1])?
            .into_iter()
            .map(|t| t.unwrap_or_else(|| failed_tape(0)))
            .collect();
        if tapes.is_empty() {
            return Err("Empty cassette.".into());
        }
        for tape in &mut tapes {
            apply_review(tape, &review);
        }
        return comparison(&tapes)?.save(&args[2]);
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
            "--review" if live => review = read(&pair[1])?,
            "--gap-ms" => gap = pair[1].parse().map_err(|_| USAGE)?,
            "--budget-usd" => dollars = pair[1].parse().map_err(|_| USAGE)?,
            "--reserve-usd" => reserve = pair[1].parse().map_err(|_| USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let songs = entries::<Song>(&args[1])?;
    let order: Vec<_> = songs
        .iter()
        .map(|s| s.as_ref().map_or(0, Song::identity))
        .collect();
    if songs.is_empty() {
        return Err("Empty song list.".into());
    }
    let budget = Budget::new(dollars, reserve)?;
    let mut variants = vec![Options::default()];
    if live {
        let report: Report = read(&args[2])?;
        if report.order != order {
            return Err("Song list differs from replay.".into());
        }
        budget.load_answers(report.answers);
        variants.extend(report.finalists);
        if !(3..=4).contains(&variants.len()) {
            return Err("Need two or three complete challengers.".into());
        }
    }
    eprintln!("Online runs send song details to providers. AI requests send song and upload details and may cost money.");
    let sandbox = tempfile::Builder::new()
        .prefix("match-bench-cache-")
        .tempdir()
        .map_err(|_| "Cannot create temporary profile.")?;
    // Set once before starting any runtime or credential worker.
    for name in ["XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"] {
        std::env::set_var(name, sandbox.path());
    }
    let mut pools = vec![];
    let mut tapes = vec![];
    let mut results = vec![Vec::new(); variants.len()];
    for (i, song) in songs.iter().enumerate() {
        for offset in 0..variants.len() {
            if i + offset != 0 {
                std::thread::sleep(Duration::from_millis(gap))
            }
            let index = (offset + i) % variants.len();
            let trial = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let io = Online::new(song.as_ref()?, budget.clone()).ok()?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()?;
                let tape = runtime.block_on(async {
                    tokio::select! {biased;
                        _=budget.halt.notified()=>Tape::default(),
                        tape=measure(io.clone(),variants[index],!live)=>tape,
                    }
                });
                Some((tape, fill.then(|| io.take_pool())))
            }));
            let (mut tape, pool) = trial
                .ok()
                .flatten()
                .unwrap_or_else(|| (failed_tape(order[i]), None));
            if fill {
                pools.push(pool);
            }
            if live {
                apply_review(&mut tape, &review);
            }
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
            order,
            answers: vec![],
            finalists: vec![],
            drift: vec![],
        }
        .save(&args[3])
    } else {
        if fill && tapes.iter().any(|t| t.ai) {
            let runtime = builder
                .enable_all()
                .build()
                .map_err(|_| "Cannot start measurement.")?;
            loop {
                let pending = missing_questions(&comparison(&tapes)?, &tapes);
                if pending.iter().all(BTreeSet::is_empty) {
                    break;
                }
                for (i, keys) in pending.into_iter().enumerate() {
                    if keys.is_empty() {
                        continue;
                    }
                    std::thread::sleep(Duration::from_millis(gap));
                    let result = runtime.block_on(guarded(async {
                        let io = Online::new(songs[i].as_ref()?, budget.clone()).ok()?;
                        io.restore_pool(pools[i].take()?);
                        tokio::select! {biased;
                            _=budget.halt.notified()=>None,
                            _=fill_missing(io.clone(),&mut tapes[i],keys)=>Some(io.take_pool()),
                        }
                    }));
                    if budget.stopped.load(Ordering::SeqCst) {
                        return Err("Stopped on a rate limit or bot check.".into());
                    }
                    pools[i] = result.ok().flatten();
                    if pools[i].is_none() {
                        tapes[i].observed.failed = true;
                    }
                }
            }
        }
        write(&args[2], &serde_json::to_vec(&tapes).unwrap())
    }
}

#[cfg(test)]
mod tests;
