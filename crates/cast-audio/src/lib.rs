//! # cast-audio
//!
//! Low-latency soundboard playback engine for HABIFF CAST.
//!
//! Sounds are routed to a dedicated OBS audio bus (for example VB-Audio Cable
//! or "OBS Virtual Audio") so host microphones and game audio stay on separate
//! persistent buses.
//!
//! - [`SoundboardEngine`] owns the pad bank, master volume and ducking state.
//! - [`AudioBackend`] abstracts playback: `RodioBackend` (rodio + CPAL) on
//!   Windows, `SimulatedBackend` everywhere else for CI and headless rigs.
//! - Effective gain = pad gain x master volume x duck factor, clamped to
//!   0.0..=2.0.

pub mod engine;
#[cfg(target_os = "windows")]
pub mod rodio_backend;
pub mod threaded;

pub use engine::{
    default_backend, effective_gain, is_supported_audio_file, AudioBackend, AudioClip, AudioError,
    PlayReceipt, SimulatedBackend, SoundboardEngine, SoundboardPad, DEFAULT_DUCK_FACTOR,
    DEFAULT_MASTER_VOLUME, MAX_GAIN, MIN_GAIN, SUPPORTED_EXTENSIONS,
};
pub use threaded::ThreadedAudioBackend;
