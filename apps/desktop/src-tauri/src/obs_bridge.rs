//! cast-obs bridge used by the Director command core.
//!
//! The Director commands are synchronous, while [`ObsController`] is async and
//! talks to OBS over WebSocket v5. [`CastObsBridge`] owns the controller on a
//! dedicated worker thread and exposes blocking `take` / `panic` /
//! `clear_panic` / `save_replay` calls with a timeout.
//!
//! In the Tauri shell the Director core attaches a live bridge backed by
//! [`ObwsTransport`], so TAKE fires the real stinger macro, PANIC runs the
//! real intermission cut and replay tagging saves the OBS replay buffer. Tests
//! and the browser preview run without a bridge (simulated mode) or with the
//! deterministic [`MockObsBridge`].

use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use cast_obs::{
    ClearPanicReceipt, NoopOverlayNotifier, ObsConfig, ObsController, ObsError, ObsTransport,
    ObwsTransport, PanicReceipt, ReplayRequest, TakeMacroRequest, TakeReceipt,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// Host of the OBS WebSocket v5 server. Defaults to `127.0.0.1`.
pub const OBS_HOST_ENV: &str = "HABIFF_CAST_OBS_HOST";
/// Port of the OBS WebSocket v5 server. Defaults to `4455`.
pub const OBS_PORT_ENV: &str = "HABIFF_CAST_OBS_PORT";
/// Optional OBS WebSocket password.
pub const OBS_PASSWORD_ENV: &str = "HABIFF_CAST_OBS_PASSWORD";
/// Scene PANIC cuts to. Defaults to `STANDBY / INTERMISSION`.
pub const OBS_STANDBY_SCENE_ENV: &str = "HABIFF_CAST_OBS_STANDBY_SCENE";
/// Scene name prefix for matches. Defaults to `Director - Match `.
pub const OBS_SCENE_PREFIX_ENV: &str = "HABIFF_CAST_OBS_SCENE_PREFIX";
/// OBS media source repointed at the target match SRT feed. Defaults to
/// `Observer SRT 01`.
pub const OBS_OBSERVER_SOURCE_ENV: &str = "HABIFF_CAST_OBS_OBSERVER_SOURCE";

/// Audio cue recorded on every desktop TAKE macro.
pub const TAKE_AUDIO_CUE: &str = "SFX_REDZONE_WHIP";

/// MediaMTX SRT ingest port used when a match feed has no explicit port.
pub const SRT_INGEST_PORT: u16 = 8890;

/// Deadline for one OBS job. The worker enforces this deadline and cancels the
/// in-flight transport future; the caller adds a short grace period for the
/// worker's timeout reply to arrive.
pub const OBS_BRIDGE_TIMEOUT: Duration = Duration::from_secs(10);

/// Extra time the caller waits after [`OBS_BRIDGE_TIMEOUT`] before it treats
/// the worker itself as wedged.
const OBS_REPLY_GRACE: Duration = Duration::from_millis(500);

/// Last known OBS bridge state, surfaced in the Director snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObsStatus {
    /// True when the Tauri shell attached a live cast-obs bridge.
    pub enabled: bool,
    /// True after the last OBS operation succeeded; false initially and after
    /// any OBS error.
    pub connected: bool,
    pub last_action: Option<String>,
    pub last_error: Option<String>,
}

impl ObsStatus {
    /// Bridge attached; no OBS call has run yet.
    pub fn attached() -> Self {
        Self {
            enabled: true,
            connected: false,
            last_action: None,
            last_error: None,
        }
    }

    /// The last OBS action succeeded.
    pub fn success(action: impl Into<String>) -> Self {
        Self {
            enabled: true,
            connected: true,
            last_action: Some(action.into()),
            last_error: None,
        }
    }

    /// The last OBS action failed; `connected` is false until OBS answers again.
    pub fn failure(action: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            enabled: true,
            connected: false,
            last_action: Some(action.into()),
            last_error: Some(error.into()),
        }
    }
}

/// OBS side effects run by the Director commands.
pub trait ObsDirector: Send + Sync {
    /// Run the atomic Preview -> Take macro (stinger, preview scene, observer
    /// SRT source swap, Studio transition).
    fn take(&self, request: &TakeMacroRequest) -> Result<TakeReceipt, ObsError>;
    /// Cut Program to the intermission standby scene, mute volatile capture
    /// sources and keep the global host audio bus live.
    fn panic(&self, reason: &str) -> Result<PanicReceipt, ObsError>;
    /// Restore the scene panic replaced and unmute the sources it muted.
    fn clear_panic(&self) -> Result<Option<ClearPanicReceipt>, ObsError>;
    /// Save the OBS replay buffer and tag it with match/event/player metadata.
    fn save_replay(
        &self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, ObsError>;
}

type TakeReply = Result<TakeReceipt, ObsError>;
type PanicReply = Result<PanicReceipt, ObsError>;
type ClearPanicReply = Result<Option<ClearPanicReceipt>, ObsError>;
type ReplayReply = Result<ReplayRequest, ObsError>;

enum ObsJob {
    Take(TakeMacroRequest, SyncSender<TakeReply>),
    Panic(String, SyncSender<PanicReply>),
    ClearPanic(SyncSender<ClearPanicReply>),
    SaveReplay(String, String, String, SyncSender<ReplayReply>),
}

/// Blocking handle to a cast-obs [`ObsController`] owned by a worker thread.
///
/// The worker thread runs a single-threaded Tokio runtime and processes jobs
/// one at a time, so OBS requests from TAKE, PANIC and replay tagging are never
/// interleaved.
pub struct CastObsBridge {
    jobs: Mutex<Sender<ObsJob>>,
    timeout: Duration,
}

impl CastObsBridge {
    /// Spawn the worker thread around an [`ObsController`].
    pub fn spawn<T>(controller: ObsController<T>, timeout: Duration) -> Self
    where
        T: ObsTransport + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<ObsJob>();
        std::thread::Builder::new()
            .name("habiff-cast-obs".to_string())
            .spawn(move || run_worker(controller, rx, timeout))
            .expect("failed to spawn the cast-obs worker thread");
        Self {
            jobs: Mutex::new(tx),
            timeout,
        }
    }

    /// Live bridge for the Tauri shell: real OBS WebSocket v5 transport with
    /// lazy connect and reconnect backoff.
    pub fn spawn_obws(config: ObsConfig) -> Self {
        let transport = ObwsTransport::new(config.host.clone(), config.port, config.password.clone());
        Self::spawn(ObsController::new(transport, config), OBS_BRIDGE_TIMEOUT)
    }

    fn call<T>(
        &self,
        job: impl FnOnce(SyncSender<Result<T, ObsError>>) -> ObsJob,
        action: &str,
    ) -> Result<T, ObsError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel::<Result<T, ObsError>>(1);
        {
            let sender = self.jobs.lock();
            sender.send(job(reply_tx)).map_err(|_| {
                ObsError::Transport("the OBS bridge worker is not running".to_string())
            })?;
        }
        match reply_rx.recv_timeout(self.timeout.saturating_add(OBS_REPLY_GRACE)) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(ObsError::Transport(format!(
                "OBS {action} timed out after {} ms",
                self.timeout.as_millis()
            ))),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(ObsError::Transport(
                "the OBS bridge worker stopped before it replied".to_string(),
            )),
        }
    }
}

impl ObsDirector for CastObsBridge {
    fn take(&self, request: &TakeMacroRequest) -> Result<TakeReceipt, ObsError> {
        let request = request.clone();
        self.call(move |reply| ObsJob::Take(request, reply), "take")
    }

    fn panic(&self, reason: &str) -> Result<PanicReceipt, ObsError> {
        let reason = reason.to_string();
        self.call(move |reply| ObsJob::Panic(reason, reply), "panic cut")
    }

    fn clear_panic(&self) -> Result<Option<ClearPanicReceipt>, ObsError> {
        self.call(ObsJob::ClearPanic, "panic clear")
    }

    fn save_replay(
        &self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, ObsError> {
        let match_id = match_id.to_string();
        let event_type = event_type.to_string();
        let player = player.to_string();
        self.call(
            move |reply| ObsJob::SaveReplay(match_id, event_type, player, reply),
            "save replay",
        )
    }
}

fn run_worker<T>(mut controller: ObsController<T>, rx: Receiver<ObsJob>, worker_timeout: Duration)
where
    T: ObsTransport + Send + 'static,
{
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let message = format!("OBS worker runtime failed: {error}");
            while let Ok(job) = rx.recv() {
                let error = ObsError::Transport(message.clone());
                match job {
                    ObsJob::Take(_, reply) => {
                        let _ = reply.send(Err(error));
                    }
                    ObsJob::Panic(_, reply) => {
                        let _ = reply.send(Err(error.clone()));
                    }
                    ObsJob::ClearPanic(reply) => {
                        let _ = reply.send(Err(error.clone()));
                    }
                    ObsJob::SaveReplay(_, _, _, reply) => {
                        let _ = reply.send(Err(error.clone()));
                    }
                }
            }
            return;
        }
    };

    while let Ok(job) = rx.recv() {
        match job {
            ObsJob::Take(request, reply) => {
                // The Director core publishes the overlay match switch on its
                // shared hub right after the macro succeeds.
                let result = runtime.block_on(async {
                    let outcome = tokio::time::timeout(
                        worker_timeout,
                        controller.take_macro(&request, &NoopOverlayNotifier),
                    )
                    .await;
                    match outcome {
                        Ok(result) => recover_transport(&mut controller, result).await,
                        Err(_) => {
                            Err(timeout_error(&mut controller, "take", worker_timeout).await)
                        }
                    }
                });
                let _ = reply.send(result);
            }
            ObsJob::Panic(reason, reply) => {
                let result = runtime.block_on(async {
                    let outcome = tokio::time::timeout(
                        worker_timeout,
                        controller.panic_standby(&reason),
                    )
                    .await;
                    match outcome {
                        Ok(result) => recover_transport(&mut controller, result).await,
                        Err(_) => Err(timeout_error(
                            &mut controller,
                            "panic cut",
                            worker_timeout,
                        )
                        .await),
                    }
                });
                let _ = reply.send(result);
            }
            ObsJob::ClearPanic(reply) => {
                let result = runtime.block_on(async {
                    let outcome =
                        tokio::time::timeout(worker_timeout, controller.clear_panic()).await;
                    match outcome {
                        Ok(result) => recover_transport(&mut controller, result).await,
                        Err(_) => Err(timeout_error(
                            &mut controller,
                            "panic clear",
                            worker_timeout,
                        )
                        .await),
                    }
                });
                let _ = reply.send(result);
            }
            ObsJob::SaveReplay(match_id, event_type, player, reply) => {
                let result = runtime.block_on(async {
                    let outcome = tokio::time::timeout(
                        worker_timeout,
                        controller.save_replay_buffer_with_tag(&match_id, &event_type, &player),
                    )
                    .await;
                    match outcome {
                        Ok(result) => recover_transport(&mut controller, result).await,
                        Err(_) => Err(timeout_error(
                            &mut controller,
                            "save replay",
                            worker_timeout,
                        )
                        .await),
                    }
                });
                let _ = reply.send(result);
            }
        }
    }
}

/// When an OBS call fails with a transport error, OBS may have restarted or
/// the socket may have dropped while the controller still believes it is
/// connected. Reset the connection so the next command reconnects. The failed
/// operation is never retried automatically because it may have partly run.
async fn recover_transport<T, R>(
    controller: &mut ObsController<T>,
    result: Result<R, ObsError>,
) -> Result<R, ObsError>
where
    T: ObsTransport,
{
    if matches!(result, Err(ObsError::Transport(_))) {
        let _ = controller.reconnect().await;
    }
    result
}

/// Called on the worker when a job overruns its deadline. The in-flight future
/// has already been dropped; disconnect briefly so the next command starts
/// from a clean controller state. The caller receives a transport error and
/// the Director command fails closed because OBS may have applied part of the
/// action before cancellation.
async fn timeout_error<T>(
    controller: &mut ObsController<T>,
    action: &str,
    timeout: Duration,
) -> ObsError
where
    T: ObsTransport,
{
    let _ = tokio::time::timeout(Duration::from_millis(250), controller.disconnect()).await;
    ObsError::Transport(format!(
        "OBS {action} timed out after {} ms; the operation was cancelled and OBS state may be partial",
        timeout.as_millis()
    ))
}

/// Deterministic synchronous OBS bridge for command tests and CI.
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
        self.calls.lock().clone()
    }

    pub fn fail_next(&self) {
        *self.fail_next.lock() = true;
    }

    fn fail_if_requested(&self) -> Result<(), ObsError> {
        let mut fail = self.fail_next.lock();
        if *fail {
            *fail = false;
            return Err(ObsError::Transport("mock OBS failure".to_string()));
        }
        Ok(())
    }

    fn push(&self, call: String) {
        self.calls.lock().push(call);
    }
}

impl ObsDirector for MockObsBridge {
    fn take(&self, request: &TakeMacroRequest) -> Result<TakeReceipt, ObsError> {
        self.fail_if_requested()?;
        self.push(format!(
            "take:{}:{}:{}",
            request.target_scene, request.observer_source, request.overlay_match_id
        ));
        Ok(TakeReceipt {
            target_scene: request.target_scene.clone(),
            overlay_match_id: request.overlay_match_id.clone(),
            stinger_fired: true,
            steps: vec!["mock_take".to_string()],
            elapsed_ms: 0,
        })
    }

    fn panic(&self, reason: &str) -> Result<PanicReceipt, ObsError> {
        self.fail_if_requested()?;
        self.push(format!("panic:on:{reason}"));
        Ok(PanicReceipt {
            reason: reason.to_string(),
            previous_scene: "Director - Match 1".to_string(),
            standby_scene: "STANDBY / INTERMISSION".to_string(),
            muted_sources: vec!["Desktop Capture".to_string(), "Game Capture".to_string()],
            global_bus_live: true,
            elapsed_ms: 0,
        })
    }

    fn clear_panic(&self) -> Result<Option<ClearPanicReceipt>, ObsError> {
        self.fail_if_requested()?;
        self.push("panic:off:producer cleared panic".to_string());
        Ok(Some(ClearPanicReceipt {
            restored_scene: "Director - Match 1".to_string(),
            unmuted_sources: vec!["Desktop Capture".to_string(), "Game Capture".to_string()],
            global_bus_live: true,
            elapsed_ms: 0,
        }))
    }

    fn save_replay(
        &self,
        match_id: &str,
        event_type: &str,
        player: &str,
    ) -> Result<ReplayRequest, ObsError> {
        self.fail_if_requested()?;
        self.push(format!("replay:{match_id}:{event_type}:{player}"));
        Ok(ReplayRequest {
            tag: format!("{match_id}:{event_type}:{player}"),
            match_id: match_id.to_string(),
            event_type: event_type.to_string(),
            player: player.to_string(),
            requested_at_ms: cast_schema::types::now_ms(),
        })
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// OBS configuration for the desktop bridge: cast-obs defaults plus optional
/// environment overrides. Reconnect is shortened so TAKE / PANIC fail in about
/// half a second when OBS is closed instead of freezing the Director.
pub fn obs_config_from_env() -> ObsConfig {
    let mut config = ObsConfig::default();
    if let Some(host) = env_non_empty(OBS_HOST_ENV) {
        config.host = host;
    }
    if let Some(port) = env_non_empty(OBS_PORT_ENV).and_then(|p| p.parse::<u16>().ok()) {
        config.port = port;
    }
    if let Ok(password) = std::env::var(OBS_PASSWORD_ENV) {
        if !password.is_empty() {
            config.password = Some(password);
        }
    }
    if let Some(scene) = env_non_empty(OBS_STANDBY_SCENE_ENV) {
        config.standby_scene = scene;
    }
    config.reconnect_base_ms = 150;
    config.reconnect_max_ms = 1000;
    config.max_reconnect_attempts = 3;
    config
}

/// OBS scene for a RedZone match: `m2` -> `Director - Match 2`.
pub fn obs_scene_for(match_id: &str) -> String {
    let prefix =
        env_non_empty(OBS_SCENE_PREFIX_ENV).unwrap_or_else(|| "Director - Match ".to_string());
    match match_id.strip_prefix('m') {
        Some(number) if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) => {
            format!("{prefix}{number}")
        }
        _ => format!("{prefix}{match_id}"),
    }
}

/// OBS media source that every take macro repoints at the target SRT feed.
/// The rig keeps one observer source; `HABIFF_CAST_OBS_OBSERVER_SOURCE`
/// overrides its name.
pub fn obs_observer_source() -> String {
    env_non_empty(OBS_OBSERVER_SOURCE_ENV).unwrap_or_else(|| "Observer SRT 01".to_string())
}

/// SRT URL handed to the OBS media source. A bare `srt://host` gets the
/// MediaMTX SRT ingest port (`8890`); feeds that already carry a port, path or
/// query are used as-is. Non-SRT sources are passed through unchanged.
pub fn obs_srt_url(source: &str) -> String {
    let trimmed = source.trim();
    let Some(rest) = trimmed.strip_prefix("srt://") else {
        return trimmed.to_string();
    };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return trimmed.to_string();
    }
    if authority.contains(':') {
        trimmed.to_string()
    } else {
        format!(
            "srt://{authority}:{SRT_INGEST_PORT}{}",
            &rest[authority_end..]
        )
    }
}

/// Build the cast-obs take request for a match: target scene, observer media
/// source, SRT feed URL (with the ingest port normalized) and overlay match
/// id. The desktop take also records the RedZone whip audio cue.
pub fn obs_take_request(match_id: &str, source: &str) -> TakeMacroRequest {
    TakeMacroRequest::producer(
        obs_scene_for(match_id),
        obs_observer_source(),
        obs_srt_url(source),
        match_id,
    )
    .with_audio_cue(TAKE_AUDIO_CUE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_mapping_uses_match_number() {
        assert_eq!(obs_scene_for("m1"), "Director - Match 1");
        assert_eq!(obs_scene_for("m12"), "Director - Match 12");
        assert_eq!(obs_scene_for("custom-id"), "Director - Match custom-id");
        assert_eq!(obs_scene_for(""), "Director - Match ");
    }

    #[test]
    fn srt_url_gets_ingest_port_only_when_missing() {
        assert_eq!(obs_srt_url("srt://observer-02"), "srt://observer-02:8890");
        assert_eq!(
            obs_srt_url("srt://observer-02:8890"),
            "srt://observer-02:8890"
        );
        assert_eq!(
            obs_srt_url("srt://observer-02:9000"),
            "srt://observer-02:9000"
        );
        assert_eq!(
            obs_srt_url("srt://relay.example/live?x=1"),
            "srt://relay.example:8890/live?x=1"
        );
        assert_eq!(
            obs_srt_url("https://example.test/feed"),
            "https://example.test/feed"
        );
        assert_eq!(obs_srt_url(""), "");
    }

    #[test]
    fn observer_source_defaults_to_single_rig_source() {
        assert_eq!(obs_observer_source(), "Observer SRT 01");
        let request = obs_take_request("m2", "srt://observer-02");
        assert_eq!(request.target_scene, "Director - Match 2");
        assert_eq!(request.observer_source, "Observer SRT 01");
        assert_eq!(request.srt_url, "srt://observer-02:8890");
        assert_eq!(request.overlay_match_id, "m2");
        assert_eq!(request.audio_cue.as_deref(), Some(TAKE_AUDIO_CUE));
    }

    #[test]
    fn config_defaults_target_local_obs_with_short_retry() {
        let config = obs_config_from_env();
        assert_eq!(config.host, "127.0.0.1");
        assert_eq!(config.port, 4455);
        assert_eq!(config.standby_scene, "STANDBY / INTERMISSION");
        assert_eq!(config.stinger_transition, "Habiff Stinger");
        assert_eq!(config.stinger_duration_ms, 450);
        assert_eq!(config.max_reconnect_attempts, 3);
        assert_eq!(config.reconnect_base_ms, 150);
        assert!(config.password.is_none());
    }

    #[test]
    fn mock_bridge_records_all_operations() {
        let bridge = MockObsBridge::new();
        bridge
            .take(&obs_take_request("m2", "srt://observer-02"))
            .unwrap();
        bridge.panic("test panic").unwrap();
        bridge
            .save_replay("m2", "replay_tagged", "")
            .unwrap();
        bridge.clear_panic().unwrap();
        let calls = bridge.calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0], "take:Director - Match 2:Observer SRT 01:m2");
        assert_eq!(calls[1], "panic:on:test panic");
        assert_eq!(calls[2], "replay:m2:replay_tagged:");
        assert!(calls[3].starts_with("panic:off"));
    }

    #[test]
    fn mock_bridge_can_fail_once_without_recording_a_call() {
        let bridge = MockObsBridge::new();
        bridge.fail_next();
        let error = bridge.panic("boom").unwrap_err();
        assert!(error.to_string().contains("mock OBS failure"));
        assert!(bridge.calls().is_empty());
        bridge.panic("ok").unwrap();
        assert_eq!(bridge.calls(), vec!["panic:on:ok"]);
    }
}
