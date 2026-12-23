//! Soundboard bank, engine and simulated backend.

use std::collections::HashSet;
use std::path::Path;

use cast_schema::{CastDb, SoundboardPadRecord};
use serde::{Deserialize, Serialize};

/// Lowest allowed pad gain.
pub const MIN_GAIN: f32 = 0.0;
/// Highest allowed pad gain.
pub const MAX_GAIN: f32 = 2.0;
/// Default global soundboard bus volume.
pub const DEFAULT_MASTER_VOLUME: f32 = 0.85;
/// Factor applied while a host microphone is speaking (ducking).
pub const DEFAULT_DUCK_FACTOR: f32 = 0.35;
/// Audio formats accepted by the soundboard bank.
pub const SUPPORTED_EXTENSIONS: [&str; 3] = ["wav", "mp3", "ogg"];

/// Errors returned by the soundboard engine and its backends.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AudioError {
    #[error("soundboard pad not found: {0}")]
    PadNotFound(String),
    #[error("invalid soundboard pad: {0}")]
    InvalidPad(String),
    #[error("invalid gain: {0}")]
    InvalidGain(f32),
    #[error("unsupported audio format: {0} (allowed: wav, mp3, ogg)")]
    UnsupportedFormat(String),
    #[error("audio output device not found: {0}")]
    DeviceNotFound(String),
    #[error("audio backend error: {0}")]
    Backend(String),
    #[error("database error: {0}")]
    Database(String),
}

/// True when the file extension is one of wav, mp3 or ogg.
pub fn is_supported_audio_file(file_path: &str) -> bool {
    Path::new(file_path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Compute the audible gain for a pad: pad gain x master volume x duck factor.
pub fn effective_gain(pad_gain: f32, master_volume: f32, duck_factor: f32) -> f32 {
    (pad_gain.clamp(MIN_GAIN, MAX_GAIN)
        * master_volume.clamp(0.0, 1.0)
        * duck_factor.clamp(0.0, 1.0))
    .clamp(MIN_GAIN, MAX_GAIN)
}

/// One soundboard pad in the local bank.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundboardPad {
    pub id: String,
    pub label: String,
    pub file_path: String,
    /// Per-pad gain, 0.0..=2.0.
    pub gain: f32,
    pub hotkey: Option<String>,
    pub sort_order: i32,
}

impl SoundboardPad {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        file_path: impl Into<String>,
        gain: f32,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            file_path: file_path.into(),
            gain,
            hotkey: None,
            sort_order: 0,
        }
    }

    pub fn with_hotkey(mut self, hotkey: impl Into<String>) -> Self {
        self.hotkey = Some(hotkey.into());
        self
    }

    pub fn with_sort_order(mut self, sort_order: i32) -> Self {
        self.sort_order = sort_order;
        self
    }

    /// Gain clamped into the allowed range.
    pub fn normalized_gain(&self) -> f32 {
        self.gain.clamp(MIN_GAIN, MAX_GAIN)
    }

    /// Validate id, label, format and gain.
    pub fn validate(&self) -> Result<(), AudioError> {
        if self.id.trim().is_empty() {
            return Err(AudioError::InvalidPad("pad id must not be empty".into()));
        }
        if self.label.trim().is_empty() {
            return Err(AudioError::InvalidPad(format!(
                "pad `{}` label must not be empty",
                self.id
            )));
        }
        if self.file_path.trim().is_empty() {
            return Err(AudioError::InvalidPad(format!(
                "pad `{}` file path must not be empty",
                self.id
            )));
        }
        if !self.gain.is_finite() || !(MIN_GAIN..=MAX_GAIN).contains(&self.gain) {
            return Err(AudioError::InvalidGain(self.gain));
        }
        if !is_supported_audio_file(&self.file_path) {
            return Err(AudioError::UnsupportedFormat(self.file_path.clone()));
        }
        Ok(())
    }
}

/// Playback request passed to a backend.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioClip {
    pub pad_id: String,
    pub label: String,
    pub file_path: String,
    /// Pad gain before master volume and ducking are applied by the backend.
    pub gain: f32,
}

/// Receipt for a triggered cue.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayReceipt {
    /// Monotonic play sequence number for this backend session.
    pub sequence: u64,
    pub pad_id: String,
    pub label: String,
    pub file_path: String,
    /// Final audible gain after master volume and ducking.
    pub effective_gain: f32,
    pub device: Option<String>,
}

/// Playback backend abstraction.
///
/// Not `Send` on purpose: CPAL/rodio streams are bound to the thread that
/// created them on Windows, so the engine lives on the audio worker thread.
pub trait AudioBackend {
    fn play(&mut self, clip: &AudioClip) -> Result<PlayReceipt, AudioError>;
    fn stop_all(&mut self) -> Result<(), AudioError>;
    fn set_master_volume(&mut self, volume: f32);
    fn set_duck(&mut self, duck: f32);
    fn list_output_devices(&self) -> Vec<String>;
    fn select_output_device(&mut self, name: &str) -> Result<(), AudioError>;
    fn current_device(&self) -> Option<String> {
        None
    }
}

/// Deterministic in-memory backend used by tests and headless rigs.
#[derive(Debug, Clone)]
pub struct SimulatedBackend {
    devices: Vec<String>,
    selected_device: Option<String>,
    master_volume: f32,
    duck: f32,
    history: Vec<PlayReceipt>,
    plays: u64,
    stops: u64,
}

impl SimulatedBackend {
    pub fn new() -> Self {
        Self::with_devices(vec![
            "Simulated Output 1".to_string(),
            "VB-Cable Input".to_string(),
            "OBS Virtual Audio".to_string(),
        ])
    }

    pub fn with_devices(devices: Vec<String>) -> Self {
        let selected_device = devices.first().cloned();
        Self {
            devices,
            selected_device,
            master_volume: DEFAULT_MASTER_VOLUME,
            duck: 1.0,
            history: Vec::new(),
            plays: 0,
            stops: 0,
        }
    }

    pub fn history(&self) -> &[PlayReceipt] {
        &self.history
    }

    pub fn stop_count(&self) -> u64 {
        self.stops
    }

    pub fn duck_factor(&self) -> f32 {
        self.duck
    }

    pub fn master_volume(&self) -> f32 {
        self.master_volume
    }
}

impl Default for SimulatedBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for SimulatedBackend {
    fn play(&mut self, clip: &AudioClip) -> Result<PlayReceipt, AudioError> {
        self.plays += 1;
        let receipt = PlayReceipt {
            sequence: self.plays,
            pad_id: clip.pad_id.clone(),
            label: clip.label.clone(),
            file_path: clip.file_path.clone(),
            effective_gain: effective_gain(clip.gain, self.master_volume, self.duck),
            device: self.selected_device.clone(),
        };
        self.history.push(receipt.clone());
        Ok(receipt)
    }

    fn stop_all(&mut self) -> Result<(), AudioError> {
        self.stops += 1;
        Ok(())
    }

    fn set_master_volume(&mut self, volume: f32) {
        self.master_volume = volume.clamp(0.0, 1.0);
    }

    fn set_duck(&mut self, duck: f32) {
        self.duck = duck.clamp(0.0, 1.0);
    }

    fn list_output_devices(&self) -> Vec<String> {
        self.devices.clone()
    }

    fn select_output_device(&mut self, name: &str) -> Result<(), AudioError> {
        let found = self
            .devices
            .iter()
            .find(|d| d.eq_ignore_ascii_case(name))
            .cloned();
        match found {
            Some(device) => {
                self.selected_device = Some(device);
                Ok(())
            }
            None => Err(AudioError::DeviceNotFound(name.to_string())),
        }
    }

    fn current_device(&self) -> Option<String> {
        self.selected_device.clone()
    }
}

/// Soundboard engine: bank management, master volume, ducking and triggers.
pub struct SoundboardEngine<B: AudioBackend> {
    backend: B,
    pads: Vec<SoundboardPad>,
    master_volume: f32,
    duck_enabled: bool,
}

impl<B: AudioBackend> std::fmt::Debug for SoundboardEngine<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoundboardEngine")
            .field("pads", &self.pads)
            .field("master_volume", &self.master_volume)
            .field("duck_enabled", &self.duck_enabled)
            .finish_non_exhaustive()
    }
}

impl<B: AudioBackend> SoundboardEngine<B> {
    pub fn new(mut backend: B) -> Self {
        backend.set_master_volume(DEFAULT_MASTER_VOLUME);
        backend.set_duck(1.0);
        Self {
            backend,
            pads: Vec::new(),
            master_volume: DEFAULT_MASTER_VOLUME,
            duck_enabled: false,
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// Validate, de-duplicate and sort pads, then replace the bank.
    pub fn load_bank(&mut self, pads: Vec<SoundboardPad>) -> Result<usize, AudioError> {
        let mut seen = HashSet::new();
        for pad in &pads {
            pad.validate()?;
            if !seen.insert(pad.id.clone()) {
                return Err(AudioError::InvalidPad(format!(
                    "duplicate pad id `{}`",
                    pad.id
                )));
            }
        }
        let mut sorted = pads;
        sorted.sort_by(|a, b| {
            a.sort_order
                .cmp(&b.sort_order)
                .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        });
        let count = sorted.len();
        self.pads = sorted;
        Ok(count)
    }

    /// Load the soundboard bank from the local SQLite repository.
    pub fn load_bank_from_db(&mut self, db: &CastDb) -> Result<usize, AudioError> {
        let records = db
            .list_soundboard_pads()
            .map_err(|e| AudioError::Database(e.to_string()))?;
        let pads = records.into_iter().map(pad_from_record).collect();
        self.load_bank(pads)
    }

    /// Reload the bank from the database and return the pad count.
    pub fn pads(&self) -> &[SoundboardPad] {
        &self.pads
    }

    pub fn pad(&self, pad_id: &str) -> Option<&SoundboardPad> {
        self.pads.iter().find(|p| p.id == pad_id)
    }

    pub fn master_volume(&self) -> f32 {
        self.master_volume
    }

    pub fn is_ducked(&self) -> bool {
        self.duck_enabled
    }

    /// Set master bus volume, clamped to 0.0..=1.0.
    pub fn set_master_volume(&mut self, volume: f32) {
        self.master_volume = volume.clamp(0.0, 1.0);
        self.backend.set_master_volume(self.master_volume);
    }

    /// Duck the soundboard while a host microphone is speaking.
    pub fn duck(&mut self, enabled: bool) {
        self.duck_enabled = enabled;
        self.backend
            .set_duck(if enabled { DEFAULT_DUCK_FACTOR } else { 1.0 });
    }

    /// Fire a pad. Returns a receipt with the final effective gain.
    pub fn trigger(&mut self, pad_id: &str) -> Result<PlayReceipt, AudioError> {
        let pad = self
            .pad(pad_id)
            .cloned()
            .ok_or_else(|| AudioError::PadNotFound(pad_id.to_string()))?;
        let clip = AudioClip {
            pad_id: pad.id.clone(),
            label: pad.label.clone(),
            file_path: pad.file_path.clone(),
            gain: pad.normalized_gain(),
        };
        self.backend.play(&clip)
    }

    /// Stop every playing cue.
    pub fn stop_all(&mut self) -> Result<(), AudioError> {
        self.backend.stop_all()
    }

    pub fn list_output_devices(&self) -> Vec<String> {
        self.backend.list_output_devices()
    }

    pub fn select_output_device(&mut self, name: &str) -> Result<(), AudioError> {
        self.backend.select_output_device(name)
    }

    pub fn current_device(&self) -> Option<String> {
        self.backend.current_device()
    }
}

fn pad_from_record(record: SoundboardPadRecord) -> SoundboardPad {
    SoundboardPad {
        id: record.id,
        label: record.label,
        file_path: record.file_path,
        gain: record.gain,
        hotkey: record.hotkey,
        sort_order: record.sort_order,
    }
}

/// Platform default backend: rodio + CPAL on Windows, simulated elsewhere.
pub fn default_backend() -> Box<dyn AudioBackend> {
    #[cfg(target_os = "windows")]
    {
        Box::new(crate::rodio_backend::RodioBackend::new())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Box::new(SimulatedBackend::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_with_pads() -> SoundboardEngine<SimulatedBackend> {
        let mut engine = SoundboardEngine::new(SimulatedBackend::new());
        engine
            .load_bank(vec![
                SoundboardPad::new("horn", "Goal Horn", "sfx/goal_horn.wav", 0.8).with_sort_order(1),
                SoundboardPad::new("whip", "RedZone Whip", "sfx/redzone_whip.mp3", 1.0)
                    .with_sort_order(2),
                SoundboardPad::new("air", "Air Raid", "sfx/air_raid.ogg", 1.5).with_sort_order(3),
            ])
            .unwrap();
        engine
    }

    #[test]
    fn effective_gain_multiplies_and_clamps() {
        assert!((effective_gain(1.0, 0.85, 1.0) - 0.85).abs() < 1e-6);
        assert!((effective_gain(2.0, 1.0, 0.35) - 0.7).abs() < 1e-6);
        assert_eq!(effective_gain(5.0, 1.0, 1.0), MAX_GAIN);
        assert_eq!(effective_gain(-1.0, 1.0, 1.0), MIN_GAIN);
        assert_eq!(effective_gain(1.0, 2.0, 1.0), 1.0);
        assert_eq!(effective_gain(1.0, 1.0, 2.0), 1.0);
    }

    #[test]
    fn supported_audio_formats() {
        assert!(is_supported_audio_file("a/b/c.wav"));
        assert!(is_supported_audio_file("C:\\sfx\\HORN.MP3"));
        assert!(is_supported_audio_file("clip.ogg"));
        assert!(!is_supported_audio_file("clip.flac"));
        assert!(!is_supported_audio_file("clip.txt"));
        assert!(!is_supported_audio_file("no-extension"));
    }

    #[test]
    fn pad_validation_rejects_bad_values() {
        assert!(SoundboardPad::new("ok", "OK Pad", "sfx/ok.wav", 1.0).validate().is_ok());
        assert!(matches!(
            SoundboardPad::new("", "Label", "sfx/a.wav", 1.0).validate(),
            Err(AudioError::InvalidPad(_))
        ));
        assert!(matches!(
            SoundboardPad::new("a", "  ", "sfx/a.wav", 1.0).validate(),
            Err(AudioError::InvalidPad(_))
        ));
        assert!(matches!(
            SoundboardPad::new("a", "Label", "sfx/a.wav", 2.5).validate(),
            Err(AudioError::InvalidGain(_))
        ));
        assert!(matches!(
            SoundboardPad::new("a", "Label", "sfx/a.wav", -0.1).validate(),
            Err(AudioError::InvalidGain(_))
        ));
        assert!(matches!(
            SoundboardPad::new("a", "Label", "sfx/a.wav", f32::NAN).validate(),
            Err(AudioError::InvalidGain(_))
        ));
        assert!(matches!(
            SoundboardPad::new("a", "Label", "sfx/a.flac", 1.0).validate(),
            Err(AudioError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn trigger_records_receipt_with_effective_gain() {
        let mut engine = engine_with_pads();
        // Default master 0.85, duck off. Pad gain 0.8 -> 0.68.
        let receipt = engine.trigger("horn").unwrap();
        assert_eq!(receipt.sequence, 1);
        assert_eq!(receipt.pad_id, "horn");
        assert_eq!(receipt.label, "Goal Horn");
        assert!((receipt.effective_gain - 0.68).abs() < 1e-6);
        assert_eq!(receipt.device.as_deref(), Some("Simulated Output 1"));
        assert_eq!(engine.backend().history().len(), 1);
    }

    #[test]
    fn ducking_reduces_gain_and_restores() {
        let mut engine = engine_with_pads();
        engine.set_master_volume(1.0);
        assert_eq!(engine.master_volume(), 1.0);

        let normal = engine.trigger("whip").unwrap();
        assert!((normal.effective_gain - 1.0).abs() < 1e-6);

        engine.duck(true);
        assert!(engine.is_ducked());
        let ducked = engine.trigger("whip").unwrap();
        assert!((ducked.effective_gain - DEFAULT_DUCK_FACTOR).abs() < 1e-6);
        assert_eq!(ducked.sequence, 2);

        engine.duck(false);
        assert!(!engine.is_ducked());
        let restored = engine.trigger("whip").unwrap();
        assert!((restored.effective_gain - 1.0).abs() < 1e-6);
        assert_eq!(restored.sequence, 3);
    }

    #[test]
    fn unknown_pad_returns_error() {
        let mut engine = engine_with_pads();
        assert_eq!(
            engine.trigger("missing"),
            Err(AudioError::PadNotFound("missing".to_string()))
        );
        assert!(engine.backend().history().is_empty());
    }

    #[test]
    fn load_bank_validates_sorts_and_keeps_old_bank_on_error() {
        let mut engine = SoundboardEngine::new(SimulatedBackend::new());
        let count = engine
            .load_bank(vec![
                SoundboardPad::new("b", "Bravo", "sfx/b.wav", 1.0).with_sort_order(2),
                SoundboardPad::new("a", "Alpha", "sfx/a.wav", 1.0).with_sort_order(1),
                SoundboardPad::new("c", "Charlie", "sfx/c.wav", 1.0).with_sort_order(2),
            ])
            .unwrap();
        assert_eq!(count, 3);
        let ids: Vec<&str> = engine.pads().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);

        // Invalid pad: bank is not replaced.
        let result = engine.load_bank(vec![SoundboardPad::new("bad", "Bad", "sfx/bad.flac", 1.0)]);
        assert!(result.is_err());
        assert_eq!(engine.pads().len(), 3);

        // Duplicate ids rejected.
        let result = engine.load_bank(vec![
            SoundboardPad::new("dup", "One", "sfx/one.wav", 1.0),
            SoundboardPad::new("dup", "Two", "sfx/two.wav", 1.0),
        ]);
        assert!(matches!(result, Err(AudioError::InvalidPad(_))));
        assert_eq!(engine.pads().len(), 3);
    }

    #[test]
    fn load_bank_from_db_reads_rows() {
        let db = CastDb::open_in_memory().unwrap();
        db.upsert_soundboard_pad(&SoundboardPadRecord {
            id: "pad-horn".into(),
            label: "Goal Horn".into(),
            file_path: "sfx/goal_horn.wav".into(),
            gain: 0.9,
            hotkey: Some("F1".into()),
            sort_order: 2,
        })
        .unwrap();
        db.upsert_soundboard_pad(&SoundboardPadRecord {
            id: "pad-whip".into(),
            label: "RedZone Whip".into(),
            file_path: "sfx/whip.ogg".into(),
            gain: 0.75,
            hotkey: Some("F2".into()),
            sort_order: 1,
        })
        .unwrap();

        let mut engine = SoundboardEngine::new(SimulatedBackend::new());
        let count = engine.load_bank_from_db(&db).unwrap();
        assert_eq!(count, 2);
        let ids: Vec<&str> = engine.pads().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["pad-whip", "pad-horn"]);
        assert_eq!(engine.pad("pad-horn").unwrap().hotkey.as_deref(), Some("F1"));
        assert_eq!(engine.pad("pad-horn").unwrap().gain, 0.9);
    }

    #[test]
    fn master_volume_clamps_to_unit_range() {
        let mut engine = engine_with_pads();
        engine.set_master_volume(2.0);
        assert_eq!(engine.master_volume(), 1.0);
        engine.set_master_volume(-1.0);
        assert_eq!(engine.master_volume(), 0.0);
        let receipt = engine.trigger("horn").unwrap();
        assert_eq!(receipt.effective_gain, 0.0);
        engine.set_master_volume(0.5);
        let receipt = engine.trigger("horn").unwrap();
        assert!((receipt.effective_gain - 0.4).abs() < 1e-6);
    }

    #[test]
    fn device_selection_and_unknown_device() {
        let mut engine = engine_with_pads();
        let devices = engine.list_output_devices();
        assert!(devices.len() >= 3);
        assert_eq!(engine.current_device().as_deref(), Some("Simulated Output 1"));

        engine.select_output_device("vb-cable input").unwrap();
        assert_eq!(engine.current_device().as_deref(), Some("VB-Cable Input"));
        let receipt = engine.trigger("horn").unwrap();
        assert_eq!(receipt.device.as_deref(), Some("VB-Cable Input"));

        let err = engine.select_output_device("No Such Device").unwrap_err();
        assert_eq!(err, AudioError::DeviceNotFound("No Such Device".to_string()));
        assert_eq!(engine.current_device().as_deref(), Some("VB-Cable Input"));
    }

    #[test]
    fn stop_all_delegates_to_backend() {
        let mut engine = engine_with_pads();
        engine.trigger("horn").unwrap();
        engine.trigger("whip").unwrap();
        engine.stop_all().unwrap();
        assert_eq!(engine.backend().stop_count(), 1);
        assert_eq!(engine.backend().history().len(), 2);
    }

    #[test]
    fn default_backend_plays_and_stops() {
        let mut backend = default_backend();
        let devices = backend.list_output_devices();
        let clip = AudioClip {
            pad_id: "p1".into(),
            label: "Test".into(),
            file_path: "sfx/test.wav".into(),
            gain: 1.0,
        };
        let receipt = backend.play(&clip).unwrap();
        assert_eq!(receipt.pad_id, "p1");
        assert!(receipt.effective_gain > 0.0);
        backend.stop_all().unwrap();
        if let Some(first) = devices.first() {
            backend.select_output_device(first).unwrap();
        }
    }
}
