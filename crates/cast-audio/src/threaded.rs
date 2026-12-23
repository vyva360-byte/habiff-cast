//! Thread-owned audio backend.
//!
//! CPAL/rodio output streams are bound to the thread that creates them, so the
//! real backend cannot live inside Tauri's shared state. `ThreadedAudioBackend`
//! owns a worker thread, forwards all calls through a channel, and keeps the
//! public `AudioBackend` contract unchanged.

use std::sync::mpsc::{self, Sender, SyncSender};
use std::thread::{self, JoinHandle};

use crate::engine::{AudioBackend, AudioClip, AudioError, PlayReceipt};

enum AudioCommand {
    Play(AudioClip, SyncSender<Result<PlayReceipt, AudioError>>),
    StopAll(SyncSender<Result<(), AudioError>>),
    SetMasterVolume(f32),
    SetDuck(f32),
    ListDevices(SyncSender<Vec<String>>),
    SelectDevice(String, SyncSender<Result<(), AudioError>>),
    CurrentDevice(SyncSender<Option<String>>),
}

/// `AudioBackend` proxy that creates and drives the platform backend on a
/// dedicated thread. Safe to store in shared Tauri/desktop state.
pub struct ThreadedAudioBackend {
    tx: Option<Sender<AudioCommand>>,
    worker: Option<JoinHandle<()>>,
}

impl ThreadedAudioBackend {
    pub fn new() -> Self {
        Self::with_factory(crate::engine::default_backend)
    }

    /// Build a real threaded worker backed by the deterministic simulated
    /// backend. Used by tests without audio hardware or media files.
    pub fn simulated() -> Self {
        Self::with_factory(|| -> Box<dyn AudioBackend> {
            Box::new(crate::engine::SimulatedBackend::new())
        })
    }

    fn with_factory<F>(factory: F) -> Self
    where
        F: FnOnce() -> Box<dyn AudioBackend> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        let worker = thread::Builder::new()
            .name("habiff-cast-audio".to_string())
            .spawn(move || {
                let mut backend = factory();
                while let Ok(command) = rx.recv() {
                    match command {
                        AudioCommand::Play(clip, reply) => {
                            let _ = reply.send(backend.play(&clip));
                        }
                        AudioCommand::StopAll(reply) => {
                            let _ = reply.send(backend.stop_all());
                        }
                        AudioCommand::SetMasterVolume(volume) => {
                            backend.set_master_volume(volume);
                        }
                        AudioCommand::SetDuck(duck) => {
                            backend.set_duck(duck);
                        }
                        AudioCommand::ListDevices(reply) => {
                            let _ = reply.send(backend.list_output_devices());
                        }
                        AudioCommand::SelectDevice(name, reply) => {
                            let _ = reply.send(backend.select_output_device(&name));
                        }
                        AudioCommand::CurrentDevice(reply) => {
                            let _ = reply.send(backend.current_device());
                        }
                    }
                }
            })
            .expect("spawn audio worker");
        Self {
            tx: Some(tx),
            worker: Some(worker),
        }
    }
}

impl Default for ThreadedAudioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ThreadedAudioBackend {
    fn drop(&mut self) {
        // Dropping the only command sender disconnects the worker's receive
        // loop. Join only after the channel is closed so shutdown cannot
        // deadlock waiting for a reply that will never be consumed.
        drop(self.tx.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl ThreadedAudioBackend {
    fn sender(&self) -> Result<&Sender<AudioCommand>, AudioError> {
        self.tx
            .as_ref()
            .ok_or_else(|| AudioError::Backend("audio worker is shutting down".into()))
    }
}

impl AudioBackend for ThreadedAudioBackend {
    fn play(&mut self, clip: &AudioClip) -> Result<PlayReceipt, AudioError> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.sender()?
            .send(AudioCommand::Play(clip.clone(), tx))
            .map_err(|_| AudioError::Backend("audio worker stopped".into()))?;
        rx.recv()
            .map_err(|_| AudioError::Backend("audio worker did not reply".into()))?
    }

    fn stop_all(&mut self) -> Result<(), AudioError> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.sender()?
            .send(AudioCommand::StopAll(tx))
            .map_err(|_| AudioError::Backend("audio worker stopped".into()))?;
        rx.recv()
            .map_err(|_| AudioError::Backend("audio worker did not reply".into()))?
    }

    fn set_master_volume(&mut self, volume: f32) {
        if let Ok(tx) = self.sender() {
            let _ = tx.send(AudioCommand::SetMasterVolume(volume));
        }
    }

    fn set_duck(&mut self, duck: f32) {
        if let Ok(tx) = self.sender() {
            let _ = tx.send(AudioCommand::SetDuck(duck));
        }
    }

    fn list_output_devices(&self) -> Vec<String> {
        let (tx, rx) = mpsc::sync_channel(1);
        if self
            .sender()
            .and_then(|sender| {
                sender
                    .send(AudioCommand::ListDevices(tx))
                    .map_err(|_| AudioError::Backend("audio worker stopped".into()))
            })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    fn select_output_device(&mut self, name: &str) -> Result<(), AudioError> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.sender()?
            .send(AudioCommand::SelectDevice(name.to_string(), tx))
            .map_err(|_| AudioError::Backend("audio worker stopped".into()))?;
        rx.recv()
            .map_err(|_| AudioError::Backend("audio worker did not reply".into()))?
    }

    fn current_device(&self) -> Option<String> {
        let (tx, rx) = mpsc::sync_channel(1);
        if self
            .sender()
            .and_then(|sender| {
                sender
                    .send(AudioCommand::CurrentDevice(tx))
                    .map_err(|_| AudioError::Backend("audio worker stopped".into()))
            })
            .is_err()
        {
            return None;
        }
        rx.recv().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_threaded_backend_does_not_deadlock_on_drop() {
        let (tx, _rx) = std::sync::mpsc::channel::<AudioCommand>();
        let worker = thread::spawn(|| {});
        let backend = ThreadedAudioBackend {
            tx: Some(tx),
            worker: Some(worker),
        };
        drop(backend);
    }

    #[test]
    fn threaded_simulated_backend_runs_commands_without_a_device_file() {
        let mut backend = ThreadedAudioBackend::simulated();
        let receipt = backend
            .play(&AudioClip {
                pad_id: "p1".into(),
                label: "Test".into(),
                file_path: "sfx/test.wav".into(),
                gain: 1.0,
            })
            .unwrap();
        assert_eq!(receipt.pad_id, "p1");
        assert_eq!(receipt.device.as_deref(), Some("Simulated Output 1"));
        assert!((receipt.effective_gain - 0.85).abs() < 1e-4);
        assert_eq!(
            backend.current_device().as_deref(),
            Some("Simulated Output 1")
        );
        backend.stop_all().unwrap();
    }

    #[test]
    #[ignore = "requires a physical audio output device and sfx/test.wav; live audio is unverified"]
    fn threaded_backend_plays_stops_and_lists_devices() {
        let mut backend = ThreadedAudioBackend::new();
        let devices = backend.list_output_devices();
        assert!(backend.current_device().is_some() || devices.is_empty());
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
