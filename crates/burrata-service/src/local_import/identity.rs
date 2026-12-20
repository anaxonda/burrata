//! Compute the registration digest and tag-independent audio identity in one pass.
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Cursor, Read},
    path::Path,
    sync::{Arc, Mutex},
};
use symphonia::core::{
    codecs::CODEC_TYPE_NULL,
    errors::Error,
    io::{MediaSource, MediaSourceStream, ReadOnlySource},
    probe::Hint,
};

struct HashingReader(Arc<Mutex<(File, Sha256)>>);

impl Read for HashingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut state = self.0.lock().unwrap();
        let n = state.0.read(buf)?;
        state.1.update(&buf[..n]);
        Ok(n)
    }
}

pub(super) fn hashes(path: &Path) -> io::Result<(String, Option<String>)> {
    hashes_with_buffer_limit(path, 64 * 1024 * 1024)
}

/// Keep automatic reads bounded even for growing files and SAF descriptors
/// with unreliable metadata. None means deferred, never negative evidence.
pub(super) fn backfill_hashes(
    path: &Path,
    remaining: &mut usize,
    busy: &impl Fn() -> bool,
) -> io::Result<Option<(String, Option<String>)>> {
    let mut file = burrata_core::local_source::open(path)?;
    if file.metadata()?.len() >= *remaining as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    let mut buf = [0; 65536];
    loop {
        if *remaining == 0 || busy() {
            return Ok(None);
        }
        let n = file.read(&mut buf[..(*remaining).min(65536)])?;
        if n == 0 {
            break;
        }
        *remaining -= n;
        bytes.extend_from_slice(&buf[..n]);
    }
    let mut hint = Hint::new();
    hint.with_extension(
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default(),
    );
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if busy() {
        return Ok(None);
    }
    Ok(Some((
        digest,
        audio_hash(&hint, Box::new(Cursor::new(bytes))),
    )))
}

#[test]
fn backfill_byte_ceiling_and_foreground_yield() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.wav");
    std::fs::write(&path, vec![0; 100000]).unwrap();
    let mut budget = 90000;
    assert!(backfill_hashes(&path, &mut budget, &|| false)
        .unwrap()
        .is_none());
    assert_eq!(budget, 90000);
    budget = 120000;
    let calls = std::cell::Cell::new(0);
    assert!(backfill_hashes(&path, &mut budget, &|| {
        calls.set(calls.get() + 1);
        calls.get() > 1
    })
    .unwrap()
    .is_none());
    assert_eq!(budget, 120000 - 65536);
}

fn hashes_with_buffer_limit(path: &Path, limit: u64) -> io::Result<(String, Option<String>)> {
    let file = burrata_core::local_source::open(path)?;
    let mut hint = Hint::new();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    hint.with_extension(ext);
    // MP4 can put its sample table after the audio. Allow seeking in memory
    // for ordinary M4As. Larger files must demux sequentially or fail closed.
    if ext.eq_ignore_ascii_case("m4a") && file.metadata()?.len() <= limit {
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::other("File grew during import"));
        }
        let hash = format!("{:x}", Sha256::digest(&bytes));
        return Ok((hash, audio_hash(&hint, Box::new(Cursor::new(bytes)))));
    }
    let state = Arc::new(Mutex::new((file, Sha256::new())));
    let source = ReadOnlySource::new(HashingReader(state.clone()));
    let audio = audio_hash(&hint, Box::new(source));
    // The demuxer may stop before trailing tags or reject the format.
    let (mut file, mut digest) = Arc::into_inner(state).unwrap().into_inner().unwrap();
    io::copy(&mut file, &mut digest)?;
    Ok((format!("{:x}", digest.finalize()), audio))
}

fn audio_hash(hint: &Hint, source: Box<dyn MediaSource>) -> Option<String> {
    let stream = MediaSourceStream::new(source, Default::default());
    let mut reader = symphonia::default::get_probe()
        .format(hint, stream, &Default::default(), &Default::default())
        .ok()?
        .format;
    let [track] = reader.tracks() else {
        return None;
    };
    let id = track.id;
    let params = &track.codec_params;
    if params.codec == CODEC_TYPE_NULL {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(format!(
        "v1:{}:{:?}:{:?}:",
        params.codec, params.sample_rate, params.channels
    ));
    let mut bytes = 0u64;
    loop {
        match reader.next_packet() {
            Ok(packet) if packet.track_id() == id => {
                bytes += packet.data.len() as u64;
                digest.update(&packet.data);
            }
            Err(Error::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            _ => return None,
        }
    }
    (bytes > 0).then(|| format!("{:x}", digest.finalize()))
}
