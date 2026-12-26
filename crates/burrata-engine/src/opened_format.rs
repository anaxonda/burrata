//! The format of the audio a decoder really opened, as opposed to what a source said about it.
//!
//! Rodio does not expose the demuxer's codec parameters, so the native path reads them from the
//! container bytes the decoder itself fetched while it opened the stream ([`HeadReader`]): nothing
//! is requested or decoded twice. The FFmpeg path reads FFmpeg's own description of its input
//! ([`FfmpegLog`]).

use burrata_core::audio_format_rank::CodecFamily;
use serde_json::{json, Value};
use std::{
    io::{Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};

/// Tag matched by the UI: shown as an approximate bitrate.
const AVERAGE: &str = "format_average";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenedFormat {
    pub codec: String,
    /// Only for lossless formats; lossy codecs have no bit depth.
    pub bit_depth: Option<u32>,
    /// FFmpeg only: the native decoder reports these itself.
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub bitrate_kbps: Option<f64>,
    pub bitrate_is_average: bool,
}

impl OpenedFormat {
    fn new(codec: &str) -> Self {
        Self {
            codec: codec.into(),
            ..Self::default()
        }
    }
    fn with_depth(codec: &str, depth: u32) -> Self {
        Self {
            bit_depth: (1..=64).contains(&depth).then_some(depth),
            ..Self::new(codec)
        }
    }
    fn average(mut self, kbps: Option<f64>) -> Self {
        self.bitrate_kbps = kbps.filter(|v| v.is_finite() && *v >= 1.0 && *v < 100_000.0);
        self.bitrate_is_average = self.bitrate_kbps.is_some();
        self
    }
    pub fn lossless(&self) -> bool {
        is_lossless(&self.codec)
    }
    /// Certainly lossy, by the names the parsers here and FFmpeg use. An unknown codec is not, nor is one
    /// with a lossless variant under the same name (DTS).
    pub(crate) fn lossy(&self) -> bool {
        matches!(
            CodecFamily::from_codec(&self.codec),
            CodecFamily::Opus | CodecFamily::Vorbis | CodecFamily::Aac | CodecFamily::Mp3
        ) || matches!(
            self.codec.as_str(),
            "mp1"
                | "mp2"
                | "aac_latm"
                | "ac3"
                | "eac3"
                | "ac4"
                | "adpcm"
                | "alaw"
                | "mulaw"
                | "wmav1"
                | "wmav2"
                | "wmapro"
                | "wmavoice"
                | "musepack7"
                | "musepack8"
                | "speex"
                | "atrac1"
                | "atrac3"
                | "atrac3p"
                | "amr_nb"
                | "amr_wb"
                | "cook"
        )
    }
}

/// Playbacks that may only start when the decoder finds a lossless format ("Skip lower quality"),
/// by generation: the current song and the prepared next one.
#[derive(Default)]
pub(crate) struct LosslessOnly(Mutex<Vec<u64>>);

impl LosslessOnly {
    pub(crate) fn set(&self, generation: u64, required: bool) {
        let mut generations = self.0.lock().unwrap_or_else(|e| e.into_inner());
        generations.retain(|other| *other != generation);
        if required {
            if generations.len() >= 4 {
                generations.remove(0);
            }
            generations.push(generation);
        }
    }
    pub(crate) fn applies(&self, generation: u64) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&generation)
    }
}

/// The source says it is lossless.
pub(crate) fn promised_lossless(quality: &Value) -> bool {
    quality["lossless"].as_bool() == Some(true)
        || quality["codec"]
            .as_str()
            .is_some_and(|codec| CodecFamily::from_codec(codec) == CodecFamily::Lossless)
        || quality["quality"]
            .as_str()
            .is_some_and(|value| value.to_ascii_lowercase().contains("lossless"))
}

fn is_lossless(codec: &str) -> bool {
    matches!(
        codec,
        "flac" | "alac" | "pcm" | "ape" | "wv" | "tta" | "truehd" | "mlp"
    )
}

fn same_codec(claimed: &str, opened: &str) -> bool {
    let claimed = claimed.trim().to_ascii_lowercase();
    if claimed == opened {
        return true;
    }
    match CodecFamily::from_codec(opened) {
        CodecFamily::Other => false,
        CodecFamily::Lossless => {
            opened == "pcm"
                && ["pcm", "wav", "aiff"]
                    .iter()
                    .any(|p| claimed.starts_with(p))
        }
        family => CodecFamily::from_codec(&claimed) == family,
    }
}

/// Replace a source's claims in the player's `quality` with what was opened. A claim stays only
/// where the decoder could not tell. `sample_rate`/`channels` are the decoder's own values;
/// FFmpeg converts to the output device's, so there they say nothing about the source.
pub(crate) fn apply(
    quality: &mut Value,
    opened: Option<&OpenedFormat>,
    converted_by_ffmpeg: bool,
    sample_rate: u32,
    channels: u16,
) {
    if !quality.is_object() {
        *quality = json!({});
    }
    let (rate, count) = if converted_by_ffmpeg {
        (
            opened
                .and_then(|format| format.sample_rate)
                .map(u64::from)
                .or_else(|| quality["sampleRateHz"].as_u64()),
            opened.and_then(|format| format.channels),
        )
    } else {
        (Some(u64::from(sample_rate)), Some(channels))
    };
    if let Some(rate) = rate {
        quality["sampleRate"] = json!(rate);
    }
    if let Some(count) = count {
        quality["channels"] = json!(count);
    }
    let Some(opened) = opened else { return };

    let lossless = opened.lossless();
    let claimed_codec = quality["codec"].as_str().map(str::to_owned);
    let promised_lossless = promised_lossless(quality);
    // The source's spelling of the same codec (`mp4a.40.2`) is kept: other code compares it.
    let confirmed = claimed_codec
        .as_deref()
        .is_some_and(|codec| same_codec(codec, &opened.codec));
    if !confirmed {
        quality["codec"] = json!(opened.codec);
        if claimed_codec.is_some() {
            // These described the other format.
            for key in ["bitrateKbps", "bitrateOrigin", "bitDepth"] {
                quality.as_object_mut().unwrap().remove(key);
            }
        }
    }
    quality["lossless"] = json!(lossless);
    if let Some(depth) = opened.bit_depth {
        quality["bitDepth"] = json!(depth);
    } else if !lossless {
        quality.as_object_mut().unwrap().remove("bitDepth");
    }
    if let Some(kbps) = opened.bitrate_kbps {
        if !opened.bitrate_is_average {
            quality["bitrateKbps"] = json!(kbps);
            quality.as_object_mut().unwrap().remove("bitrateOrigin");
        } else if !quality["bitrateKbps"].as_f64().is_some_and(|v| v > 0.0) {
            quality["bitrateKbps"] = json!(kbps);
            quality["bitrateOrigin"] = json!(AVERAGE);
        }
    }
    if promised_lossless && !lossless {
        let note = burrata_core::audio_quality::current_target().downgrade_note(
            &opened.codec,
            false,
            quality["bitrateKbps"].as_f64(),
        );
        quality["qualityNote"] = json!(note);
    }
}

// ------------------------------------------------------------------ native: container bytes

/// Bytes kept while the decoder opens. Headers are far smaller; embedded artwork is not needed.
const HEAD_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
struct Head {
    segments: Vec<(u64, Vec<u8>)>,
    kept: usize,
    /// First byte after leading ID3v2 tags (which may hold megabytes of artwork).
    start: u64,
    done: bool,
}

impl Head {
    fn record(&mut self, mut offset: u64, mut bytes: &[u8]) {
        if offset < self.start {
            let skip = (self.start - offset).min(bytes.len() as u64) as usize;
            offset += skip as u64;
            bytes = &bytes[skip..];
        }
        if offset == self.start && bytes.len() >= 10 && bytes.starts_with(b"ID3") {
            let size = bytes[6..10]
                .iter()
                .fold(0u64, |size, byte| size << 7 | u64::from(byte & 0x7f));
            let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };
            self.start += 10 + size + footer;
            return self.record(offset, bytes);
        }
        let bytes = &bytes[..bytes.len().min(HEAD_LIMIT - self.kept)];
        let end = offset + bytes.len() as u64;
        if bytes.is_empty()
            || self
                .segments
                .iter()
                .any(|(at, held)| *at <= offset && end <= at + held.len() as u64)
        {
            return;
        }
        self.kept += bytes.len();
        match self.segments.last_mut() {
            Some((at, held)) if *at + held.len() as u64 == offset => held.extend_from_slice(bytes),
            _ => self.segments.push((offset, bytes.to_vec())),
        }
    }

    /// `len` bytes at `offset`, when all of them were read.
    fn get(&self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let mut found = Vec::with_capacity(len.min(HEAD_LIMIT));
        while found.len() < len {
            let at = offset.checked_add(found.len() as u64)?;
            let (start, held) = self
                .segments
                .iter()
                .find(|(start, held)| *start <= at && at < start + held.len() as u64)?;
            let from = (at - start) as usize;
            let take = (len - found.len()).min(held.len() - from);
            found.extend_from_slice(&held[from..from + take]);
        }
        Some(found)
    }
    fn be32(&self, offset: u64) -> Option<u64> {
        Some(be(&self.get(offset, 4)?))
    }
}

/// Keeps the first bytes the decoder reads, wherever it reads them, until [`HeadHandle::finish`].
pub(crate) struct HeadReader<R> {
    inner: R,
    position: u64,
    head: Option<HeadHandle>,
}

#[derive(Clone, Default)]
pub(crate) struct HeadHandle(Arc<Mutex<Head>>);

impl<R> HeadReader<R> {
    pub(crate) fn new(inner: R) -> (Self, HeadHandle) {
        let handle = HeadHandle::default();
        let reader = Self {
            inner,
            position: 0,
            head: Some(handle.clone()),
        };
        (reader, handle)
    }
}

impl<R: Read> Read for HeadReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
        let mut finished = false;
        if let Some(handle) = &self.head {
            let mut head = handle.0.lock().unwrap_or_else(|e| e.into_inner());
            finished = head.done;
            if !finished {
                head.record(self.position, &buffer[..count]);
            }
        }
        if finished {
            self.head = None;
        }
        self.position += count as u64;
        Ok(count)
    }
}
impl<R: Seek> Seek for HeadReader<R> {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        self.position = self.inner.seek(from)?;
        Ok(self.position)
    }
}

impl HeadHandle {
    /// Stop recording, free the bytes and say what they describe.
    pub(crate) fn finish(
        &self,
        byte_len: Option<u64>,
        duration: Option<f64>,
    ) -> Option<OpenedFormat> {
        let head = std::mem::replace(
            &mut *self.0.lock().unwrap_or_else(|e| e.into_inner()),
            Head {
                done: true,
                ..Head::default()
            },
        );
        identify(&head, byte_len, duration)
    }
}

fn be(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .take(8)
        .fold(0, |value, byte| value << 8 | u64::from(*byte))
}

fn identify(head: &Head, byte_len: Option<u64>, duration: Option<f64>) -> Option<OpenedFormat> {
    let start = head.start;
    let magic = head.get(start, 12)?;
    match &magic[..4] {
        b"fLaC" => return flac_streaminfo(&head.get(start + 8, 18)?),
        b"OggS" => return ogg(head, start),
        b"RIFF" | b"RF64" if &magic[8..12] == b"WAVE" => return wav(head, start),
        b"FORM" if &magic[8..11] == b"AIF" => return aiff(head, start, magic[11] == b'C'),
        b"caff" => return caf(&head.get(start + 20, 32)?),
        [0x1a, 0x45, 0xdf, 0xa3] => return matroska(head, start),
        _ => {}
    }
    if matches!(
        &magic[4..8],
        b"ftyp" | b"moov" | b"free" | b"skip" | b"wide" | b"mdat" | b"styp"
    ) {
        return mp4(head, start);
    }
    let average = byte_len
        .and_then(|total| total.checked_sub(start))
        .zip(duration.filter(|seconds| *seconds > 0.0))
        .map(|(bytes, seconds)| bytes as f64 * 8.0 / seconds / 1000.0);
    mpeg_or_adts(head, start, average)
}

fn flac_streaminfo(info: &[u8]) -> Option<OpenedFormat> {
    let depth = (u32::from(info.get(12)? & 1) << 4 | u32::from(info.get(13)? >> 4)) + 1;
    Some(OpenedFormat::with_depth("flac", depth))
}

fn ogg(head: &Head, start: u64) -> Option<OpenedFormat> {
    let segments = u64::from(head.get(start + 26, 1)?[0]);
    let payload = start + 27 + segments;
    let id = head.get(payload, 8)?;
    if id == *b"OpusHead" {
        Some(OpenedFormat::new("opus"))
    } else if id[..7] == *b"\x01vorbis" {
        Some(OpenedFormat::new("vorbis"))
    } else if id[..5] == *b"\x7fFLAC" {
        flac_streaminfo(&head.get(payload + 17, 18)?)
    } else {
        None
    }
}

fn wav(head: &Head, start: u64) -> Option<OpenedFormat> {
    let mut at = start + 12;
    for _ in 0..64 {
        let chunk = head.get(at, 8)?;
        let size = u64::from(u32::from_le_bytes(chunk[4..8].try_into().unwrap()));
        if &chunk[..4] == b"fmt " {
            let fmt = head.get(at + 8, size.clamp(16, 40) as usize)?;
            let word = |i: usize| fmt.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
            let mut tag = word(0)?;
            let mut depth = u32::from(word(14)?);
            if tag == 0xfffe {
                tag = word(24)?;
                depth = word(18)
                    .map(u32::from)
                    .filter(|bits| *bits > 0)
                    .unwrap_or(depth);
            }
            return match tag {
                1 | 3 => Some(OpenedFormat::with_depth("pcm", depth)),
                2 | 0x11 => Some(OpenedFormat::new("adpcm")),
                6 => Some(OpenedFormat::new("alaw")),
                7 => Some(OpenedFormat::new("mulaw")),
                0x55 => Some(OpenedFormat::new("mp3")),
                _ => None,
            };
        }
        at += 8 + size + (size & 1);
    }
    None
}

fn aiff(head: &Head, start: u64, compressed: bool) -> Option<OpenedFormat> {
    let mut at = start + 12;
    for _ in 0..64 {
        let size = head.be32(at + 4)?;
        if head.get(at, 4)? == b"COMM" {
            let depth = be(&head.get(at + 14, 2)?) as u32;
            let pcm = !compressed
                || matches!(
                    &head.get(at + 26, 4)?[..],
                    b"NONE" | b"sowt" | b"twos" | b"fl32" | b"FL32" | b"fl64" | b"FL64"
                );
            return pcm.then(|| OpenedFormat::with_depth("pcm", depth));
        }
        at += 8 + size + (size & 1);
    }
    None
}

fn caf(desc: &[u8]) -> Option<OpenedFormat> {
    match &desc[8..12] {
        b"lpcm" => Some(OpenedFormat::with_depth("pcm", be(&desc[28..32]) as u32)),
        b"alac" => Some(match be(&desc[12..16]) {
            1 => OpenedFormat::with_depth("alac", 16),
            2 => OpenedFormat::with_depth("alac", 20),
            3 => OpenedFormat::with_depth("alac", 24),
            4 => OpenedFormat::with_depth("alac", 32),
            _ => OpenedFormat::new("alac"),
        }),
        b"aac " => Some(OpenedFormat::new("aac")),
        _ => None,
    }
}

/// First child box of `kind` in `[at, end)`: its body and end.
fn child(head: &Head, at: u64, end: u64, kind: &[u8; 4]) -> Option<(u64, u64)> {
    boxes(head, at, end)
        .find(|(name, _, _)| name == kind)
        .map(|(_, body, end)| (body, end))
}

fn boxes<'a>(
    head: &'a Head,
    mut at: u64,
    end: u64,
) -> impl Iterator<Item = ([u8; 4], u64, u64)> + 'a {
    std::iter::from_fn(move || {
        if at.checked_add(8)? > end {
            return None;
        }
        let header = head.get(at, 8)?;
        let (size, body) = match be(&header[..4]) {
            0 => (end - at, at + 8),
            1 => (be(&head.get(at + 8, 8)?), at + 16),
            size => (size, at + 8),
        };
        let next = at.checked_add(size)?;
        if next < body {
            return None;
        }
        at = next;
        Some((header[4..8].try_into().unwrap(), body, next.min(end)))
    })
    .take(4096)
}

fn mp4(head: &Head, start: u64) -> Option<OpenedFormat> {
    let (moov, end) = child(head, start, u64::MAX, b"moov")?;
    boxes(head, moov, end)
        .filter(|(name, _, _)| name == b"trak")
        .find_map(|(_, body, end)| {
            let (body, end) = child(head, body, end, b"mdia")?;
            let (handler, _) = child(head, body, end, b"hdlr")?;
            if head.get(handler + 8, 4)? != b"soun" {
                return None;
            }
            let (body, end) = child(head, body, end, b"minf")?;
            let (body, end) = child(head, body, end, b"stbl")?;
            let (table, end) = child(head, body, end, b"stsd")?;
            let (kind, body, end) = boxes(head, table + 8, end).next()?;
            sample_entry(head, &kind, body, end)
        })
}

fn sample_entry(head: &Head, kind: &[u8; 4], body: u64, end: u64) -> Option<OpenedFormat> {
    let entry = head.get(body, 28)?;
    let extra = match be(&entry[8..10]) {
        1 => 16,
        2 => 36,
        _ => 0,
    };
    let depth = be(&entry[18..20]) as u32;
    let children = body + 28 + extra;
    match kind {
        b"fLaC" => flac_streaminfo(&head.get(child(head, children, end, b"dfLa")?.0 + 8, 18)?),
        b"alac" => {
            let config = child(head, children, end, b"alac")
                .and_then(|(at, _)| head.get(at, 10))
                .map(|config| u32::from(config[9]));
            Some(OpenedFormat::with_depth("alac", config.unwrap_or(depth)))
        }
        b"Opus" => Some(OpenedFormat::new("opus")),
        b".mp3" => Some(OpenedFormat::new("mp3")),
        b"ac-3" => Some(OpenedFormat::new("ac3")),
        b"ec-3" => Some(OpenedFormat::new("eac3")),
        b"sowt" | b"twos" => Some(OpenedFormat::with_depth("pcm", depth)),
        b"in24" => Some(OpenedFormat::with_depth("pcm", 24)),
        b"in32" => Some(OpenedFormat::with_depth("pcm", 32)),
        b"mp4a" => {
            // QuickTime files nest the descriptor in `wave`.
            let (at, end) = child(head, children, end, b"esds").or_else(|| {
                let (at, end) = child(head, children, end, b"wave")?;
                child(head, at, end, b"esds")
            })?;
            esds(&head.get(at + 4, end.checked_sub(at + 4)?.min(256) as usize)?)
        }
        _ => None,
    }
}

fn esds(bytes: &[u8]) -> Option<OpenedFormat> {
    fn open(bytes: &[u8], tag: u8) -> Option<&[u8]> {
        let mut rest = bytes.strip_prefix(&[tag])?;
        for _ in 0..4 {
            let (byte, tail) = rest.split_first()?;
            rest = tail;
            if byte & 0x80 == 0 {
                break;
            }
        }
        Some(rest)
    }
    let stream = open(bytes, 3)?;
    let flags = *stream.get(2)?;
    let mut skip = 3;
    if flags & 0x80 != 0 {
        skip += 2;
    }
    if flags & 0x40 != 0 {
        skip += 1 + usize::from(*stream.get(skip)?);
    }
    if flags & 0x20 != 0 {
        skip += 2;
    }
    let config = open(stream.get(skip..)?, 4)?;
    let codec = match config.first()? {
        0x40 | 0x66..=0x68 => "aac",
        0x69 | 0x6b => "mp3",
        _ => return None,
    };
    let kbps = config.get(9..13).map(|rate| be(rate) as f64 / 1000.0);
    Some(OpenedFormat::new(codec).average(kbps))
}

/// One EBML element: id, body and end (`None` for an unknown size).
fn element(head: &Head, at: u64) -> Option<(u64, u64, Option<u64>)> {
    let first = head.get(at, 1)?[0];
    let id_len = first.leading_zeros() as u64 + 1;
    if id_len > 4 {
        return None;
    }
    let id = be(&head.get(at, id_len as usize)?);
    let first = head.get(at + id_len, 1)?[0];
    let len = first.leading_zeros() as u64 + 1;
    if len > 8 {
        return None;
    }
    let mask = (1u64 << (7 * len)) - 1;
    let size = be(&head.get(at + id_len, len as usize)?) & mask;
    let body = at + id_len + len;
    let end = if size == mask {
        None
    } else {
        Some(body.checked_add(size)?)
    };
    Some((id, body, end))
}

fn elements<'a>(
    head: &'a Head,
    mut at: u64,
    end: u64,
) -> impl Iterator<Item = (u64, u64, u64)> + 'a {
    std::iter::from_fn(move || {
        if at >= end {
            return None;
        }
        let (id, body, next) = element(head, at)?;
        at = next.unwrap_or(end).min(end);
        Some((id, body, at))
    })
    .take(4096)
}

fn matroska(head: &Head, start: u64) -> Option<OpenedFormat> {
    let find = |at, end, id| {
        elements(head, at, end)
            .find(|(found, _, _)| *found == id)
            .map(|(_, body, end)| (body, end))
    };
    let bytes = |(body, end): (u64, u64)| head.get(body, (end - body).min(4096) as usize);
    let (body, end) = find(start, u64::MAX, 0x1853_8067)?;
    let (body, end) = find(body, end, 0x1654_ae6b)?;
    elements(head, body, end)
        .filter(|(id, _, _)| *id == 0xae)
        .find_map(|(_, body, end)| {
            if be(&bytes(find(body, end, 0x83)?)?) != 2 {
                return None;
            }
            let codec = bytes(find(body, end, 0x86)?)?;
            let codec = std::str::from_utf8(&codec).ok()?.trim_end_matches('\0');
            let depth = find(body, end, 0xe1)
                .and_then(|(body, end)| find(body, end, 0x6264))
                .and_then(bytes)
                .map(|bits| be(&bits) as u32);
            let lossless = |name| match depth {
                Some(depth) => OpenedFormat::with_depth(name, depth),
                None => OpenedFormat::new(name),
            };
            match codec {
                "A_OPUS" => Some(OpenedFormat::new("opus")),
                "A_VORBIS" => Some(OpenedFormat::new("vorbis")),
                "A_MPEG/L3" => Some(OpenedFormat::new("mp3")),
                "A_FLAC" => find(body, end, 0x63a2)
                    .and_then(bytes)
                    .and_then(|private| flac_streaminfo(private.strip_prefix(b"fLaC")?.get(4..)?))
                    .or_else(|| Some(lossless("flac"))),
                "A_ALAC" => Some(lossless("alac")),
                _ if codec.starts_with("A_AAC") => Some(OpenedFormat::new("aac")),
                _ if codec.starts_with("A_PCM/") => Some(lossless("pcm")),
                _ => None,
            }
        })
}

struct MpegFrame {
    codec: &'static str,
    len: u64,
    kbps: f64,
    /// Where a Xing/Info header would be, and the frame's length in seconds.
    xing: u64,
    seconds: f64,
}

fn mpeg_frame(header: &[u8]) -> Option<MpegFrame> {
    if header[0] != 0xff || header[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = header[1] >> 3 & 3; // 3: MPEG-1, 2: MPEG-2, 0: MPEG-2.5
    let layer = header[1] >> 1 & 3; // 1: III, 2: II, 3: I
    let rate_index = usize::from(header[2] >> 2 & 3);
    let bitrate_index = usize::from(header[2] >> 4);
    if version == 1 || layer == 0 || rate_index == 3 || !(1..15).contains(&bitrate_index) {
        return None;
    }
    let mpeg1 = version == 3;
    const V1_L1: [u32; 14] = [
        32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
    ];
    const V1_L2: [u32; 14] = [
        32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
    ];
    const V1_L3: [u32; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const V2_L1: [u32; 14] = [
        32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
    ];
    const V2_L23: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let table = match (mpeg1, layer) {
        (true, 3) => V1_L1,
        (true, 2) => V1_L2,
        (true, _) => V1_L3,
        (false, 3) => V2_L1,
        (false, _) => V2_L23,
    };
    let kbps = table[bitrate_index - 1];
    let rate = [44_100u32, 48_000, 32_000][rate_index]
        >> match version {
            3 => 0,
            2 => 1,
            _ => 2,
        };
    let padding = u32::from(header[2] >> 1 & 1);
    let samples = match (layer, mpeg1) {
        (3, _) => 384,
        (1, false) => 576,
        _ => 1152,
    };
    let len = if layer == 3 {
        (12_000 * kbps / rate + padding) * 4
    } else {
        samples / 8 * 1000 * kbps / rate + padding
    };
    let mono = header[3] >> 6 == 3;
    Some(MpegFrame {
        codec: match layer {
            3 => "mp1",
            2 => "mp2",
            _ => "mp3",
        },
        len: u64::from(len),
        kbps: f64::from(kbps),
        xing: match (mpeg1, mono) {
            (true, false) => 36,
            (false, true) => 13,
            _ => 21,
        },
        seconds: f64::from(samples) / f64::from(rate),
    })
}

fn adts_len(header: &[u8]) -> Option<u64> {
    let sync = header[0] == 0xff && header[1] & 0xf6 == 0xf0 && header[2] >> 2 & 15 < 13;
    let len =
        u64::from(header[3] & 3) << 11 | u64::from(header[4]) << 3 | u64::from(header[5] >> 5);
    (sync && len > 7).then_some(len)
}

fn mpeg_or_adts(head: &Head, start: u64, average: Option<f64>) -> Option<OpenedFormat> {
    // Junk before the first frame is allowed, but a frame counts only when a second follows it.
    (start..start + 4096).find_map(|at| {
        let header = head.get(at, 6)?;
        if let Some(len) = adts_len(&header) {
            adts_len(&head.get(at + len, 6)?)?;
            return Some(OpenedFormat::new("aac").average(average));
        }
        let frame = mpeg_frame(&header)?;
        mpeg_frame(&head.get(at + frame.len, 4)?)?;
        let format = OpenedFormat::new(frame.codec);
        let tag = head.get(at + frame.xing, 16)?;
        Some(match &tag[..4] {
            // LAME writes "Info" for constant bitrate.
            b"Info" => OpenedFormat {
                bitrate_kbps: Some(frame.kbps),
                ..format
            },
            b"Xing" if tag[7] & 3 == 3 => {
                let seconds = be(&tag[8..12]) as f64 * frame.seconds;
                format.average(Some(be(&tag[12..16]) as f64 * 8.0 / seconds / 1000.0))
            }
            _ => format.average(average),
        })
    })
}

// ------------------------------------------------------------------ FFmpeg: its own description

/// Splits FFmpeg's `-loglevel level+info` output: error lines go on as before (without the level
/// marker), everything else is only read for the format of the chosen input stream. Information
/// lines may hold the source URL or its tags, so they are never kept.
pub(crate) struct FfmpegLog {
    line: Vec<u8>,
    is_error: bool,
    /// The current line was already classified (it is longer than the buffer).
    continued: bool,
    inputs_done: bool,
    streams: Vec<(String, OpenedFormat)>,
    chosen: bool,
}

const LOG_LINE_LIMIT: usize = 8192;

impl Default for FfmpegLog {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            is_error: true,
            continued: false,
            inputs_done: false,
            streams: Vec::new(),
            chosen: false,
        }
    }
}

impl FfmpegLog {
    pub(crate) fn push(
        &mut self,
        bytes: &[u8],
        mut error: impl FnMut(&[u8]),
        mut opened: impl FnMut(OpenedFormat),
    ) {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            let complete = part.ends_with(b"\n");
            if complete || self.line.len() >= LOG_LINE_LIMIT {
                self.flush(complete, &mut error, &mut opened);
            }
        }
    }

    pub(crate) fn finish(&mut self, mut error: impl FnMut(&[u8])) {
        self.flush(true, &mut error, &mut |_| {});
    }

    fn flush(
        &mut self,
        complete: bool,
        error: &mut impl FnMut(&[u8]),
        opened: &mut impl FnMut(OpenedFormat),
    ) {
        let mut line = std::mem::take(&mut self.line);
        if !self.continued {
            // Lines without a marker belong to the message before them.
            if let Some((is_error, marker)) = level_marker(&line) {
                self.is_error = is_error;
                line.drain(marker);
            }
        }
        if self.is_error {
            error(&line);
        } else if !self.chosen && !self.continued {
            if let Some(format) = self.describe(&String::from_utf8_lossy(&line)) {
                self.chosen = true;
                opened(format);
            }
        }
        self.continued = !complete;
    }

    fn describe(&mut self, line: &str) -> Option<OpenedFormat> {
        let line = line.trim();
        if line == "Stream mapping:" || line.starts_with("Output #") {
            self.inputs_done = true;
            return None;
        }
        let rest = line.strip_prefix("Stream #0:")?;
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (id, rest) = rest.split_at(digits);
        if self.inputs_done {
            rest.trim_start().strip_prefix("-> #0:")?;
            let at = self.streams.iter().position(|(stream, _)| stream == id)?;
            return Some(self.streams.swap_remove(at).1);
        }
        if self.streams.len() < 64 {
            if let Some(format) = rest
                .split_once(": Audio: ")
                .and_then(|(_, facts)| ffmpeg_stream(facts))
            {
                self.streams.push((id.to_owned(), format));
            }
        }
        None
    }
}

/// `[name @ 0x..] [error] text`: whether that is an error, and where the marker is.
fn level_marker(line: &[u8]) -> Option<(bool, std::ops::Range<usize>)> {
    let mut at = 0;
    while line.get(at) == Some(&b'[') {
        let close = at + line[at..].windows(2).position(|pair| pair == b"] ")?;
        let is_error = match &line[at + 1..close] {
            b"panic" | b"fatal" | b"error" => true,
            b"warning" | b"info" | b"verbose" | b"debug" | b"trace" => false,
            _ => {
                at = close + 2;
                continue;
            }
        };
        return Some((is_error, at..close + 2));
    }
    None
}

/// `flac, 96000 Hz, stereo, s32 (24 bit), 128 kb/s (default)`
fn ffmpeg_stream(facts: &str) -> Option<OpenedFormat> {
    let mut parts = facts.split(", ");
    let name = parts.next()?.split_whitespace().next()?;
    let codec = match name {
        "pcm_alaw" => "alaw",
        "pcm_mulaw" => "mulaw",
        "wavpack" => "wv",
        _ if name.starts_with("pcm_") => "pcm",
        _ if name.starts_with("adpcm_") => "adpcm",
        "none" | "unknown" => return None,
        _ => name,
    };
    let mut format = OpenedFormat::new(codec);
    let mut after_rate = false;
    for part in parts {
        if let Some(rate) = part.strip_suffix(" Hz") {
            format.sample_rate = rate.parse().ok().filter(|rate| *rate > 0);
            after_rate = true;
        } else if std::mem::take(&mut after_rate) {
            format.channels = channel_count(part);
        } else if let Some((kbps, _)) = part.split_once(" kb/s") {
            if !format.lossless() {
                format = format.average(kbps.parse().ok());
            }
        } else if format.lossless() && format.bit_depth.is_none() {
            format.bit_depth = match part.split_once(" (") {
                Some((_, raw)) if raw.contains(" bit)") => {
                    raw.split(' ').next().and_then(|bits| bits.parse().ok())
                }
                _ => match part.split_whitespace().next() {
                    Some("u8" | "u8p") => Some(8),
                    Some("s16" | "s16p") => Some(16),
                    // Compressed formats decode to 32 bits whatever they hold.
                    Some("s32" | "s32p" | "flt" | "fltp") if codec == "pcm" => Some(32),
                    Some("dbl" | "dblp") if codec == "pcm" => Some(64),
                    _ => None,
                },
            };
        }
    }
    Some(format)
}

fn channel_count(layout: &str) -> Option<u16> {
    let layout = layout.trim();
    let name = layout.split(['(', ' ']).next()?;
    match name {
        "mono" => return Some(1),
        "stereo" | "downmix" | "binaural" => return Some(2),
        "quad" => return Some(4),
        "hexagonal" => return Some(6),
        "octagonal" => return Some(8),
        _ => {}
    }
    if layout.ends_with(" channels") {
        return name.parse().ok().filter(|count| *count > 0);
    }
    // "5.1" and "7.1.4" count speakers and subwoofers.
    name.split('.')
        .map(|part| part.parse::<u16>().ok())
        .sum::<Option<u16>>()
        .filter(|count| *count > 0 && name.contains('.'))
}
