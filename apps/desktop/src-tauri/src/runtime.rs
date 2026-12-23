//! Runtime hardware + telemetry services started by the desktop shell.
//!
//! Optional hardware listeners feed the same Director command core as the UI.
//! Missing hardware never blocks startup; the local Director remains available.

use cast_adapters::{
    AdapterMessage, Cs2GsiAdapter, Cs2GsiConfig, GameAdapter, GenericWebhookAdapter, LolConfig,
    LolLiveAdapter, RocketLeagueSosAdapter, SosConfig, WebhookConfig,
};
use std::future::Future;

use cast_hardware::HardwareAction;
use cast_schema::types::now_ms;

use crate::commands::{self, AppState, UiSnapshot};

const TELEMETRY_BUFFER: usize = 512;

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn spawn_background<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    tauri::async_runtime::spawn(future);
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn spawn_background<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(future);
}

/// Start optional telemetry adapters and hardware bridges for the desktop.
pub fn start_background_services(state: AppState) {
    start_telemetry_adapters(state.clone());
    start_companion_bridge(state.clone());
    start_midi_bridge(state.clone());
    start_stream_deck_bridge(state);
}

/// Synchronous hardware entry point for embedded/test use.
pub fn dispatch_hardware_action(
    state: &AppState,
    action: &HardwareAction,
) -> Result<UiSnapshot, commands::DesktopError> {
    commands::dispatch_hardware_action(state, action)
}

/// Resolve a rendered deck key and apply its action synchronously.
pub fn dispatch_deck_key(
    state: &AppState,
    key: usize,
) -> Result<Option<UiSnapshot>, commands::DesktopError> {
    commands::dispatch_deck_key(state, key)
}

/// Apply a hardware action through the same OBS-aware paths as the Director UI.
pub async fn dispatch_hardware_action_with_obs(
    state: &AppState,
    action: &HardwareAction,
) -> Result<UiSnapshot, commands::DesktopError> {
    commands::dispatch_hardware_action_with_obs(state, action).await
}

fn spawn_adapter<A>(mut adapter: A, state: AppState)
where
    A: GameAdapter + 'static,
{
    let name = adapter.name().to_string();
    spawn_background(async move {
        let (adapter_tx, mut adapter_rx) =
            tokio::sync::mpsc::channel::<AdapterMessage>(TELEMETRY_BUFFER);
        let consumer = state.clone();
        let consumer_name = name.clone();
        spawn_background(async move {
            while let Some(message) = adapter_rx.recv().await {
                apply_adapter_message_for(&consumer, &consumer_name, message);
            }
        });
        if let Err(error) = adapter.run(adapter_tx).await {
            eprintln!("telemetry adapter {name} stopped: {error}");
        }
    });
}

fn start_telemetry_adapters(state: AppState) {
    // HABIFF_CAST_ADAPTERS is a comma-separated allowlist. Defaults to all
    // local adapters; bind conflicts are logged, not fatal.
    let enabled = std::env::var("HABIFF_CAST_ADAPTERS")
        .unwrap_or_else(|_| "webhook,cs2,sos,lol".to_string());
    for name in enabled.split(',').map(|s| s.trim().to_ascii_lowercase()) {
        match name.as_str() {
            "" | "none" => {}
            "webhook" => {
                let mut config = WebhookConfig::default();
                if let Ok(bind) = std::env::var("HABIFF_CAST_WEBHOOK_BIND") {
                    if !bind.trim().is_empty() {
                        config.bind_addr = bind;
                    }
                }
                spawn_adapter(GenericWebhookAdapter::new(config), state.clone());
            }
            "cs2" => {
                let mut config = Cs2GsiConfig::default();
                if let Ok(bind) = std::env::var("HABIFF_CAST_CS2_GSI_BIND") {
                    if !bind.trim().is_empty() {
                        config.bind_addr = bind;
                    }
                }
                spawn_adapter(Cs2GsiAdapter::new(config), state.clone());
            }
            "sos" | "rocket-league" => {
                let mut config = SosConfig::default();
                if let Ok(url) = std::env::var("HABIFF_CAST_SOS_URL") {
                    if !url.trim().is_empty() {
                        config.url = url;
                    }
                }
                spawn_adapter(RocketLeagueSosAdapter::new(config), state.clone());
            }
            "lol" | "league" => match LolLiveAdapter::new(LolConfig::default()) {
                Ok(adapter) => spawn_adapter(adapter, state.clone()),
                Err(error) => eprintln!("LoL adapter unavailable: {error}"),
            },
            other => eprintln!("unknown telemetry adapter `{other}`"),
        }
    }
}

/// Merge adapter output into the same live Director state and overlay hub.
pub fn apply_adapter_message(state: &AppState, message: AdapterMessage) {
    commands::apply_adapter_message(state, message);
}

/// Merge a named adapter's output into Director state.
pub fn apply_adapter_message_for(state: &AppState, adapter: &str, message: AdapterMessage) {
    commands::apply_adapter_message_for(state, adapter, message);
}

fn companion_snapshot(state: &AppState) -> cast_hardware::CompanionState {
    let snap = state.hub().snapshot_now();
    let mut ordered = snap.matches.clone();
    ordered.sort_by(|a, b| b.heat.score.cmp(&a.heat.score));
    cast_hardware::CompanionState {
        program: ordered
            .iter()
            .position(|m| Some(&m.match_id) == snap.program_match_id.as_ref()),
        preview: ordered
            .iter()
            .position(|m| Some(&m.match_id) == snap.preview_match_id.as_ref()),
        panic: snap.panic_active,
        heat: ordered.iter().map(|m| m.heat.score).collect(),
        matches: ordered
            .iter()
            .map(|m| format!("{} vs {}", m.blue.tag, m.orange.tag))
            .collect(),
    }
}

fn start_companion_bridge(state: AppState) {
    use cast_hardware::{start_companion, CompanionConfig, CompanionState};
    spawn_background(async move {
        match start_companion(CompanionConfig::default(), CompanionState::default()).await {
            Ok(mut handle) => {
                let addr = handle.local_addr();
                handle.update_state(companion_snapshot(&state));
                while let Some(action) = handle.command_receiver().recv().await {
                    let _ = dispatch_hardware_action_with_obs(&state, &action).await;
                    let next = companion_snapshot(&state);
                    handle.update_state(next);
                }
                eprintln!("Companion bridge stopped at {addr}");
            }
            Err(err) => eprintln!("Companion bridge unavailable: {err}"),
        }
    });
}

fn start_midi_bridge(state: AppState) {
    #[cfg(target_os = "windows")]
    {
        use cast_hardware::MidiMapper;
        let preferred = std::env::var("HABIFF_CAST_MIDI_PORT").ok();
        let ports = cast_hardware::windows_midi::list_midi_ports().unwrap_or_default();
        let selected = preferred.or_else(|| ports.first().cloned());
        let Some(port) = selected else {
            return;
        };
        let mapper = MidiMapper::new(default_midi_bindings());
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let connection = match cast_hardware::windows_midi::start_midi_listener(
            &port,
            move |message| {
                if let Some(event) = cast_hardware::parse_midi_message(message) {
                    let _ = tx.try_send(event);
                }
            },
        ) {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("MIDI bridge unavailable on `{port}`: {error}");
                return;
            }
        };
        spawn_background(async move {
            let _keep_alive = connection;
            while let Some(event) = rx.recv().await {
                if let Some(action) = mapper.map(&event) {
                    let _ = dispatch_hardware_action_with_obs(&state, &action).await;
                }
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = state;
    }
}

#[cfg(target_os = "windows")]
fn start_stream_deck_bridge(state: AppState) {
    use std::time::{Duration, Instant};

    use cast_hardware::{Debouncer, KEY_PANIC, KEY_REPLAY, KEY_TAKE};
    use elgato_streamdeck::DeviceStateUpdate;

    if cast_hardware::windows_deck::list_stream_decks()
        .map(|devices| devices.is_empty())
        .unwrap_or(true)
    {
        return;
    }

    // HID access is synchronous and the reader is !Send, so own the device on
    // one dedicated thread. Actions are forwarded into Tauri's async runtime.
    std::thread::Builder::new()
        .name("habiff-cast-streamdeck".to_string())
        .spawn(move || {
            let mut driver = match cast_hardware::windows_deck::StreamDeckHidDriver::connect_first()
            {
                Ok(driver) => driver,
                Err(error) => {
                    eprintln!("Stream Deck bridge unavailable: {error}");
                    return;
                }
            };
            let reader = driver.device_arc().get_reader();
            let mut debouncer = Debouncer::new(cast_hardware::DEFAULT_DEBOUNCE_MS);
            let mut last_paint = Instant::now() - Duration::from_secs(1);
            loop {
                match reader.read(Some(Duration::from_millis(50))) {
                    Ok(updates) => {
                        for update in updates {
                            if let DeviceStateUpdate::ButtonDown(index) = update {
                                let key = index as usize;
                                if !debouncer.should_fire(key, now_ms()) {
                                    continue;
                                }
                                let state = state.clone();
                                spawn_background(async move {
                                    let _ =
                                        commands::dispatch_deck_key_with_obs(&state, key).await;
                                });
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("Stream Deck read failed: {error}");
                        return;
                    }
                }
                if last_paint.elapsed() >= Duration::from_millis(250) {
                    if let Ok(keys) = commands::get_deck_layout(&state) {
                        if let Err(error) = driver.set_keys(&keys) {
                            eprintln!("Stream Deck paint failed: {error}");
                        }
                        let _ = driver.flush();
                    }
                    last_paint = Instant::now();
                }
            }
        })
        .ok();
}

#[cfg(not(target_os = "windows"))]
fn start_stream_deck_bridge(_state: AppState) {}

fn default_midi_bindings() -> Vec<cast_hardware::MidiBinding> {
    use cast_hardware::{MidiBinding, MidiKind};
    vec![
        MidiBinding::new(0, MidiKind::Note, 60, HardwareAction::Take),
        MidiBinding::new(0, MidiKind::Note, 61, HardwareAction::PanicToggle),
        MidiBinding::new(0, MidiKind::Note, 62, HardwareAction::ReplayTag),
    ]
}