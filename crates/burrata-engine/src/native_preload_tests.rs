//! Hardware-free regressions for queued occurrence ownership and retained errors.
use super::*;

struct PreloadFixture {
    queue: QueuedSamples,
    producer: Option<std_mpsc::SyncSender<Vec<f32>>>,
    activations: std_mpsc::Receiver<Activation>,
    events: tokio::sync::mpsc::UnboundedReceiver<OutputEvent>,
}

fn preload(generation: u64, active: Arc<AtomicU64>) -> PreloadFixture {
    let (producer, rx) = std_mpsc::sync_channel(4);
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    let (activation_tx, activations) = std_mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let session = Arc::new(DecoderSession::default());
    session.bind(&cancelled);
    PreloadFixture {
        queue: QueuedSamples {
            reserve: None,
            reserve_diagnostics: None,
            decoder_session: session,
            rx,
            pending: VecDeque::new(),
            channels: 1,
            sample_rate: 48_000,
            samples_played: Arc::new(AtomicU64::new(19)),
            voice_samples: 0,
            silence_phase: 0,
            aligning_after_silence: false,
            alignment_phase: 0,
            generation,
            active_generation: active,
            activation_gate: new_activation_gate(),
            queued_successor_generation: Arc::new(AtomicU64::new(0)),
            clock: Arc::new(audible_clock::Clock::new(99.)),
            initial_position: 3.5,
            started: false,
            activated: false,
            cancelled,
            tap_writer: crate::test_pcm_tap().writer(generation, 48_000, 1),
            events,
            duration_bits: Arc::new(AtomicU64::new(60f64.to_bits())),
            decoder_diagnostics: Arc::new(std::sync::Mutex::new(None)),
            source_rate: Arc::new(std::sync::atomic::AtomicU32::new(48_000)),
            source_channels: Arc::new(std::sync::atomic::AtomicU32::new(1)),
            decode_failed: Arc::new(AtomicBool::new(false)),
            incomplete_end: Arc::new(AtomicBool::new(false)),
            source: AudioSource {
                input: "same-recording-for-each-occurrence".into(),
                ffmpeg: "unused".into(),
                headers: vec![],
                decoder_hint: None,

                cenc: None,
                transport: Default::default(),
            },
            end: None,
            activation_tx,
            buffering: Arc::new(AtomicBool::new(false)),
            normalization_gain_target: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
            normalization_ramp_ms: Arc::new(AtomicU32::new(80)),
            normalization_plan: None,
            replace_normalization_plan: false,
            normalization_current_gain: 1.0,
            normalization_seen_target: 1.0_f32.to_bits(),
            normalization_ramp_start: 1.0,
            normalization_ramp_total: 0,
            normalization_ramp_remaining: 0,
            exhausted: false,
        },
        producer: Some(producer),
        activations,
        events: received,
    }
}

impl PreloadFixture {
    fn fail(&mut self, message: &str) {
        *self.queue.decoder_session.retained_failure.lock().unwrap() = Some(message.into());
        self.queue.decode_failed.store(true, Ordering::Release);
        drop(self.producer.take());
    }

    fn take_failure(&self, activation: &Activation) -> Option<OutputEvent> {
        take_active_decode_failure(
            activation.generation,
            &activation.decoder_session,
            &activation.cancel,
        )
    }
}

#[test]
fn stereo_buffering_silence_preserves_channel_phase_at_start_and_mid_frame() {
    let mut fixture = preload(1, Arc::new(AtomicU64::new(1)));
    fixture.queue.channels = 2;
    assert_eq!(fixture.queue.next(), Some(0.0));
    fixture
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.25, 0.75])
        .unwrap();
    assert_eq!(fixture.queue.next(), Some(0.0));
    assert_eq!(fixture.queue.next(), Some(0.25));
    assert_eq!(fixture.queue.next(), Some(0.75));

    fixture.producer.as_ref().unwrap().send(vec![0.5]).unwrap();
    assert_eq!(fixture.queue.next(), Some(0.5));
    assert_eq!(fixture.queue.next(), Some(0.0));
    fixture.producer.as_ref().unwrap().send(vec![0.9]).unwrap();
    assert_eq!(fixture.queue.next(), Some(0.0));
    assert_eq!(fixture.queue.next(), Some(0.9));
}

#[test]
fn contended_gapless_handoff_emits_a_complete_stereo_silence_frame() {
    let active = Arc::new(AtomicU64::new(1));
    let mut old = preload(1, active.clone());
    old.queue.channels = 2;
    drop(old.producer.take());
    let mut incoming = preload(2, active);
    incoming.queue.channels = 2;
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.25, 0.75])
        .unwrap();
    let slot = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 2,
        manual: None,
    })));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        slot.clone(),
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    let lock = slot.lock().unwrap();
    assert_eq!(source.next(), Some(0.0));
    drop(lock);
    assert_eq!(source.next(), Some(0.0));
    assert_eq!(source.next(), Some(0.25));
    assert_eq!(source.next(), Some(0.75));
}

#[test]
fn fade_waits_until_odd_buffering_silence_reaches_stereo_boundary() {
    let active = Arc::new(AtomicU64::new(1));
    let mut old = preload(1, active.clone());
    old.queue.channels = 2;
    old.queue.sample_rate = 1;
    old.queue.initial_position = 0.0;
    old.queue.voice_samples = 4;
    old.queue
        .duration_bits
        .store(4.0f64.to_bits(), Ordering::Release);
    let mut incoming = preload(2, active.clone());
    incoming.queue.channels = 2;
    incoming.queue.sample_rate = 1;
    incoming
        .queue
        .duration_bits
        .store(4.0f64.to_bits(), Ordering::Release);
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.5; 8])
        .unwrap();
    let slot = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 2,
        manual: None,
    })));
    let available = Arc::new(AtomicBool::new(false));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        slot,
        available.clone(),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(source.next(), Some(0.0));
    available.store(true, Ordering::Release);
    old.producer.as_ref().unwrap().send(vec![1.0; 8]).unwrap();
    assert_eq!(source.next(), Some(0.0));
    assert!(source.transition.is_none());
    assert_eq!(active.load(Ordering::Acquire), 1);
    assert_eq!(source.next(), Some(1.0));
    assert_eq!(source.next(), Some(1.0));
}

#[test]
fn partial_pcm_failure_stays_with_preload_until_selection_and_emits_once() {
    let active = Arc::new(AtomicU64::new(11));
    let healthy = DecoderSession::default();
    let mut next = preload(12, active.clone());
    next.producer
        .as_ref()
        .unwrap()
        .send(vec![0.25, 0.5])
        .unwrap();
    next.fail("preloaded stream disconnected after a decoded block");
    assert_eq!(active.load(Ordering::Acquire), 11);
    assert!(take_active_decode_failure(11, &healthy, &AtomicBool::new(false)).is_none());
    assert!(next.events.try_recv().is_err());
    assert!(next.activations.try_recv().is_err());
    assert!(next
        .queue
        .decoder_session
        .retained_failure
        .lock()
        .unwrap()
        .is_some());

    assert_eq!(next.queue.next(), Some(0.25));
    let selected = next.activations.try_recv().unwrap();
    assert_eq!(selected.generation, 12);
    assert!(Arc::ptr_eq(
        &selected.decoder_session,
        &next.queue.decoder_session
    ));
    assert!(
        matches!(next.take_failure(&selected), Some(OutputEvent::Failed {
        generation: 12, message,
    }) if message == "preloaded stream disconnected after a decoded block")
    );
    assert!(
        next.take_failure(&selected).is_none(),
        "retained failure is consumed once"
    );
    assert!(matches!(
        next.events.try_recv(),
        Ok(OutputEvent::Started { generation: 12, .. })
    ));
    assert_eq!(next.queue.next(), Some(0.5));
    assert_eq!(next.queue.next(), None);
    assert_eq!(next.queue.next(), None);
    assert!(
        selected.decode_failed.load(Ordering::Acquire),
        "EOF must keep the worker's Ended guard set"
    );
    assert!(
        next.activations.try_recv().is_err(),
        "first PCM must not adopt the selected occurrence twice"
    );
    assert!(next.events.try_recv().is_err());
}

#[test]
fn zero_pcm_nonstorage_failure_adopts_ownership_without_started_or_first_audio() {
    let active = Arc::new(AtomicU64::new(20));
    let mut next = preload(21, active.clone());
    next.fail("decoder rejected the next stream before PCM");
    assert_eq!(next.queue.next(), None);
    let selected = next.activations.try_recv().unwrap();
    assert_eq!(active.load(Ordering::Acquire), 21);
    assert_eq!(next.queue.samples_played.load(Ordering::Acquire), 0);
    assert_eq!(
        next.queue
            .clock
            .read(Instant::now(), &next.queue.samples_played, 48000.),
        3.5
    );
    assert!(!next.queue.started);
    assert!(
        next.events.try_recv().is_err(),
        "failed zero-PCM source is never Started"
    );
    assert!(matches!(
        next.take_failure(&selected),
        Some(OutputEvent::Failed { generation: 21, .. })
    ));
    assert!(next.take_failure(&selected).is_none());
    assert!(
        selected.decode_failed.load(Ordering::Acquire),
        "failure suppresses clean Ended"
    );
    assert_eq!(next.queue.next(), None);
    assert!(next.activations.try_recv().is_err());
}

#[test]
fn cancelled_failed_preload_neither_adopts_nor_publishes_its_retained_error() {
    let active = Arc::new(AtomicU64::new(30));
    let mut discarded = preload(31, active.clone());
    discarded
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.8])
        .unwrap();
    discarded.fail("obsolete occurrence failed");
    discarded.queue.cancelled.store(true, Ordering::Release);
    assert_eq!(discarded.queue.next(), None);
    assert_eq!(active.load(Ordering::Acquire), 30);
    assert!(!discarded.queue.activated);
    assert!(!discarded.queue.started);
    assert!(discarded.activations.try_recv().is_err());
    assert!(discarded.events.try_recv().is_err());
    assert!(take_active_decode_failure(
        31,
        &discarded.queue.decoder_session,
        &discarded.queue.cancelled
    )
    .is_none());
}

#[test]
fn pending_zero_pcm_preload_owns_buffering_but_started_waits_for_real_pcm() {
    let active = Arc::new(AtomicU64::new(40));
    let mut next = preload(41, active.clone());
    assert_eq!(next.queue.next(), Some(0.0));
    let selected = next.activations.try_recv().unwrap();
    assert_eq!(selected.generation, 41);
    assert_eq!(active.load(Ordering::Acquire), 41);
    assert!(next.queue.activated);
    assert!(!next.queue.started);
    assert!(next.queue.buffering.load(Ordering::Acquire));
    assert_eq!(next.queue.samples_played.load(Ordering::Acquire), 0);
    assert_eq!(
        next.queue
            .decoder_session
            .stream_stats
            .synthetic_silence_samples
            .load(Ordering::Acquire),
        1
    );
    assert!(next.events.try_recv().is_err());
    assert_eq!(next.queue.next(), Some(0.0));
    assert!(next.activations.try_recv().is_err());
    next.producer
        .as_ref()
        .unwrap()
        .send(vec![0.375, 0.625])
        .unwrap();
    assert_eq!(next.queue.next(), Some(0.375));
    assert!(matches!(
        next.events.try_recv(),
        Ok(OutputEvent::Started { generation: 41, .. })
    ));
    assert_eq!(next.queue.samples_played.load(Ordering::Acquire), 1);
    assert!(!next.queue.buffering.load(Ordering::Acquire));
    assert!(
        next.activations.try_recv().is_err(),
        "buffering-to-PCM transition cannot re-adopt the occurrence"
    );
    assert_eq!(next.queue.next(), Some(0.625));
    assert!(
        next.events.try_recv().is_err(),
        "first PCM reports Started once"
    );
}

#[test]
fn repeated_media_occurrences_do_not_share_cancel_failure_or_generation() {
    let active = Arc::new(AtomicU64::new(50));
    let mut stale = preload(51, active.clone());
    let mut selected = preload(52, active.clone());
    let mut later = preload(53, active.clone());
    assert_eq!(stale.queue.source.input, selected.queue.source.input);
    stale.fail("first occurrence failed");
    stale.queue.cancelled.store(true, Ordering::Release);
    selected.producer.as_ref().unwrap().send(vec![0.2]).unwrap();
    later.fail("later occurrence failed");
    assert_eq!(stale.queue.next(), None);
    assert_eq!(selected.queue.next(), Some(0.2));
    let selected_activation = selected.activations.try_recv().unwrap();
    assert_eq!(selected_activation.generation, 52);
    assert!(selected.take_failure(&selected_activation).is_none());
    assert!(!selected_activation.decode_failed.load(Ordering::Acquire));
    assert!(matches!(
        selected.events.try_recv(),
        Ok(OutputEvent::Started { generation: 52, .. })
    ));
    assert!(later.activations.try_recv().is_err());
    assert!(later.events.try_recv().is_err());
    assert_eq!(active.load(Ordering::Acquire), 52);
    assert_eq!(later.queue.next(), None);
    let later_activation = later.activations.try_recv().unwrap();
    assert!(matches!(
        later.take_failure(&later_activation),
        Some(OutputEvent::Failed { generation: 53, .. })
    ));
    assert_eq!(active.load(Ordering::Acquire), 53);
    assert!(stale.events.try_recv().is_err());
}

#[test]
fn real_preload_producer_publishes_failure_before_disconnecting_its_pcm_channel() {
    // Exercise append_source's decoder thread and sender-lifetime guard, without
    // an output device or HTTP server. A missing local file fails before any PCM.
    let directory = tempfile::tempdir().unwrap();
    let (mixer, mut output) = rodio::mixer::mixer(
        NonZeroU16::new(1).unwrap(),
        NonZeroU32::new(48_000).unwrap(),
    );
    let player = Player::connect_new(&mixer);
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (activation_tx, activation_rx) = std_mpsc::channel();
    let active = Arc::new(AtomicU64::new(60));
    let failed = Arc::new(AtomicBool::new(false));
    let cancel = append_source(
        &player,
        61,
        AudioSource {
            input: directory.path().join("absent.wav").to_string_lossy().into(),
            ffmpeg: "unused".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        },
        0.,
        None,
        active.clone(),
        new_activation_gate(),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
        Arc::new(audible_clock::Clock::new(0.)),
        48_000,
        1,
        events,
        crate::test_pcm_tap(),
        activation_tx,
        failed.clone(),
        Arc::new(AtomicBool::new(false)),
        0.0,
        None,
        Arc::new(std::sync::Mutex::new(None)),
        None,
        None,
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while !player.empty() {
        assert!(Instant::now() < deadline, "preload decoder did not finish");
        output.next();
        thread::yield_now();
    }
    let selected = activation_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(selected.generation, 61);
    assert_eq!(active.load(Ordering::Acquire), 61);
    assert!(
        failed.load(Ordering::Acquire),
        "channel disconnect must not precede failure publication"
    );
    assert!(selected.decode_failed.load(Ordering::Acquire));
    assert!(matches!(
        take_active_decode_failure(61, &selected.decoder_session, &cancel),
        Some(OutputEvent::Failed { generation: 61, .. })
    ));
    assert!(take_active_decode_failure(61, &selected.decoder_session, &cancel).is_none());
    assert!(
        received.try_recv().is_err(),
        "zero PCM never reports Started; preload failure waits for worker adoption"
    );
    assert!(activation_rx.try_recv().is_err());
}

#[test]
fn overlapping_voice_counts_only_the_active_occurrence_in_shared_playhead() {
    let active = Arc::new(AtomicU64::new(1));
    let shared = Arc::new(AtomicU64::new(0));
    let mut old = preload(1, active.clone());
    old.queue.samples_played = shared.clone();
    old.queue.started = true;
    old.queue.activated = true;
    old.producer.as_ref().unwrap().send(vec![0.5, 0.5]).unwrap();
    assert_eq!(old.queue.next(), Some(0.5));
    assert_eq!(shared.load(Ordering::Relaxed), 1);

    let mut incoming = preload(2, active.clone());
    incoming.queue.samples_played = shared.clone();
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.25, 0.25])
        .unwrap();
    assert_eq!(incoming.queue.next(), Some(0.25));
    assert_eq!(active.load(Ordering::Relaxed), 2);
    assert_eq!(shared.load(Ordering::Relaxed), 1);
    assert_eq!(old.queue.next(), Some(0.5));
    assert_eq!(
        shared.load(Ordering::Relaxed),
        1,
        "outgoing tail cannot advance the incoming clock"
    );
    assert_eq!(old.queue.voice_samples, 2);
    assert_eq!(incoming.queue.next(), Some(0.25));
    assert_eq!(shared.load(Ordering::Relaxed), 2);
}

#[test]
fn actual_queued_sources_overlap_once_after_incoming_pcm_is_buffered() {
    let active = Arc::new(AtomicU64::new(1));
    let shared = Arc::new(AtomicU64::new(0));
    let mut old = preload(1, active.clone());
    old.queue.samples_played = shared.clone();
    old.queue.sample_rate = 1;
    old.queue.initial_position = 0.0;
    old.queue
        .decoder_session
        .decode_thread_finished
        .store(true, Ordering::Release);
    old.queue.started = true;
    old.queue.activated = true;
    old.queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    old.producer.as_ref().unwrap().send(vec![1.0; 6]).unwrap();
    let mut incoming = preload(2, active.clone());
    incoming.queue.samples_played = shared.clone();
    incoming.queue.events = old.queue.events.clone();
    old.queue
        .queued_successor_generation
        .store(2, Ordering::Release);
    incoming.queue.queued_successor_generation = old.queue.queued_successor_generation.clone();
    incoming.queue.sample_rate = 1;
    incoming.queue.initial_position = 0.0;
    incoming
        .queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.0; 6])
        .unwrap();
    let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 3,
        manual: None,
    })));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        queued,
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(
        source.by_ref().take(6).collect::<Vec<_>>(),
        vec![1.0, 1.0, 1.0, 1.0, 0.5, 0.0]
    );
    assert_eq!(active.load(Ordering::Acquire), 2);
    assert_eq!(
        shared.load(Ordering::Relaxed),
        3,
        "outgoing overlap must not advance incoming clock"
    );
    assert_eq!(source.next(), Some(0.0));
    let events = std::iter::from_fn(|| old.events.try_recv().ok()).collect::<Vec<_>>();
    let overlap = events
        .iter()
        .position(|event| {
            matches!(
                event,
                OutputEvent::CrossfadeStarted {
                    from_generation: 1,
                    to_generation: 2
                }
            )
        })
        .expect("overlap ownership event");
    let started = events
        .iter()
        .position(|event| matches!(event, OutputEvent::Started { generation: 2, .. }))
        .expect("incoming first PCM");
    assert!(
        overlap < started,
        "overlap ownership precedes incoming/mixed reads"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, OutputEvent::Started { generation: 2, .. }))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, OutputEvent::GaplessCompleted { .. })),
        "an overlap is not whole-recording clean EOF"
    );
}

#[test]
fn incomplete_preload_stays_gapless_without_starting_an_overlap() {
    let active = Arc::new(AtomicU64::new(1));
    let shared = Arc::new(AtomicU64::new(0));
    let mut old = preload(1, active.clone());
    old.queue.samples_played = shared.clone();
    old.queue
        .queued_successor_generation
        .store(2, Ordering::Release);
    old.queue.sample_rate = 1;
    old.queue.initial_position = 0.0;
    old.queue
        .decoder_session
        .decode_thread_finished
        .store(true, Ordering::Release);
    old.queue.started = true;
    old.queue.activated = true;
    old.queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    old.producer.as_ref().unwrap().send(vec![1.0; 6]).unwrap();
    drop(old.producer.take());
    let mut incoming = preload(2, active.clone());
    incoming.queue.samples_played = shared.clone();
    incoming.queue.queued_successor_generation = old.queue.queued_successor_generation.clone();
    incoming.queue.sample_rate = 1;
    incoming
        .queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.25; 2])
        .unwrap();
    let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 3,
        manual: None,
    })));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        queued,
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(source.by_ref().take(4).collect::<Vec<_>>(), vec![1.0; 4]);
    assert_eq!(active.load(Ordering::Acquire), 1);
    assert!(
        incoming.events.try_recv().is_err(),
        "prebuffering must not emit Started"
    );
    assert!(
        incoming.activations.try_recv().is_err(),
        "prebuffering must not adopt the next occurrence"
    );
    assert_eq!(
        shared.load(Ordering::Acquire),
        4,
        "prebuffering cannot advance the active clock"
    );
    assert_eq!(source.by_ref().take(2).collect::<Vec<_>>(), vec![1.0; 2]);
    assert_eq!(active.load(Ordering::Acquire), 1);
    assert_eq!(source.next(), Some(0.25));
    assert_eq!(active.load(Ordering::Acquire), 2);
    let outgoing_events = std::iter::from_fn(|| old.events.try_recv().ok()).collect::<Vec<_>>();
    assert!(
        matches!(
            outgoing_events.as_slice(),
            [OutputEvent::GaplessCompleted {
                from_generation: 1,
                to_generation: 2,
                position,
            }] if *position == 6.0
        ),
        "the drained outgoing recording emits exactly one completion and no overlap events"
    );
}

#[test]
fn interrupting_an_overlap_cancels_both_decoders() {
    let active = Arc::new(AtomicU64::new(1));
    let mut old = preload(1, active.clone());
    old.queue.sample_rate = 1;
    old.queue.initial_position = 0.0;
    old.queue
        .decoder_session
        .decode_thread_finished
        .store(true, Ordering::Release);
    old.queue.started = true;
    old.queue.activated = true;
    old.queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    let old_cancel = old.queue.cancelled.clone();
    old.producer.as_ref().unwrap().send(vec![1.0; 6]).unwrap();
    let mut incoming = preload(2, active);
    incoming.queue.sample_rate = 1;
    incoming
        .queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    let next_cancel = incoming.queue.cancelled.clone();
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.0; 6])
        .unwrap();
    let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 3,
        manual: None,
    })));
    let progress = Arc::new(AtomicBool::new(false));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        queued,
        Arc::new(AtomicBool::new(true)),
        progress.clone(),
    );
    assert_eq!(source.by_ref().take(4).collect::<Vec<_>>(), vec![1.0; 4]);
    assert!(progress.load(Ordering::Acquire));
    drop(source);
    assert!(old_cancel.load(Ordering::Acquire));
    assert!(next_cancel.load(Ordering::Acquire));
    assert!(!progress.load(Ordering::Acquire));
}

#[test]
fn outgoing_starvation_does_not_mark_incoming_voice_buffering() {
    let active = Arc::new(AtomicU64::new(1));
    let mut old = preload(1, active.clone());
    old.queue.sample_rate = 1;
    old.queue.initial_position = 0.0;
    old.queue.started = true;
    old.queue.activated = true;
    old.queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    let old_buffering = old.queue.buffering.clone();
    old.producer.as_ref().unwrap().send(vec![1.0; 3]).unwrap();
    let mut incoming = preload(2, active.clone());
    incoming.queue.sample_rate = 1;
    incoming
        .queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    let incoming_buffering = incoming.queue.buffering.clone();
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.0; 3])
        .unwrap();
    let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 3,
        manual: None,
    })));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        queued,
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(source.by_ref().take(4).count(), 4);
    assert_eq!(
        active.load(Ordering::Acquire),
        1,
        "unverified outgoing EOF must not start a fade"
    );
    assert!(old_buffering.load(Ordering::Acquire));
    assert!(!incoming_buffering.load(Ordering::Acquire));
}

#[test]
fn failed_but_buffered_preload_never_fades_the_healthy_outgoing_voice() {
    let active = Arc::new(AtomicU64::new(1));
    let mut old = preload(1, active.clone());
    old.queue.sample_rate = 1;
    old.queue.initial_position = 0.0;
    old.queue
        .decoder_session
        .decode_thread_finished
        .store(true, Ordering::Release);
    old.queue.started = true;
    old.queue.activated = true;
    old.queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    old.producer.as_ref().unwrap().send(vec![1.0; 6]).unwrap();
    drop(old.producer.take());
    let mut incoming = preload(2, active.clone());
    incoming.queue.sample_rate = 1;
    incoming
        .queue
        .duration_bits
        .store(6.0f64.to_bits(), Ordering::Release);
    incoming
        .producer
        .as_ref()
        .unwrap()
        .send(vec![0.0; 6])
        .unwrap();
    incoming.fail("decoder failed");
    let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
        source: incoming.queue,
        seconds: 3,
        manual: None,
    })));
    let mut source = NativeCrossfadeSource::new(
        old.queue,
        queued,
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(source.by_ref().take(6).collect::<Vec<_>>(), vec![1.0; 6]);
    assert_eq!(active.load(Ordering::Acquire), 1);
    assert!(
        old.events.try_recv().is_err(),
        "failed decoder must not start an overlap"
    );
}

#[test]
fn crossfade_waits_for_decoded_tail_with_short_or_long_duration_metadata() {
    for estimate in [6.0f64, 14.0] {
        let active = Arc::new(AtomicU64::new(1));
        let mut old = preload(1, active.clone());
        old.queue.sample_rate = 1;
        old.queue.initial_position = 0.0;
        old.queue.started = true;
        old.queue.activated = true;
        old.queue
            .duration_bits
            .store(estimate.to_bits(), Ordering::Release);
        old.producer
            .as_ref()
            .unwrap()
            .send(vec![1., 1., 1., 1., 1., 1., 1., 1., 0., 0.])
            .unwrap();
        drop(old.producer.take());
        let completion = old.queue.decoder_session.clone();
        let duration = old.queue.duration_bits.clone();
        let mut incoming = preload(2, active.clone());
        incoming.queue.sample_rate = 1;
        incoming
            .queue
            .duration_bits
            .store(10.0f64.to_bits(), Ordering::Release);
        incoming
            .producer
            .as_ref()
            .unwrap()
            .send(vec![0.; 10])
            .unwrap();
        let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
            source: incoming.queue,
            seconds: 3,
            manual: None,
        })));
        let mut source = NativeCrossfadeSource::new(
            old.queue,
            queued,
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(source.by_ref().take(6).collect::<Vec<_>>(), vec![1.; 6]);
        assert_eq!(
            active.load(Ordering::Acquire),
            1,
            "metadata must not truncate outgoing PCM"
        );
        duration.store(10.0f64.to_bits(), Ordering::Release);
        completion
            .decode_thread_finished
            .store(true, Ordering::Release);
        assert_eq!(
            source.by_ref().take(4).collect::<Vec<_>>(),
            vec![1., 1., 0., 0.]
        );
        assert_eq!(
            active.load(Ordering::Acquire),
            2,
            "actual EOF determines the transition"
        );
        let mut starts = 0;
        while let Ok(event) = incoming.events.try_recv() {
            if matches!(event, OutputEvent::Started { generation: 2, .. }) {
                starts += 1;
            }
        }
        assert_eq!(starts, 1);
    }
}
