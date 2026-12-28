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
    async fn save_replay_buffer(&mut self) -> Result<(), TransportError>;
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
        // obws 0.15 refuses OBS Studio below 30.2 and obs-websocket outside
        // ^5.5, but HABIFF CAST supports OBS >= 28 (see the Dependency Doctor
        // and README) and only uses baseline WebSocket v5 / rpcVersion 1
        // requests. Skip the library's version gate while keeping its RPC
        // version check (rpcVersion 1) and every real request/response check.
        // Verified live against OBS Studio 30.0.2 + obs-websocket 5.3.4.
        use obws::client::{
            ConnectConfig, DangerousConnectConfig, DEFAULT_BROADCAST_CAPACITY,
            DEFAULT_CONNECT_TIMEOUT,
        };
        let config = ConnectConfig {
            host: self.host.as_str(),
            port: self.port,
            password: self.password.as_deref(),
            dangerous: Some(DangerousConnectConfig {
                skip_studio_version_check: true,
                skip_websocket_version_check: true,
            }),
            event_subscriptions: Some(obws::requests::EventSubscription::NONE),
            broadcast_capacity: DEFAULT_BROADCAST_CAPACITY,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        };
        let client = obws::Client::connect_with_config(config).await.map_err(tp)?;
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
        let result = self.client()?.scenes().list().await;
        match result {
            Ok(scenes) => Ok(scenes.scenes.into_iter().map(|scene| scene.id.name).collect()),
            // OBS Studio 28-30.x (obs-websocket 5.0-5.4) omits the UUID fields
            // that obws 0.15 requires in its typed responses (sceneUuid,
            // inputUuid, transitionUuid, ...). Fall back to a minimal raw
            // WebSocket v5 request so CAST keeps its documented OBS >= 28
            // support. Mutating requests only send names and work unchanged.
            Err(obws::error::Error::DeserializeResponse(_)) => {
                let data = self
                    .raw_request("GetSceneList", None)
                    .await?;
                Ok(array_names(&data["scenes"], "sceneName"))
            }
            Err(err) => Err(tp(err)),
        }
    }

    async fn list_inputs(&mut self) -> Result<Vec<String>, TransportError> {
        let result = self.client()?.inputs().list(None).await;
        match result {
            Ok(inputs) => Ok(inputs.into_iter().map(|input| input.id.name).collect()),
            Err(obws::error::Error::DeserializeResponse(_)) => {
                let data = self.raw_request("GetInputList", None).await?;
                Ok(array_names(&data["inputs"], "inputName"))
            }
            Err(err) => Err(tp(err)),
        }
    }

    async fn current_program_scene(&mut self) -> Result<String, TransportError> {
        let result = self.client()?.scenes().current_program_scene().await;
        match result {
            Ok(current) => Ok(current.id.name),
            Err(obws::error::Error::DeserializeResponse(_)) => {
                let data = self.raw_request("GetCurrentProgramScene", None).await?;
                data["currentProgramSceneName"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| {
                        TransportError(
                            "GetCurrentProgramScene fallback returned no currentProgramSceneName"
                                .to_string(),
                        )
                    })
            }
            Err(err) => Err(tp(err)),
        }
    }

    async fn current_preview_scene(&mut self) -> Result<Option<String>, TransportError> {
        let result = self.client()?.scenes().current_preview_scene().await;
        match result {
            Ok(current) => Ok(Some(current.id.name)),
            Err(obws::error::Error::DeserializeResponse(_)) => {
                let data = self.raw_request("GetCurrentPreviewScene", None).await?;
                Ok(data["currentPreviewSceneName"].as_str().map(str::to_string))
            }
            Err(err) => Err(tp(err)),
        }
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
        // OBS rejects durations below 50 ms (code 402), and `Cut` ignores the
        // duration. A duration of 0 therefore means "hard cut, keep OBS's
        // fixed timing" instead of sending an invalid request.
        if duration_ms >= 50 {
            client
                .transitions()
                .set_current_duration(time::Duration::milliseconds(duration_ms as i64))
                .await
                .map_err(tp)?;
        }
        Ok(())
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

    async fn save_replay_buffer(&mut self) -> Result<(), TransportError> {
        let client = self.client()?;
        // Real OBS answers SaveReplayBuffer with success even when the replay
        // buffer output is not running, but no file is written. Check the
        // output status first so the Director never reports a saved replay
        // that does not exist.
        if !client.replay_buffer().status().await.map_err(tp)? {
            return Err(TransportError(
                "OBS replay buffer is not active; enable/start the Replay Buffer output in OBS".to_string(),
            ));
        }
        client.replay_buffer().save().await.map_err(tp)
    }
}

impl ObwsTransport {
    async fn raw_request(
        &self,
        request_type: &str,
        request_data: Option<Value>,
    ) -> Result<Value, TransportError> {
        raw_obs_request(
            &self.host,
            self.port,
            self.password.as_deref(),
            request_type,
            request_data,
        )
        .await
    }
}

fn array_names(items: &Value, key: &str) -> Vec<String> {
    items
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|item| item[key].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Minimal raw OBS WebSocket v5 request used only as a compatibility fallback
/// when obws 0.15 cannot deserialize an older OBS response (OBS 28-30.x omits
/// UUID fields such as `sceneUuid`, `inputUuid`, `transitionUuid`). Supports the
/// standard obs-websocket v5 SHA-256 challenge authentication and has a hard
/// 5 s timeout. Mutating CAST requests never use this path; they go through
/// obws so API errors and RPC semantics stay identical on every OBS version.
pub async fn raw_obs_request(
    host: &str,
    port: u16,
    password: Option<&str>,
    request_type: &str,
    request_data: Option<Value>,
) -> Result<Value, TransportError> {
    use base64::Engine as _;
    use futures_util::{SinkExt, StreamExt};
    use sha2::{Digest, Sha256};
    use tokio_tungstenite::tungstenite::Message;

    fn b64_sha256(parts: &[&[u8]]) -> String {
        let mut hasher = Sha256::new();
        for part in parts {
            hasher.update(part);
        }
        base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
    }
    fn terr(message: impl Into<String>) -> TransportError {
        let message: String = message.into();
        TransportError(format!("OBS raw `{message}`"))
    }

    let url = format!("ws://{host}:{port}");
    let password = password.map(str::to_string);
    let request_type = request_type.to_string();
    let exchange = async move {
        let (mut ws, _) = tokio_tungstenite::connect_async(&url)
            .await
            .map_err(|e| terr(format!("connect failed: {e}")))?;
        let hello_text = loop {
            let msg = ws
                .next()
                .await
                .ok_or_else(|| terr("connection closed before Hello"))?
                .map_err(|e| terr(format!("read Hello: {e}")))?;
            match msg {
                Message::Text(text) => break text,
                Message::Ping(payload) => {
                    let _ = ws.send(Message::Pong(payload)).await;
                }
                _ => {}
            }
        };
        let hello: Value = serde_json::from_str(hello_text.as_str())
            .map_err(|e| terr(format!("parse Hello: {e}")))?;
        if hello["op"].as_u64() != Some(0) {
            return Err(terr("first frame was not Hello"));
        }
        let mut identify = serde_json::json!({"rpcVersion": 1, "eventSubscriptions": 0});
        if let (Some(auth), Some(password)) =
            (hello["d"]["authentication"].as_object(), password.as_deref())
        {
            let salt = auth.get("salt").and_then(Value::as_str).unwrap_or_default();
            let challenge = auth
                .get("challenge")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let secret = b64_sha256(&[password.as_bytes(), salt.as_bytes()]);
            identify["authentication"] =
                Value::String(b64_sha256(&[secret.as_bytes(), challenge.as_bytes()]));
        }
        ws.send(Message::Text(
            serde_json::json!({"op": 1, "d": identify}).to_string().into(),
        ))
        .await
        .map_err(|e| terr(format!("send Identify: {e}")))?;
        let request_id = "habiff-raw-1";
        let mut request = serde_json::json!({
            "op": 6,
            "d": {"requestType": request_type, "requestId": request_id}
        });
        if let Some(data) = request_data {
            request["d"]["requestData"] = data;
        }
        ws.send(Message::Text(request.to_string().into()))
            .await
            .map_err(|e| terr(format!("send {request_type}: {e}")))?;
        loop {
            let msg = ws
                .next()
                .await
                .ok_or_else(|| terr("connection closed before response"))?
                .map_err(|e| terr(format!("read response: {e}")))?;
            let text = match msg {
                Message::Text(text) => text,
                Message::Ping(payload) => {
                    let _ = ws.send(Message::Pong(payload)).await;
                    continue;
                }
                _ => continue,
            };
            let frame: Value = serde_json::from_str(text.as_str())
                .map_err(|e| terr(format!("parse frame: {e}")))?;
            if frame["op"].as_u64() != Some(7)
                || frame["d"]["requestId"].as_str() != Some(request_id)
            {
                continue;
            }
            if frame["d"]["requestStatus"]["result"].as_bool() != Some(true) {
                return Err(terr(format!(
                    "{request_type} rejected: {}",
                    frame["d"]["requestStatus"]
                )));
            }
            return Ok(frame["d"]["responseData"].clone());
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), exchange)
        .await
        .map_err(|_| terr("request timed out after 5s"))?
}
