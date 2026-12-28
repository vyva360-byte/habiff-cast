//! Deterministic in-memory OBS transport for tests and dry runs.

use std::collections::HashMap;

use async_trait::async_trait;
use serde_json::Value;

use crate::controller::OverlayNotifier;
use crate::transport::{ObsTransport, TransportError};

/// A recorded transport call.
#[derive(Debug, Clone, PartialEq)]
pub enum ObsCall {
    Connect,
    Disconnect,
    ListScenes,
    ListInputs,
    CurrentProgramScene,
    CurrentPreviewScene,
    ProbeStudioMode,
    SetStudioMode(bool),
    SetPreviewScene(String),
    SetProgramScene(String),
    SetTransition { name: String, duration_ms: u64 },
    SetInputSettings { input: String, settings: Value },
    SetInputMuted { input: String, muted: bool },
    ProbeInputMuted(String),
    TriggerStudioTransition,
    SaveReplayBuffer,
}

impl ObsCall {
    /// True for calls that change OBS state (as opposed to read-only probes).
    pub fn is_mutating(&self) -> bool {
        matches!(
            self,
            ObsCall::SetStudioMode(_)
                | ObsCall::SetPreviewScene(_)
                | ObsCall::SetProgramScene(_)
                | ObsCall::SetTransition { .. }
                | ObsCall::SetInputSettings { .. }
                | ObsCall::SetInputMuted { .. }
                | ObsCall::TriggerStudioTransition
                | ObsCall::SaveReplayBuffer
        )
    }
}

/// Simulated OBS instance with the same Studio Mode semantics as the real one.
pub struct MockTransport {
    pub scenes: Vec<String>,
    pub inputs: Vec<String>,
    pub muted: HashMap<String, bool>,
    pub program_scene: String,
    pub preview_scene: String,
    /// Simulates OBS Studio Mode staging a preview switch asynchronously:
    /// after `set_current_preview_scene`, `current_preview_scene` returns the
    /// old value for this many readbacks before the new scene becomes visible.
    pub preview_commit_readbacks: usize,
    pending_preview: Option<String>,
    pub studio_mode: bool,
    pub connected: bool,
    pub connect_attempts: u32,
    pub fail_connects_remaining: usize,
    pub stinger_transition: Option<(String, u64)>,
    pub input_settings: Vec<(String, Value)>,
    pub replay_saves: u32,
    pub calls: Vec<ObsCall>,
}

impl Default for MockTransport {
    fn default() -> Self {
        Self {
            scenes: vec![
                "Director - Match 1".to_string(),
                "Director - Match 2".to_string(),
                "STANDBY / INTERMISSION".to_string(),
            ],
            inputs: vec![
                "Observer SRT 01".to_string(),
                "Desktop Capture".to_string(),
                "Game Capture".to_string(),
                "Host Mic 1".to_string(),
                "Host Mic 2".to_string(),
                "Soundboard Bus".to_string(),
            ],
            muted: HashMap::new(),
            program_scene: "Director - Match 1".to_string(),
            preview_scene: "Director - Match 2".to_string(),
            preview_commit_readbacks: 0,
            pending_preview: None,
            studio_mode: true,
            connected: false,
            connect_attempts: 0,
            fail_connects_remaining: 0,
            stinger_transition: None,
            input_settings: Vec::new(),
            replay_saves: 0,
            calls: Vec::new(),
        }
    }
}

impl MockTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_connect_failures(mut self, failures: usize) -> Self {
        self.fail_connects_remaining = failures;
        self
    }

    pub fn with_studio_mode(mut self, enabled: bool) -> Self {
        self.studio_mode = enabled;
        self
    }

    pub fn without_scene(mut self, name: &str) -> Self {
        self.scenes.retain(|s| s != name);
        self
    }

    pub fn without_input(mut self, name: &str) -> Self {
        self.inputs.retain(|i| i != name);
        self
    }

    pub fn with_muted(mut self, input: &str, muted: bool) -> Self {
        self.muted.insert(input.to_string(), muted);
        self
    }

    /// Simulate a dropped connection (OBS restart / network glitch). The next
    /// `fail_next` connect attempts fail before a connect succeeds.
    pub fn drop_connection(&mut self, fail_next: usize) {
        self.connected = false;
        self.fail_connects_remaining = fail_next;
    }

    pub fn is_muted(&self, input: &str) -> bool {
        *self.muted.get(input).unwrap_or(&false)
    }

    pub fn mutating_calls(&self) -> Vec<&ObsCall> {
        self.calls.iter().filter(|c| c.is_mutating()).collect()
    }

    pub fn calls_of(&self, pred: impl Fn(&ObsCall) -> bool) -> Vec<&ObsCall> {
        self.calls.iter().filter(|c| pred(c)).collect()
    }

    fn require_connected(&self) -> Result<(), TransportError> {
        if self.connected {
            Ok(())
        } else {
            Err(TransportError("mock OBS is not connected".to_string()))
        }
    }
}

#[async_trait]
impl ObsTransport for MockTransport {
    async fn connect(&mut self) -> Result<(), TransportError> {
        self.connect_attempts += 1;
        if self.fail_connects_remaining > 0 {
            self.fail_connects_remaining -= 1;
            return Err(TransportError("connection refused (simulated)".to_string()));
        }
        self.connected = true;
        self.calls.push(ObsCall::Connect);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.connected = false;
        self.calls.push(ObsCall::Disconnect);
        Ok(())
    }

    async fn list_scenes(&mut self) -> Result<Vec<String>, TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::ListScenes);
        Ok(self.scenes.clone())
    }

    async fn list_inputs(&mut self) -> Result<Vec<String>, TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::ListInputs);
        Ok(self.inputs.clone())
    }

    async fn current_program_scene(&mut self) -> Result<String, TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::CurrentProgramScene);
        Ok(self.program_scene.clone())
    }

    async fn current_preview_scene(&mut self) -> Result<Option<String>, TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::CurrentPreviewScene);
        if let Some(pending) = self.pending_preview.clone() {
            if self.preview_commit_readbacks == 0 {
                self.preview_scene = pending;
                self.pending_preview = None;
            } else {
                self.preview_commit_readbacks -= 1;
            }
        }
        if self.studio_mode {
            Ok(Some(self.preview_scene.clone()))
        } else {
            Ok(None)
        }
    }

    async fn set_current_program_scene(&mut self, scene: &str) -> Result<(), TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::SetProgramScene(scene.to_string()));
        self.program_scene = scene.to_string();
        Ok(())
    }

    async fn set_current_preview_scene(&mut self, scene: &str) -> Result<(), TransportError> {
        self.require_connected()?;
        if !self.studio_mode {
            return Err(TransportError(
                "preview scene requires Studio Mode".to_string(),
            ));
        }
        self.calls
            .push(ObsCall::SetPreviewScene(scene.to_string()));
        if self.preview_commit_readbacks > 0 {
            self.pending_preview = Some(scene.to_string());
        } else {
            self.preview_scene = scene.to_string();
            self.pending_preview = None;
        }
        Ok(())
    }

    async fn studio_mode_enabled(&mut self) -> Result<bool, TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::ProbeStudioMode);
        Ok(self.studio_mode)
    }

    async fn set_studio_mode_enabled(&mut self, enabled: bool) -> Result<(), TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::SetStudioMode(enabled));
        self.studio_mode = enabled;
        Ok(())
    }

    async fn set_current_transition(
        &mut self,
        name: &str,
        duration_ms: u64,
    ) -> Result<(), TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::SetTransition {
            name: name.to_string(),
            duration_ms,
        });
        self.stinger_transition = Some((name.to_string(), duration_ms));
        Ok(())
    }

    async fn set_input_settings(
        &mut self,
        input: &str,
        settings: Value,
    ) -> Result<(), TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::SetInputSettings {
            input: input.to_string(),
            settings: settings.clone(),
        });
        self.input_settings.push((input.to_string(), settings));
        Ok(())
    }

    async fn set_input_muted(&mut self, input: &str, muted: bool) -> Result<(), TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::SetInputMuted {
            input: input.to_string(),
            muted,
        });
        self.muted.insert(input.to_string(), muted);
        Ok(())
    }

    async fn input_muted(&mut self, input: &str) -> Result<bool, TransportError> {
        self.require_connected()?;
        self.calls
            .push(ObsCall::ProbeInputMuted(input.to_string()));
        Ok(self.is_muted(input))
    }

    async fn trigger_studio_transition(&mut self) -> Result<(), TransportError> {
        self.require_connected()?;
        if !self.studio_mode {
            return Err(TransportError(
                "studio transition requires Studio Mode".to_string(),
            ));
        }
        self.calls.push(ObsCall::TriggerStudioTransition);
        self.program_scene = self.preview_scene.clone();
        Ok(())
    }

    async fn save_replay_buffer(&mut self) -> Result<(), TransportError> {
        self.require_connected()?;
        self.calls.push(ObsCall::SaveReplayBuffer);
        self.replay_saves += 1;
        Ok(())
    }
}

/// Records overlay match switches so tests can assert the overlay step.
#[derive(Default)]
pub struct RecordingOverlayNotifier {
    calls: std::sync::Mutex<Vec<String>>,
}

impl RecordingOverlayNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("notifier lock").clone()
    }

    pub fn last(&self) -> Option<String> {
        self.calls.lock().expect("notifier lock").last().cloned()
    }
}

impl OverlayNotifier for RecordingOverlayNotifier {
    fn notify_match_switch(&self, match_id: &str) {
        self.calls
            .lock()
            .expect("notifier lock")
            .push(match_id.to_string());
    }
}
