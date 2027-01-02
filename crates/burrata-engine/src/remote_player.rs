//! Native playback of a remote daemon's audio (step U5).
//!
//! A desktop app in "remote mode" keeps its queue on the client (as the web
//! player does) but plays through this engine, so output, gapless hand-over and
//! device handling are the native ones. The sources are `http://127.0.0.1`
//! URLs served by `burrata_remote::proxy::AudioProxy`, which forwards to the
//! daemon over the pinned connection; this module only knows "a URL, plus what
//! the HEAD probe learned about it".
use crate::native_output::{NativeOutput, OutputCommand, OutputEvent};
use burrata_core::audio_source::{AudioSource, AudioSourceDecodePolicy, AudioSourceDecoderHint};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

/// Loopback URLs under this prefix are the remote audio proxy.
pub const PROXY_PATH_PREFIX: &str = "/remote-audio/";
const STARTUP_BUDGET: Duration = Duration::from_secs(30);

/// A URL and what is known about it before decoding starts.
#[derive(Debug, Clone, Default)]
pub struct RemoteSource {
    pub url: String,
    /// `Content-Type` of the stream, without parameters.
    pub mime_type: Option<String>,
    pub duration_seconds: Option<f64>,
    pub content_length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RemoteAudioEvent {
    #[serde(rename_all = "camelCase")]
    Started {
        generation: u64,
        duration: Option<f64>,
    },
    Position {
        generation: u64,
        seconds: f64,
    },
    Buffering {
        generation: u64,
    },
    Ended {
        generation: u64,
    },
    Failed {
        generation: u64,
        message: String,
    },
    /// The preloaded generation took over without a gap.
    Gapless {
        from: u64,
        to: u64,
    },
}

pub struct RemotePlayer {
    output: Arc<NativeOutput>,
    generation: AtomicU64,
    ffmpeg: PathBuf,
}

fn audio_source(source: &RemoteSource, ffmpeg: &PathBuf) -> AudioSource {
    let hint = (source.mime_type.is_some() || source.duration_seconds.is_some()).then(|| {
        let mime = source.mime_type.clone();
        AudioSourceDecoderHint {
            codec: match mime.as_deref() {
                Some("audio/webm") | Some("audio/ogg") => Some("opus".into()),
                Some("audio/mp4") => Some("aac".into()),
                _ => None,
            },
            mime_type: mime,
            duration_seconds: source.duration_seconds,
            content_length: source.content_length,
            has_video: false,
            decode_policy: AudioSourceDecodePolicy::Automatic,
            decoder_fingerprint: None,
        }
    });
    AudioSource {
        input: source.url.clone(),
        ffmpeg: ffmpeg.clone(),
        headers: Vec::new(),
        decoder_hint: hint,
        cenc: None,
        transport: Default::default(),
    }
}

impl RemotePlayer {
    /// `on_event` runs on a runtime task; keep it quick.
    pub fn new(
        ffmpeg: PathBuf,
        on_event: Arc<dyn Fn(RemoteAudioEvent) + Send + Sync>,
    ) -> Result<Self, String> {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let output = Arc::new(NativeOutput::new(events)?);
        let progress = output.clone();
        burrata_core::rt::spawn(async move {
            while let Some(event) = received.recv().await {
                let mapped = match event {
                    OutputEvent::ProgressReady => {
                        progress
                            .take_latest_progress()
                            .map(|(generation, seconds)| RemoteAudioEvent::Position {
                                generation,
                                seconds,
                            })
                    }
                    OutputEvent::Started {
                        generation,
                        duration,
                        ..
                    } => Some(RemoteAudioEvent::Started {
                        generation,
                        duration,
                    }),
                    OutputEvent::Position {
                        generation,
                        seconds,
                    } => Some(RemoteAudioEvent::Position {
                        generation,
                        seconds,
                    }),
                    OutputEvent::Buffering { generation, .. } => {
                        Some(RemoteAudioEvent::Buffering { generation })
                    }
                    OutputEvent::Ended { generation } => {
                        Some(RemoteAudioEvent::Ended { generation })
                    }
                    OutputEvent::Failed {
                        generation,
                        message,
                    } => Some(RemoteAudioEvent::Failed {
                        generation,
                        message,
                    }),
                    OutputEvent::DeviceLost {
                        generation, reason, ..
                    } => Some(RemoteAudioEvent::Failed {
                        generation,
                        message: reason,
                    }),
                    OutputEvent::GaplessCompleted {
                        from_generation,
                        to_generation,
                        ..
                    } => Some(RemoteAudioEvent::Gapless {
                        from: from_generation,
                        to: to_generation,
                    }),
                    _ => None,
                };
                if let Some(mapped) = mapped {
                    on_event(mapped);
                }
            }
        });
        Ok(Self {
            output,
            generation: AtomicU64::new(0),
            ffmpeg,
        })
    }

    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// The generation most recently handed out.
    pub fn latest_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Start `source` at `position`; returns its generation.
    pub fn load(&self, source: &RemoteSource, position: f64, paused: bool) -> Result<u64, String> {
        let generation = self.next_generation();
        self.output.send(OutputCommand::Load {
            generation,
            startup_deadline: Instant::now() + STARTUP_BUDGET,
            allow_startup_reserve: false,
            source: audio_source(source, &self.ffmpeg),
            position: position.max(0.0),
            end: None,
        })?;
        if paused {
            self.output.send(OutputCommand::Pause)?;
        }
        Ok(generation)
    }

    /// Decode `source` ahead so it follows `current` without a gap.
    pub fn preload(&self, current: u64, source: &RemoteSource) -> Result<u64, String> {
        let generation = self.next_generation();
        self.output.send(OutputCommand::Preload {
            generation: current,
            next_generation: generation,
            source: audio_source(source, &self.ffmpeg),
            position: 0.0,
            end: None,
        })?;
        Ok(generation)
    }

    pub fn clear_preload(&self, current: u64) -> Result<(), String> {
        self.output.send(OutputCommand::ClearPreload {
            generation: current,
        })
    }

    pub async fn measure_output_delay(
        &self,
        generation: u64,
        signal: bool,
    ) -> Result<serde_json::Value, String> {
        let output = self.output.clone();
        tokio::task::spawn_blocking(move || {
            crate::output_delay::measure_native(&output, generation, signal)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub fn pause(&self) -> Result<(), String> {
        self.output.send(OutputCommand::Pause)
    }

    pub fn resume(&self) -> Result<(), String> {
        self.output.send(OutputCommand::Resume)
    }

    pub fn stop(&self) -> Result<(), String> {
        self.output.send(OutputCommand::Stop)
    }

    pub fn seek(&self, generation: u64, position: f64) -> Result<(), String> {
        self.output.send(OutputCommand::Seek {
            generation,
            position: position.max(0.0),
        })
    }

    pub fn volume(&self, volume: f32) -> Result<(), String> {
        self.output
            .send(OutputCommand::Volume(volume.clamp(0.0, 1.0)))
    }
}
