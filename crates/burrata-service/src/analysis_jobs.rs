//! Long-lived registries of explicit analysis jobs (loudness, waveform and
//! selected BPM/key analysis). One set is shared by the app and the daemon so
//! a job started through a tool is visible to every surface.
use burrata_engine::{
    album_loudness::AlbumLoudnessJobs, analysis_selection::AnalysisSelectionJobs,
    analysis_stream_selection::SelectedStreamAnalysisJobs, loudness_manager::LoudnessAnalysisJobs,
    waveform_analysis::WaveformAnalysisJobs,
};
use std::sync::Arc;

#[derive(Clone)]
pub struct AnalysisJobs {
    pub loudness: Arc<LoudnessAnalysisJobs>,
    pub waveform: Arc<WaveformAnalysisJobs>,
    pub selection: Arc<AnalysisSelectionJobs>,
    pub stream_selection: Arc<SelectedStreamAnalysisJobs>,
    pub album: Arc<AlbumLoudnessJobs>,
}

impl AnalysisJobs {
    /// Whether any explicit analysis job is still to be done.
    pub fn active(&self) -> bool {
        self.loudness.active()
            || self.waveform.active()
            || self.selection.active()
            || self.stream_selection.active()
            || self.album.active()
    }

    pub fn new() -> Self {
        Self {
            loudness: Arc::default(),
            waveform: Arc::default(),
            selection: AnalysisSelectionJobs::new(),
            stream_selection: SelectedStreamAnalysisJobs::new(),
            album: AlbumLoudnessJobs::new(),
        }
    }
}

impl Default for AnalysisJobs {
    fn default() -> Self {
        Self::new()
    }
}
