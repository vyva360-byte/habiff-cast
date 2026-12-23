//! Windows audio backend built on rodio 0.20 and CPAL 0.15.
//!
//! This module is compiled only on Windows. Playback is mixed through
//! short-lived `Sink`s on one output stream so multiple pads can overlap.
//! Device selection re-opens the stream on the chosen output device.

use std::fs::File;
use std::io::BufReader;

use cpal::traits::{DeviceTrait, HostTrait};
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};

use crate::engine::{effective_gain, AudioBackend, AudioClip, AudioError, PlayReceipt};

pub struct RodioBackend {
    devices: Vec<String>,
    selected_device: Option<String>,
    master_volume: f32,
    duck: f32,
    stream: Option<OutputStream>,
    handle: Option<OutputStreamHandle>,
    sinks: Vec<Sink>,
    sequence: u64,
}

impl RodioBackend {
    pub fn new() -> Self {
        let devices = list_device_names();
        let selected_device = cpal::default_host()
            .default_output_device()
            .and_then(|d| d.name().ok())
            .or_else(|| devices.first().cloned());
        Self {
            devices,
            selected_device,
            master_volume: 0.85,
            duck: 1.0,
            stream: None,
            handle: None,
            sinks: Vec::new(),
            sequence: 0,
        }
    }

    /// Open the output stream on the selected device (or the system default).
    fn ensure_stream(&mut self) -> Result<(), AudioError> {
        if self.handle.is_some() {
            return Ok(());
        }
        let opened = self.open_selected_stream().or_else(|selected_err| {
            OutputStream::try_default().map_err(|default_err| {
                AudioError::Backend(format!(
                    "selected device: {selected_err}; default device: {default_err}"
                ))
            })
        });
        let (stream, handle) = opened?;
        self.stream = Some(stream);
        self.handle = Some(handle);
        Ok(())
    }

    fn open_selected_stream(
        &self,
    ) -> Result<(OutputStream, OutputStreamHandle), AudioError> {
        let name = self
            .selected_device
            .clone()
            .ok_or_else(|| AudioError::DeviceNotFound("no output device selected".into()))?;
        let device = find_device(&name)
            .ok_or_else(|| AudioError::DeviceNotFound(name.clone()))?;
        OutputStream::try_from_device(&device)
            .map_err(|e| AudioError::Backend(format!("cannot open `{name}`: {e}")))
    }

    fn prune_finished_sinks(&mut self) {
        self.sinks.retain(|sink| !sink.empty());
    }
}

impl Default for RodioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for RodioBackend {
    fn play(&mut self, clip: &AudioClip) -> Result<PlayReceipt, AudioError> {
        self.prune_finished_sinks();
        self.ensure_stream()?;
        let handle = self
            .handle
            .as_ref()
            .ok_or_else(|| AudioError::Backend("output stream is not open".into()))?;

        let file = File::open(&clip.file_path)
            .map_err(|e| AudioError::Backend(format!("cannot open `{}`: {e}", clip.file_path)))?;
        let source = Decoder::new(BufReader::new(file))
            .map_err(|e| AudioError::Backend(format!("cannot decode `{}`: {e}", clip.file_path)))?;
        let sink = Sink::try_new(handle)
            .map_err(|e| AudioError::Backend(format!("cannot create mixer sink: {e}")))?;

        let gain = effective_gain(clip.gain, self.master_volume, self.duck);
        sink.set_volume(gain);
        sink.append(source);
        self.sinks.push(sink);

        self.sequence += 1;
        Ok(PlayReceipt {
            sequence: self.sequence,
            pad_id: clip.pad_id.clone(),
            label: clip.label.clone(),
            file_path: clip.file_path.clone(),
            effective_gain: gain,
            device: self.selected_device.clone(),
        })
    }

    fn stop_all(&mut self) -> Result<(), AudioError> {
        for sink in self.sinks.drain(..) {
            sink.stop();
        }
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
            .cloned()
            .ok_or_else(|| AudioError::DeviceNotFound(name.to_string()))?;
        // Stop current cues and drop the old stream so the next play reopens
        // the selected output device.
        for sink in self.sinks.drain(..) {
            sink.stop();
        }
        self.handle = None;
        self.stream = None;
        self.selected_device = Some(found);
        Ok(())
    }

    fn current_device(&self) -> Option<String> {
        self.selected_device.clone()
    }
}

fn list_device_names() -> Vec<String> {
    let host = cpal::default_host();
    let mut names = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            if let Ok(name) = device.name() {
                names.push(name);
            }
        }
    }
    names
}

fn find_device(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let devices = host.output_devices().ok()?;
    for device in devices {
        if let Ok(device_name) = device.name() {
            if device_name.eq_ignore_ascii_case(name) {
                return Some(device);
            }
        }
    }
    None
}
