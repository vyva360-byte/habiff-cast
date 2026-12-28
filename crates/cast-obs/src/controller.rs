//! OBS controller: Preview -> Take macros, Panic Standby override, replay
//! buffer triggers and reconnect handling.
//!
//! Broadcast safety:
//! - 100% manual Program cuts. `TakeTrigger::Telemetry` is always rejected.
//! - Every take is Preview -> Take in Studio Mode, with a read-only precheck
//!   before any mutation. A failed precheck leaves OBS untouched.
//! - Panic Standby cuts Program straight to the standby scene, mutes volatile
//!   capture sources, and keeps the Global Host Audio Bus live.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::audio_guard::GlobalAudioGuard;
use crate::error::ObsError;
use crate::transport::ObsTransport;

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 4455;
pub const DEFAULT_STANDBY_SCENE: &str = "STANDBY / INTERMISSION";
pub const DEFAULT_STINGER_TRANSITION: &str = "Habiff Stinger";
/// Transition used for PANIC cuts and restores. OBS always ships a `Cut`
/// transition; it switches Program immediately instead of waiting for the
/// configured 450 ms stinger (real OBS measured the stinger PANIC cut at
/// ~330 ms versus ~22 ms with `Cut`).
pub const DEFAULT_PANIC_TRANSITION: &str = "Cut";

/// Configuration for [`ObsController`].
#[derive(Clone, PartialEq, Eq)]
pub struct ObsConfig {
    pub host: String,
    pub port: u16,
    pub password: Option<String>,
    /// Scene that Panic Standby cuts to.
    pub standby_scene: String,
    /// Capture sources that must be muted during Panic Standby.
    pub volatile_sources: Vec<String>,
    /// Host microphone / soundboard inputs that must stay live at all times.
    pub global_audio_inputs: Vec<String>,
    pub stinger_transition: String,
    pub stinger_duration_ms: u64,
    /// Hard-cut transition used by PANIC engage/clear and preview safety cuts.
    pub panic_transition: String,
    pub reconnect_base_ms: u64,
    pub reconnect_max_ms: u64,
    pub max_reconnect_attempts: u32,
}

impl Default for ObsConfig {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            password: None,
            standby_scene: DEFAULT_STANDBY_SCENE.to_string(),
            volatile_sources: vec!["Desktop Capture".to_string(), "Game Capture".to_string()],
            global_audio_inputs: vec![
                "Host Mic 1".to_string(),
                "Host Mic 2".to_string(),
                "Soundboard Bus".to_string(),
            ],
            stinger_transition: DEFAULT_STINGER_TRANSITION.to_string(),
            stinger_duration_ms: 450,
            panic_transition: DEFAULT_PANIC_TRANSITION.to_string(),
            reconnect_base_ms: 250,
            reconnect_max_ms: 5000,
            max_reconnect_attempts: 5,
        }
    }
}

impl std::fmt::Debug for ObsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObsConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("standby_scene", &self.standby_scene)
            .field("volatile_sources", &self.volatile_sources)
            .field("global_audio_inputs", &self.global_audio_inputs)
            .field("stinger_transition", &self.stinger_transition)
            .field("stinger_duration_ms", &self.stinger_duration_ms)
            .field("panic_transition", &self.panic_transition)
            .field("reconnect_base_ms", &self.reconnect_base_ms)
            .field("reconnect_max_ms", &self.reconnect_max_ms)
            .field("max_reconnect_attempts", &self.max_reconnect_attempts)
            .finish()
    }
}

/// Exponential reconnect backoff: `base * 2^attempt`, capped at `max`.
pub fn reconnect_backoff_ms(attempt: u32, base_ms: u64, max_ms: u64) -> u64 {
    let factor = 1u64 << attempt.min(20);
    base_ms.saturating_mul(factor).min(max_ms)
}

/// Who initiated a take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeTrigger {
    /// A human producer pressed Take.
    Producer,
    /// A telemetry event (goal, heat spike, ...). Always rejected.
    Telemetry,
}

/// Request for an atomic Preview -> Take macro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeMacroRequest {
    pub trigger: TakeTrigger,
    pub target_scene: String,
    pub observer_source: String,
    pub srt_url: String,
    pub overlay_match_id: String,
    #[serde(default)]
    pub audio_cue: Option<String>,
}

impl TakeMacroRequest {
    /// Producer take for a match observer feed.
    pub fn producer(
        target_scene: impl Into<String>,
        observer_source: impl Into<String>,
        srt_url: impl Into<String>,
        overlay_match_id: impl Into<String>,
    ) -> Self {
        Self {
            trigger: TakeTrigger::Producer,
            target_scene: target_scene.into(),
            observer_source: observer_source.into(),
            srt_url: srt_url.into(),
            overlay_match_id: overlay_match_id.into(),
            audio_cue: None,
        }
    }

    pub fn with_audio_cue(mut self, cue: impl Into<String>) -> Self {
        self.audio_cue = Some(cue.into());
        self
    }
}

/// Result of a successful take macro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeReceipt {
    pub target_scene: String,
    pub overlay_match_id: String,
    pub stinger_fired: bool,
    pub steps: Vec<String>,
    pub elapsed_ms: u64,
}

/// Result of Panic Standby.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanicReceipt {
    pub reason: String,
    pub previous_scene: String,
    pub standby_scene: String,
    pub muted_sources: Vec<String>,
    pub global_bus_live: bool,
    pub elapsed_ms: u64,
}

/// Result of clearing Panic Standby.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearPanicReceipt {
    pub restored_scene: String,
    pub unmuted_sources: Vec<String>,
    pub global_bus_live: bool,
    pub elapsed_ms: u64,
}

/// Replay buffer save request with its tag metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayRequest {
    pub tag: String,
    pub match_id: String,
    pub event_type: String,
    pub player: String,
    pub requested_at_ms: i64,
}

/// Connection state of the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connected,
    Reconnecting { attempt: u32 },
}

/// Snapshot of OBS scenes, inputs and program/preview state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub scenes: Vec<String>,
    pub inputs: Vec<String>,
    pub program_scene: String,
    pub preview_scene: Option<String>,
    pub studio_mode: bool,
}

/// Receives the overlay match id at the overlay step of a take macro.
pub trait OverlayNotifier: Send + Sync {
    fn notify_match_switch(&self, match_id: &str);
}

/// No-op notifier for headless or test use.
pub struct NoopOverlayNotifier;

impl OverlayNotifier for NoopOverlayNotifier {
    fn notify_match_switch(&self, _match_id: &str) {}
}

/// OBS controller generic over an [`ObsTransport`].
pub struct ObsController<T: ObsTransport> {
    transport: T,
    config: ObsConfig,
    state: ConnectionState,
    reconnect_delays: Vec<u64>,
    inventory: Option<Inventory>,
    panic_previous_scene: Option<String>,
    panic_muted_sources: Vec<String>,
}

impl<T: ObsTransport> ObsController<T> {
    pub fn new(transport: T, config: ObsConfig) -> Self {
        Self {
            transport,
            config,
            state: ConnectionState::Disconnected,
            reconnect_delays: Vec::new(),
            inventory: None,
            panic_previous_scene: None,
            panic_muted_sources: Vec::new(),
        }
    }

    pub fn config(&self) -> &ObsConfig {
        &self.config
    }

    pub fn state(&self) -> ConnectionState {
        self.state
    }

    pub fn inventory(&self) -> Option<&Inventory> {
        self.inventory.as_ref()
    }

    /// Backoff delays (ms) that were waited before successful reconnect attempts.
    pub fn reconnect_delays(&self) -> &[u64] {
        &self.reconnect_delays
    }

    pub fn panic_active(&self) -> bool {
        self.panic_previous_scene.is_some()
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Connect with exponential backoff. Does not reconfigure OBS.
    async fn ensure_connected(&mut self) -> Result<(), ObsError> {
        if self.state == ConnectionState::Connected {
            return Ok(());
        }
        let max_attempts = self.config.max_reconnect_attempts.max(1);
        let mut attempt: u32 = 0;
        let mut last_error = String::new();
        loop {
            match self.transport.connect().await {
                Ok(()) => {
                    self.state = ConnectionState::Connected;
                    return Ok(());
                }
                Err(err) => {
                    last_error = err.0;
                    let attempts_made = attempt + 1;
                    if attempts_made >= max_attempts {
                        self.state = ConnectionState::Disconnected;
                        return Err(ObsError::ReconnectFailed {
                            attempts: attempts_made,
                            last_error,
                        });
                    }
                    let delay = reconnect_backoff_ms(
                        attempt,
                        self.config.reconnect_base_ms,
                        self.config.reconnect_max_ms,
                    );
                    self.reconnect_delays.push(delay);
                    self.state = ConnectionState::Reconnecting {
                        attempt: attempts_made,
                    };
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    attempt += 1;
                }
            }
        }
    }

    /// Connect, enforce Studio Mode and refresh the inventory.
    pub async fn connect(&mut self) -> Result<(), ObsError> {
        self.ensure_connected().await?;
        self.ensure_studio_mode_inner().await?;
        self.refresh_inventory().await?;
        Ok(())
    }

    /// Explicit reconnect after a dropped connection (OBS restart / network glitch).
    pub async fn reconnect(&mut self) -> Result<(), ObsError> {
        self.state = ConnectionState::Disconnected;
        self.inventory = None;
        self.connect().await
    }

    pub async fn disconnect(&mut self) -> Result<(), ObsError> {
        let result = self.transport.disconnect().await.map_err(ObsError::from);
        self.state = ConnectionState::Disconnected;
        self.inventory = None;
        result
    }

    async fn ensure_studio_mode_inner(&mut self) -> Result<(), ObsError> {
        if self.transport.studio_mode_enabled().await? {
            return Ok(());
        }
        self.transport.set_studio_mode_enabled(true).await?;
        if !self.transport.studio_mode_enabled().await? {
            return Err(ObsError::Transport(
                "Studio Mode could not be enabled in OBS".to_string(),
            ));
        }
        Ok(())
    }

    /// Public Studio Mode enforcement.
    pub async fn ensure_studio_mode(&mut self) -> Result<(), ObsError> {
        self.ensure_connected().await?;
        self.ensure_studio_mode_inner().await
    }

    async fn refresh_inventory(&mut self) -> Result<Inventory, ObsError> {
        let scenes = self.transport.list_scenes().await?;
        let inputs = self.transport.list_inputs().await?;
        let program_scene = self.transport.current_program_scene().await?;
        let studio_mode = self.transport.studio_mode_enabled().await?;
        let preview_scene = if studio_mode {
            self.transport.current_preview_scene().await?
        } else {
            None
        };
        let inventory = Inventory {
            scenes,
            inputs,
            program_scene,
            preview_scene,
            studio_mode,
        };
        self.inventory = Some(inventory.clone());
        Ok(inventory)
    }

    /// Read-only discovery of scenes, inputs and current program/preview.
    pub async fn discover(&mut self) -> Result<Inventory, ObsError> {
        self.ensure_connected().await?;
        self.refresh_inventory().await
    }

    /// Load a scene into Preview without touching Program.
    pub async fn preview_scene(&mut self, scene: &str) -> Result<(), ObsError> {
        self.ensure_connected().await?;
        let scenes = self.transport.list_scenes().await?;
        if !scenes.iter().any(|s| s == scene) {
            return Err(ObsError::PrecheckFailed(format!(
                "missing scene `{scene}`"
            )));
        }
        self.ensure_studio_mode_inner().await?;
        self.transport.set_current_preview_scene(scene).await?;
        if let Some(inv) = &mut self.inventory {
            inv.preview_scene = Some(scene.to_string());
        }
        Ok(())
    }

    /// Atomic Preview -> Take macro.
    ///
    /// Order of operations: stinger transition -> preview target scene ->
    /// update observer media source with the new SRT URL -> take -> overlay
    /// match switch -> optional audio cue. Telemetry triggers are rejected
    /// before any transport call. Precheck failures leave OBS untouched.
    pub async fn take_macro(
        &mut self,
        request: &TakeMacroRequest,
        notifier: &dyn OverlayNotifier,
    ) -> Result<TakeReceipt, ObsError> {
        let started = Instant::now();
        if request.trigger == TakeTrigger::Telemetry {
            return Err(ObsError::ManualTakeRequired);
        }
        self.ensure_connected().await?;

        // Read-only precheck before any mutation.
        let scenes = self.transport.list_scenes().await?;
        let inputs = self.transport.list_inputs().await?;
        let mut missing = Vec::new();
        if !scenes.iter().any(|s| s == &request.target_scene) {
            missing.push(format!("scene `{}`", request.target_scene));
        }
        if !inputs.iter().any(|i| i == &request.observer_source) {
            missing.push(format!("source `{}`", request.observer_source));
        }
        if !missing.is_empty() {
            return Err(ObsError::PrecheckFailed(format!(
                "missing {}",
                missing.join(", ")
            )));
        }

        self.ensure_studio_mode_inner().await?;

        let mut steps = Vec::new();

        // 1. Stinger transition.
        self.transport
            .set_current_transition(&self.config.stinger_transition, self.config.stinger_duration_ms)
            .await?;
        steps.push(format!(
            "set_transition:{}@{}ms",
            self.config.stinger_transition, self.config.stinger_duration_ms
        ));

        // 2. Preview the target scene (Preview -> Take lock).
        self.transport
            .set_current_preview_scene(&request.target_scene)
            .await?;
        steps.push(format!("preview_scene:{}", request.target_scene));
        // OBS Studio Mode can acknowledge SetCurrentPreviewScene before its UI
        // thread has staged the new preview. Triggering inside that window
        // cuts Program to the OLD preview scene (reproduced on real OBS 32.2
        // under load: Program jumped to STANDBY while the Director UI reported
        // the requested match). Wait for readback confirmation first.
        self.confirm_preview_scene(&request.target_scene).await?;

        // 3. Point the observer media source at the new SRT feed.
        let settings = json!({
            "input": request.srt_url,
            "restart_on_active": true,
            "close_when_inactive": false
        });
        self.transport
            .set_input_settings(&request.observer_source, settings)
            .await?;
        steps.push(format!(
            "observer_source:{}={}",
            request.observer_source, request.srt_url
        ));

        // 4. Take.
        self.transport.trigger_studio_transition().await?;
        steps.push("trigger_studio_transition".to_string());

        // 5. Overlay match id switch.
        notifier.notify_match_switch(&request.overlay_match_id);
        steps.push(format!("overlay_switch:{}", request.overlay_match_id));

        // 6. Optional audio cue (played on the global audio bus by cast-audio).
        if let Some(cue) = &request.audio_cue {
            steps.push(format!("audio_cue:{cue}"));
        }

        self.inventory = None;
        Ok(TakeReceipt {
            target_scene: request.target_scene.clone(),
            overlay_match_id: request.overlay_match_id.clone(),
            stinger_fired: true,
            steps,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Poll `CurrentPreviewScene` until OBS confirms `expected` is staged.
    /// Bounded to 2 s; fails the take before any Program cut if OBS never
    /// confirms.
    async fn confirm_preview_scene(&mut self, expected: &str) -> Result<(), ObsError> {
        const TIMEOUT: Duration = Duration::from_millis(2000);
        const POLL: Duration = Duration::from_millis(15);
        let started = Instant::now();
        let mut last = self.transport.current_preview_scene().await?;
        loop {
            if last.as_deref() == Some(expected) {
                return Ok(());
            }
            if started.elapsed() >= TIMEOUT {
                return Err(ObsError::PrecheckFailed(format!(
                    "OBS did not confirm preview scene `{expected}` within {} ms (OBS reports {:?})",
                    TIMEOUT.as_millis(),
                    last
                )));
            }
            tokio::time::sleep(POLL).await;
            last = self.transport.current_preview_scene().await?;
        }
    }

    /// Check that the configured global audio buses exist and are live.
    pub async fn global_audio_guard_check(&mut self) -> Result<(), ObsError> {
        self.ensure_connected().await?;
        let guard = GlobalAudioGuard::from_config(&self.config);
        guard.verify(&mut self.transport).await
    }

    /// One-tap Panic Standby override.
    ///
    /// Cuts Program directly to the standby/intermission scene, mutes all
    /// volatile capture sources, and keeps the Global Host Audio Bus live.
    pub async fn panic_standby(&mut self, reason: &str) -> Result<PanicReceipt, ObsError> {
        let started = Instant::now();
        let guard = GlobalAudioGuard::from_config(&self.config);
        guard.validate_config()?;
        self.ensure_connected().await?;

        // Read-only prechecks first: standby scene and global audio inputs must exist.
        let scenes = self.transport.list_scenes().await?;
        if !scenes.iter().any(|s| s == &self.config.standby_scene) {
            return Err(ObsError::PrecheckFailed(format!(
                "standby scene `{}` not found",
                self.config.standby_scene
            )));
        }
        let inputs = self.transport.list_inputs().await?;
        for global in &guard.global_audio_inputs {
            if !inputs.iter().any(|i| i == global) {
                return Err(ObsError::AudioGuardViolation(format!(
                    "global audio input `{global}` is missing from OBS"
                )));
            }
        }

        let previous_scene = match &self.panic_previous_scene {
            Some(scene) => scene.clone(),
            None => {
                let current = self.transport.current_program_scene().await?;
                self.panic_previous_scene = Some(current.clone());
                current
            }
        };

        // 1. Cut Program directly to the standby scene with the hard-cut
        //    transition, so PANIC never waits for the 450 ms stinger.
        self.transport
            .set_current_transition(&self.config.panic_transition, 0)
            .await?;
        self.transport
            .set_current_program_scene(&self.config.standby_scene)
            .await?;

        // 2. Mute volatile capture sources (desktop / game capture).
        let mut muted_sources = Vec::new();
        for source in &self.config.volatile_sources {
            if inputs.iter().any(|i| i == source) {
                self.transport.set_input_muted(source, true).await?;
                if !self.panic_muted_sources.contains(source) {
                    self.panic_muted_sources.push(source.clone());
                }
                muted_sources.push(source.clone());
            }
        }

        // 3. Keep (or restore) the Global Host Audio Bus live.
        for global in &guard.global_audio_inputs {
            if self.transport.input_muted(global).await? {
                self.transport.set_input_muted(global, false).await?;
            }
            if self.transport.input_muted(global).await? {
                return Err(ObsError::AudioGuardViolation(format!(
                    "global audio input `{global}` could not be kept live"
                )));
            }
        }

        if let Some(inv) = &mut self.inventory {
            inv.program_scene = self.config.standby_scene.clone();
        }

        Ok(PanicReceipt {
            reason: reason.to_string(),
            previous_scene,
            standby_scene: self.config.standby_scene.clone(),
            muted_sources,
            global_bus_live: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Clear Panic Standby: restore the previous Program scene and unmute the
    /// sources that panic muted. Returns `None` when panic is not active.
    pub async fn clear_panic(&mut self) -> Result<Option<ClearPanicReceipt>, ObsError> {
        let Some(previous_scene) = self.panic_previous_scene.clone() else {
            return Ok(None);
        };
        let started = Instant::now();
        self.ensure_connected().await?;

        // Restore with the same hard cut so panic clear is immediate too.
        self.transport
            .set_current_transition(&self.config.panic_transition, 0)
            .await?;
        self.transport
            .set_current_program_scene(&previous_scene)
            .await?;

        let mut unmuted_sources = Vec::new();
        let muted = std::mem::take(&mut self.panic_muted_sources);
        for source in &muted {
            self.transport.set_input_muted(source, false).await?;
            unmuted_sources.push(source.clone());
        }

        let guard = GlobalAudioGuard::from_config(&self.config);
        let mut global_bus_live = true;
        for global in &guard.global_audio_inputs {
            if self
                .transport
                .list_inputs()
                .await?
                .iter()
                .any(|i| i == global)
            {
                if self.transport.input_muted(global).await? {
                    global_bus_live = false;
                }
            } else {
                global_bus_live = false;
            }
        }

        self.panic_previous_scene = None;
        if let Some(inv) = &mut self.inventory {
            inv.program_scene = previous_scene.clone();
        }

        Ok(Some(ClearPanicReceipt {
            restored_scene: previous_scene,
            unmuted_sources,
            global_bus_live,
            elapsed_ms: started.elapsed().as_millis() as u64,
        }))
    }

    /// Trigger the OBS Replay Buffer and tag it with match/event/player info.
    pub async fn save_replay_buffer_with_tag(
        &mut self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, ObsError> {
        self.ensure_connected().await?;
        self.transport.save_replay_buffer().await?;
        Ok(ReplayRequest {
            tag: format!("{match_id}:{event_type}:{player}"),
            match_id: match_id.to_string(),
            event_type: event_type.to_string(),
            player: player.to_string(),
            requested_at_ms: cast_schema::types::now_ms(),
        })
    }
}

