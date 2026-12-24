//! OBS WebSocket v5 transport abstraction.
//!
//! `ObwsTransport` is the real client built on the `obws` crate (OBS WebSocket
//! v5 on port 4455 by default). `MockTransport` in [`crate::testing`] implements
//! the same trait so the controller can be tested against a deterministic
//! in-memory OBS without launching the real application.

use async_trait::async_trait;
use serde_json::Value;

pub use crate::error::ObsError;

/// Error raised by a transport call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError(pub String);

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TransportError {}

impl From<TransportError> for ObsError {
    fn from(value: TransportError) -> Self {
        ObsError::Transport(value.0)
    }
}

/// Minimal set of OBS WebSocket v5 requests used by the broadcast engine.
#[async_trait]
pub trait ObsTransport: Send {
    async fn connect(&mut self) -> Result<(), TransportError>;
    async fn disconnect(&mut self) -> Result<(), TransportError>;

    async fn list_scenes(&mut self) -> Result<Vec<String>, TransportError>;
    async fn list_inputs(&mut self) -> Result<Vec<String>, TransportError>;
    async fn current_program_scene(&mut self) -> Result<String, TransportError>;
    async fn current_preview_scene(&mut self) -> Result<Option<String>, TransportError>;

    async fn set_current_program_scene(&mut self, scene: &str) -> Result<(), TransportError>;
    async fn set_current_preview_scene(&mut self, scene: &str) -> Result<(), TransportError>;

    async fn studio_mode_enabled(&mut self) -> Result<bool, TransportError>;
    async fn set_studio_mode_enabled(&mut self, enabled: bool) -> Result<(), TransportError>;

    async fn set_current_transition(
        &mut self,
        name: &str,
        duration_ms: u64,
    ) -> Result<(), TransportError>;

    async fn set_input_settings(
        &mut self,
        input: &str,
        settings: Value,
    ) -> Result<(), TransportError>;
    async fn set_input_muted(&mut self, input: &str, muted: bool) -> Result<(), TransportError>;
    async fn input_muted(&mut self, input: &str) -> Result<bool, TransportError>;

    async fn trigger_studio_transition(&mut self) -> Result<(), TransportError>;
    /// Ask OBS to save its replay buffer and return the path of the file OBS
    /// wrote. The path is required for real-media work downstream: callers must
    /// never invent a local filename.
    async fn save_replay_buffer(&mut self) -> Result<String, TransportError>;
}

fn tp(err: obws::error::Error) -> TransportError {
    TransportError(format!("obws: {err}"))
}

/// Real OBS WebSocket v5 transport backed by `obws`.
pub struct ObwsTransport {
    host: String,
    port: u16,
    password: Option<String>,
    client: Option<obws::Client>,
}

impl ObwsTransport {
    pub fn new(host: impl Into<String>, port: u16, password: Option<String>) -> Self {
        Self {
            host: host.into(),
            port,
            password,
            client: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    fn client(&self) -> Result<&obws::Client, TransportError> {
        self.client
            .as_ref()
            .ok_or_else(|| TransportError("OBS client is not connected".to_string()))
    }
}

#[async_trait]
impl ObsTransport for ObwsTransport {
    async fn connect(&mut self) -> Result<(), TransportError> {
        let client =
            obws::Client::connect(self.host.as_str(), self.port, self.password.as_deref())
                .await
                .map_err(tp)?;
        self.client = Some(client);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        if let Some(mut client) = self.client.take() {
            client.disconnect().await;
        }
        Ok(())
    }

    async fn list_scenes(&mut self) -> Result<Vec<String>, TransportError> {
        let scenes = self.client()?.scenes().list().await.map_err(tp)?;
        Ok(scenes.scenes.into_iter().map(|scene| scene.id.name).collect())
    }

    async fn list_inputs(&mut self) -> Result<Vec<String>, TransportError> {
        let inputs = self.client()?.inputs().list(None).await.map_err(tp)?;
        Ok(inputs.into_iter().map(|input| input.id.name).collect())
    }

    async fn current_program_scene(&mut self) -> Result<String, TransportError> {
        let current = self
            .client()?
            .scenes()
            .current_program_scene()
            .await
            .map_err(tp)?;
        Ok(current.id.name)
    }

    async fn current_preview_scene(&mut self) -> Result<Option<String>, TransportError> {
        let current = self
            .client()?
            .scenes()
            .current_preview_scene()
            .await
            .map_err(tp)?;
        Ok(Some(current.id.name))
    }

    async fn set_current_program_scene(&mut self, scene: &str) -> Result<(), TransportError> {
        self.client()?
            .scenes()
            .set_current_program_scene(scene)
            .await
            .map_err(tp)
    }

    async fn set_current_preview_scene(&mut self, scene: &str) -> Result<(), TransportError> {
        self.client()?
            .scenes()
            .set_current_preview_scene(scene)
            .await
            .map_err(tp)
    }

    async fn studio_mode_enabled(&mut self) -> Result<bool, TransportError> {
        self.client()?.ui().studio_mode_enabled().await.map_err(tp)
    }

    async fn set_studio_mode_enabled(&mut self, enabled: bool) -> Result<(), TransportError> {
        self.client()?
            .ui()
            .set_studio_mode_enabled(enabled)
            .await
            .map_err(tp)
    }

    async fn set_current_transition(
        &mut self,
        name: &str,
        duration_ms: u64,
    ) -> Result<(), TransportError> {
        let client = self.client()?;
        client.transitions().set_current(name).await.map_err(tp)?;
        client
            .transitions()
            .set_current_duration(time::Duration::milliseconds(duration_ms as i64))
            .await
            .map_err(tp)
    }

    async fn set_input_settings(
        &mut self,
        input: &str,
        settings: Value,
    ) -> Result<(), TransportError> {
        use obws::requests::inputs::{InputId, SetSettings};
        let request = SetSettings {
            input: InputId::Name(input),
            settings: &settings,
            overlay: Some(true),
        };
        self.client()?.inputs().set_settings(request).await.map_err(tp)
    }

    async fn set_input_muted(&mut self, input: &str, muted: bool) -> Result<(), TransportError> {
        use obws::requests::inputs::InputId;
        self.client()?
            .inputs()
            .set_muted(InputId::Name(input), muted)
            .await
            .map_err(tp)
    }

    async fn input_muted(&mut self, input: &str) -> Result<bool, TransportError> {
        use obws::requests::inputs::InputId;
        self.client()?.inputs().muted(InputId::Name(input)).await.map_err(tp)
    }

    async fn trigger_studio_transition(&mut self) -> Result<(), TransportError> {
        self.client()?.transitions().trigger().await.map_err(tp)
    }

    async fn save_replay_buffer(&mut self) -> Result<String, TransportError> {
        let client = self.client()?;
        // Subscribe before issuing the request. obs-websocket emits
        // ReplayBufferSaved as soon as the file is final, so subscribing after
        // SaveReplayBuffer can miss a fast save entirely.
        let mut events = client.events().map_err(tp)?;
        client.replay_buffer().save().await.map_err(tp)?;
        // SaveReplayBuffer returns before the file is finalized. The authoritative
        // path arrives on the ReplayBufferSaved event (savedReplayPath), so wait
        // for that specific event instead of racing GetLastReplayBufferReplay.
        use futures_util::StreamExt;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let next = tokio::time::timeout_at(deadline, events.next())
                .await
                .map_err(|_| {
                    TransportError(
                        "OBS did not report ReplayBufferSaved within 15s".to_string(),
                    )
                })?;
            match next {
                Some(obws::events::Event::ReplayBufferSaved { path }) => {
                    return Ok(path.to_string_lossy().to_string())
                }
                Some(_) => continue,
                None => {
                    return Err(TransportError(
                        "OBS event stream closed before ReplayBufferSaved".to_string(),
                    ))
                }
            }
        }
    }
}
