//! OBS bridge used by the Director command core.
//!
//! The bridge is deliberately separate from `CoreState`: OBS may be offline,
//! slow, or restarting, so broadcast state changes never hold the state mutex
//! across a network call. The live implementation lazily connects to OBS
//! WebSocket v5; tests use a deterministic mock.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cast_obs::{
    ClearPanicReceipt, NoopOverlayNotifier, ObsConfig, ObsController, ObwsTransport, PanicReceipt,
    ReplayRequest, TakeMacroRequest, TakeReceipt,
};
use serde::{Deserialize, Serialize};

/// Last known OBS connection / action status, surfaced in the Director UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObsStatus {
    pub enabled: bool,
    pub connected: bool,
    pub last_action: Option<String>,
    pub last_error: Option<String>,
}

impl Default for ObsStatus {
    fn default() -> Self {
        Self {
            enabled: true,
            connected: false,
            last_action: None,
            last_error: None,
        }
    }
}

/// Result of one OBS operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObsActionResult {
    pub action: String,
    pub detail: String,
}

/// Async OBS side effects invoked by Director commands.
#[async_trait]
pub trait ObsBridge: Send + Sync {
    async fn take(&self, request: TakeMacroRequest) -> Result<ObsActionResult, String>;
    async fn set_panic(&self, active: bool, reason: &str) -> Result<ObsActionResult, String>;
    /// Save the replay buffer and return OBS's authoritative saved-file receipt.
    async fn save_replay(
        &self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, String>;
    fn status(&self) -> ObsStatus;
}

fn result(action: &str, detail: impl Into<String>) -> ObsActionResult {
    ObsActionResult {
        action: action.to_string(),
        detail: detail.into(),
    }
}

/// Real OBS WebSocket v5 bridge. The controller connects lazily and retries
/// with exponential backoff, so the desktop app stays usable with OBS closed.
pub struct LiveObsBridge {
    controller: tokio::sync::Mutex<ObsController<ObwsTransport>>,
    /// One replay save at a time so each OBS saved-path event is matched to the
    /// correct durable tag. This lock is separate from the controller so a
    /// 15-second save receipt wait can never block PANIC or TAKE.
    replay_gate: tokio::sync::Mutex<()>,
    /// Dedicated OBS connection used only for replay saves, so event streams
    /// do not compete with controller request/response traffic.
    replay_controller: tokio::sync::Mutex<ObsController<ObwsTransport>>,
    status: Arc<Mutex<ObsStatus>>,
}

impl LiveObsBridge {
    pub fn new(config: ObsConfig) -> Self {
        let transport = ObwsTransport::new(
            config.host.clone(),
            config.port,
            config.password.clone(),
        );
        let replay_transport = ObwsTransport::new(
            config.host.clone(),
            config.port,
            config.password.clone(),
        );
        Self {
            controller: tokio::sync::Mutex::new(ObsController::new(transport, config.clone())),
            replay_gate: tokio::sync::Mutex::new(()),
            replay_controller: tokio::sync::Mutex::new(ObsController::new(
                replay_transport,
                config,
            )),
            status: Arc::new(Mutex::new(ObsStatus::default())),
        }
    }

    pub fn from_env() -> Self {
        let mut config = ObsConfig::default();
        if let Ok(host) = std::env::var("HABIFF_CAST_OBS_HOST") {
            if !host.trim().is_empty() {
                config.host = host;
            }
        }
        if let Ok(port) = std::env::var("HABIFF_CAST_OBS_PORT") {
            if let Ok(port) = port.trim().parse::<u16>() {
                config.port = port;
            }
        }
        config.password = std::env::var("HABIFF_CAST_OBS_PASSWORD").ok();
        if let Ok(scene) = std::env::var("HABIFF_CAST_OBS_STANDBY_SCENE") {
            if !scene.trim().is_empty() {
                config.standby_scene = scene;
            }
        }
        Self::new(config)
    }

    fn record(&self, connected: bool, action: String, error: Option<String>) {
        if let Ok(mut status) = self.status.lock() {
            status.connected = connected;
            status.last_action = Some(action);
            status.last_error = error;
        }
    }

    fn record_error(&self, action: &str, error: impl Into<String>) -> String {
        let error = error.into();
        self.record(false, action.to_string(), Some(error.clone()));
        error
    }
}

#[async_trait]
impl ObsBridge for LiveObsBridge {
    async fn take(&self, request: TakeMacroRequest) -> Result<ObsActionResult, String> {
        let mut controller = self.controller.lock().await;
        match controller
            .take_macro(&request, &NoopOverlayNotifier)
            .await
        {
            Ok(TakeReceipt {
                target_scene,
                elapsed_ms,
                steps,
                ..
            }) => {
                let detail = format!(
                    "take -> {target_scene} in {elapsed_ms} ms ({} OBS steps)",
                    steps.len()
                );
                self.record(true, detail.clone(), None);
                Ok(result("take", detail))
            }
            Err(err) => Err(self.record_error("take", err.to_string())),
        }
    }

    async fn set_panic(&self, active: bool, reason: &str) -> Result<ObsActionResult, String> {
        let mut controller = self.controller.lock().await;
        if active {
            match controller.panic_standby(reason).await {
                Ok(PanicReceipt {
                    standby_scene,
                    global_bus_live,
                    elapsed_ms,
                    ..
                }) => {
                    let detail = format!(
                        "panic -> {standby_scene} in {elapsed_ms} ms (global bus live: {global_bus_live})"
                    );
                    self.record(true, detail.clone(), None);
                    Ok(result("panic_on", detail))
                }
                Err(err) => Err(self.record_error("panic_on", err.to_string())),
            }
        } else {
            match controller.clear_panic().await {
                Ok(Some(ClearPanicReceipt {
                    restored_scene,
                    global_bus_live,
                    elapsed_ms,
                    ..
                })) => {
                    let detail = format!(
                        "panic cleared -> {restored_scene} in {elapsed_ms} ms (global bus live: {global_bus_live})"
                    );
                    self.record(true, detail.clone(), None);
                    Ok(result("panic_off", detail))
                }
                Ok(None) => {
                    let detail = "panic was not active in OBS".to_string();
                    self.record(true, detail.clone(), None);
                    Ok(result("panic_off", detail))
                }
                Err(err) => Err(self.record_error("panic_off", err.to_string())),
            }
        }
    }

    async fn save_replay(
        &self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, String> {
        // Serialize saves so concurrent replay tags cannot claim each other's
        // OBS ReplayBufferSaved events. PANIC/TAKE use the separate controller
        // mutex and remain responsive while this waits.
        let _replay_guard = self.replay_gate.lock().await;
        let mut controller = self.replay_controller.lock().await;
        match controller
            .save_replay_buffer_with_tag(match_id, event_type, player)
            .await
        {
            Ok(receipt) => {
                let player_label = if receipt.player.is_empty() {
                    "n/a"
                } else {
                    receipt.player.as_str()
                };
                let detail = format!(
                    "replay buffer saved for {} ({}, player: {player_label}) -> {}",
                    receipt.match_id, receipt.event_type, receipt.saved_path
                );
                self.record(true, detail, None);
                Ok(receipt)
            }
            Err(err) => Err(self.record_error("save_replay", err.to_string())),
        }
    }

    fn status(&self) -> ObsStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// Deterministic OBS bridge for tests and CI.
#[derive(Clone, Default)]
pub struct MockObsBridge {
    calls: Arc<Mutex<Vec<String>>>,
    fail_next: Arc<Mutex<bool>>,
}

impl MockObsBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn fail_next(&self) {
        if let Ok(mut fail) = self.fail_next.lock() {
            *fail = true;
        }
    }

    fn push(&self, call: String) -> Result<ObsActionResult, String> {
        if let Ok(mut fail) = self.fail_next.lock() {
            if *fail {
                *fail = false;
                return Err("mock OBS failure".to_string());
            }
        }
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(call.clone());
        }
        Ok(result("mock", call))
    }
}

#[async_trait]
impl ObsBridge for MockObsBridge {
    async fn take(&self, request: TakeMacroRequest) -> Result<ObsActionResult, String> {
        self.push(format!(
            "take:{}:{}:{}",
            request.target_scene, request.observer_source, request.overlay_match_id
        ))
    }

    async fn set_panic(&self, active: bool, reason: &str) -> Result<ObsActionResult, String> {
        self.push(format!(
            "panic:{}:{reason}",
            if active { "on" } else { "off" }
        ))
    }

    async fn save_replay(
        &self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, String> {
        self.push(format!("replay:{match_id}:{event_type}:{player}"))?;
        let saved_path = format!(
            "replays/{match_id}/{event_type}-{}.mp4",
            self.calls().len()
        );
        Ok(ReplayRequest {
            tag: format!("{match_id}:{event_type}:{player}"),
            match_id: match_id.to_string(),
            event_type: event_type.to_string(),
            player: player.to_string(),
            requested_at_ms: cast_schema::types::now_ms(),
            saved_path,
        })
    }

    fn status(&self) -> ObsStatus {
        ObsStatus {
            enabled: true,
            connected: true,
            last_action: self.calls.lock().ok().and_then(|c| c.last().cloned()),
            last_error: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_bridge_status_starts_disconnected() {
        let bridge = LiveObsBridge::new(ObsConfig::default());
        let status = bridge.status();
        assert!(status.enabled);
        assert!(!status.connected);
        assert!(status.last_error.is_none());
    }

    #[tokio::test]
    async fn mock_bridge_records_take_panic_and_replay() {
        let bridge = MockObsBridge::new();
        bridge
            .take(TakeMacroRequest::producer(
                "Director - Match 2",
                "Observer SRT 01",
                "srt://observer-02:8890",
                "m2",
            ))
            .await
            .unwrap();
        bridge.set_panic(true, "test panic").await.unwrap();
        bridge.save_replay("m2", "goal", "Vex").await.unwrap();
        bridge.set_panic(false, "clear").await.unwrap();

        let calls = bridge.calls();
        assert_eq!(calls.len(), 4);
        assert!(calls[0].starts_with("take:Director - Match 2:Observer SRT 01:m2"));
        assert!(calls[1].starts_with("panic:on"));
        assert_eq!(calls[2], "replay:m2:goal:Vex");
        assert!(calls[3].starts_with("panic:off"));
        assert!(bridge.status().connected);
    }

    #[tokio::test]
    async fn mock_bridge_can_fail_without_panicking() {
        let bridge = MockObsBridge::new();
        bridge.fail_next();
        let err = bridge.set_panic(true, "boom").await.unwrap_err();
        assert_eq!(err, "mock OBS failure");
        assert!(bridge.calls().is_empty());
    }
}