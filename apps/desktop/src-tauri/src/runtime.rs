//! Runtime hardware + telemetry services started by the desktop shell.
//!
//! The service owns optional hardware listeners and forwards every action into
//! the same Director command core used by the UI. It is deliberately testable:
//! `dispatch_hardware_action` is pure, and the platform listeners are guarded by
//! runtime discovery so a missing Stream Deck/MIDI device never blocks the app.

use cast_hardware::HardwareAction;

use crate::commands::{self, AppState, UiSnapshot};

/// Start optional telemetry adapters and hardware bridges for the desktop.
/// All failures are logged and the local Director keeps running.
pub fn start_background_services(state: AppState) {
    start_telemetry_adapters(state.clone());
    start_companion_bridge(state.clone());
    start_midi_bridge(state);
}

/// Apply one hardware action to the shared command core. Returns the updated
/// snapshot or the command error.
pub fn dispatch_hardware_action(
    state: &AppState,
    action: &HardwareAction,
) -> Result<UiSnapshot, commands::DesktopError> {
    commands::dispatch_hardware_action(state, action)
}

/// Resolve a deck key index to the same action the UI shows.
pub fn dispatch_deck_key(state: &AppState, key: usize) -> Result<Option<UiSnapshot>, commands::DesktopError> {
    commands::dispatch_deck_key(state, key)
}

fn start_telemetry_adapters(state: AppState) {
    use cast_adapters::{AdapterMessage, GameAdapter, GenericWebhookAdapter, WebhookConfig};
    let (tx, mut rx) = tokio::sync::mpsc::channel::<AdapterMessage>(256);
    let consumer = state.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(message) = rx.recv().await {
            apply_adapter_message(&consumer, message);
        }
    });
    tauri::async_runtime::spawn(async move {
        let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
        let _ = adapter.run(tx).await;
    });
}

/// Merge adapter output into the same live Director state and overlay hub.
pub fn apply_adapter_message(state: &AppState, message: cast_adapters::AdapterMessage) {
    commands::apply_adapter_message(state, message);
}

fn start_companion_bridge(state: AppState) {
    use cast_hardware::{start_companion, CompanionConfig, CompanionState};
    tauri::async_runtime::spawn(async move {
        match start_companion(CompanionConfig::default(), CompanionState::default()).await {
            Ok(mut handle) => {
                let addr = handle.local_addr();
                while let Some(action) = handle.command_receiver().recv().await {
                    let _ = dispatch_hardware_action(&state, &action);
                    let core = state.core();
                    let snap = core.hub.snapshot_now();
                    let mut ordered = snap.matches.clone();
                    ordered.sort_by(|a, b| b.heat.score.cmp(&a.heat.score));
                    let companion = CompanionState {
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
                    };
                    drop(core);
                    handle.update_state(companion);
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
        let _connection = cast_hardware::windows_midi::start_midi_listener(&port, move |message| {
            if let Some(event) = cast_hardware::parse_midi_message(message) {
                let _ = tx.try_send(event);
            }
        });
        let Ok(connection) = _connection else {
            return;
        };
        tauri::async_runtime::spawn(async move {
            let _keep_alive = connection;
            while let Some(event) = rx.recv().await {
                if let Some(action) = mapper.map(&event) {
                    let _ = dispatch_hardware_action(&state, &action);
                }
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = state;
    }
}

fn default_midi_bindings() -> Vec<cast_hardware::MidiBinding> {
    use cast_hardware::{MidiBinding, MidiKind};
    vec![
        MidiBinding::new(0, MidiKind::Note, 60, HardwareAction::Take),
        MidiBinding::new(0, MidiKind::Note, 61, HardwareAction::PanicToggle),
        MidiBinding::new(0, MidiKind::Note, 62, HardwareAction::ReplayTag),
    ]
}
