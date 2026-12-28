//! # habiff-cast-desktop
//!
//! Director Control UI for HABIFF CAST. All broadcast logic lives in
//! [`commands`] (platform independent, unit tested on every OS). The Tauri v2
//! shell wraps those commands on Windows and macOS; on Linux the crate still
//! builds as the shared command library (and `run()` prints a hint).

pub mod commands;
pub mod obs_bridge;
pub mod runtime;

pub use commands::*;
pub use obs_bridge::*;

/// Launch the Tauri v2 Director window on Windows and macOS.
pub fn run() {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        tauri_glue::run();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        println!(
            "Habiff Cast desktop shell runs on Windows/macOS. Use `pnpm --filter habiff-cast-desktop dev` for the browser Director UI, or `cargo run -p cast-server` for the local overlay host."
        );
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tauri_glue {
    use std::sync::Arc;

    use tauri::State;

    use crate::commands::{self, AppState, DesktopError};
    use crate::obs_bridge::{obs_config_from_env, CastObsBridge};

    fn err(e: DesktopError) -> String {
        e.to_string()
    }

    #[tauri::command]
    pub fn get_snapshot(state: State<'_, AppState>) -> Result<commands::UiSnapshot, String> {
        commands::get_snapshot(&state).map_err(err)
    }

    #[tauri::command]
    pub fn load_preview(
        state: State<'_, AppState>,
        match_id: String,
    ) -> Result<commands::UiSnapshot, String> {
        commands::load_preview(&state, &match_id).map_err(err)
    }

    // The cast-obs bridge waits on OBS with blocking channels, so run these two
    // commands on the blocking pool: the window thread and the async runtime
    // (overlay/touch pump) stay responsive while OBS connects or fails closed.
    #[tauri::command]
    pub async fn take_stinger(state: State<'_, AppState>) -> Result<commands::UiSnapshot, String> {
        let state = state.inner().clone();
        tauri::async_runtime::spawn_blocking(move || commands::take_stinger(&state).map_err(err))
            .await
            .map_err(|error| format!("take_stinger task failed: {error}"))?
    }

    #[tauri::command]
    pub async fn panic_standby(state: State<'_, AppState>) -> Result<commands::UiSnapshot, String> {
        let state = state.inner().clone();
        tauri::async_runtime::spawn_blocking(move || commands::panic_standby(&state).map_err(err))
            .await
            .map_err(|error| format!("panic_standby task failed: {error}"))?
    }

    #[tauri::command]
    pub fn add_goal(
        state: State<'_, AppState>,
        side: String,
    ) -> Result<commands::UiSnapshot, String> {
        let side = match side.trim().to_ascii_lowercase().as_str() {
            "blue" => cast_schema::Side::Blue,
            "orange" => cast_schema::Side::Orange,
            _ => return Err(format!("invalid side `{side}` (expected blue or orange)")),
        };
        commands::add_goal(&state, side).map_err(err)
    }

    #[tauri::command]
    pub fn simulate_overtime(state: State<'_, AppState>) -> Result<commands::UiSnapshot, String> {
        commands::simulate_overtime(&state).map_err(err)
    }

    #[tauri::command]
    pub fn advance_clock(
        state: State<'_, AppState>,
        delta_seconds: f64,
    ) -> Result<commands::UiSnapshot, String> {
        commands::advance_clock(&state, delta_seconds).map_err(err)
    }

    #[tauri::command]
    pub async fn tag_replay(
        state: State<'_, AppState>,
        duration_secs: Option<f64>,
    ) -> Result<commands::UiSnapshot, String> {
        commands::tag_replay_with_obs(&state, duration_secs).await.map_err(err)
    }

    #[tauri::command]
    pub fn create_or_update_team(
        state: State<'_, AppState>,
        team: cast_schema::TeamIdentity,
    ) -> Result<Vec<cast_schema::TeamIdentity>, String> {
        commands::create_or_update_team(&state, team).map_err(err)
    }

    #[tauri::command]
    pub fn list_teams(
        state: State<'_, AppState>,
    ) -> Result<Vec<cast_schema::TeamIdentity>, String> {
        commands::list_teams(&state).map_err(err)
    }

    #[tauri::command]
    pub fn lock_roster(
        state: State<'_, AppState>,
        manifest: cast_schema::RosterLockManifest,
    ) -> Result<commands::UiSnapshot, String> {
        commands::lock_roster(&state, manifest).map_err(err)
    }

    #[tauri::command]
    pub fn generate_vdo_room(
        state: State<'_, AppState>,
        host_count: Option<u8>,
    ) -> Result<commands::UiSnapshot, String> {
        commands::generate_vdo_room(&state, host_count).map_err(err)
    }

    #[tauri::command]
    pub fn run_preflight(
        state: State<'_, AppState>,
    ) -> Result<cast_bootstrap::PreflightReport, String> {
        commands::run_preflight(&state).map_err(err)
    }

    #[tauri::command]
    pub fn fix_dependency(
        state: State<'_, AppState>,
        check_id: String,
    ) -> Result<commands::FixResult, String> {
        commands::fix_dependency(&state, &check_id).map_err(err)
    }

    #[tauri::command]
    pub fn get_soundboard_pads(
        state: State<'_, AppState>,
    ) -> Result<Vec<commands::SoundboardPadView>, String> {
        commands::get_soundboard_pads(&state).map_err(err)
    }

    #[tauri::command]
    pub fn trigger_soundboard(
        state: State<'_, AppState>,
        pad_id: String,
    ) -> Result<commands::SoundboardPlayResult, String> {
        commands::trigger_soundboard(&state, &pad_id).map_err(err)
    }

    #[tauri::command]
    pub fn get_deck_layout(
        state: State<'_, AppState>,
    ) -> Result<Vec<cast_hardware::DeckKeyState>, String> {
        commands::get_deck_layout(&state).map_err(err)
    }

    #[tauri::command]
    pub fn license_status(
        state: State<'_, AppState>,
        token: Option<String>,
    ) -> Result<commands::UiSnapshot, String> {
        commands::license_status(&state, token, cast_schema::types::now_ms() / 1000).map_err(err)
    }

    pub fn run() {
        let state = match AppState::open_persistent() {
            Ok(state) => state,
            Err(error) => {
                eprintln!("persistent database unavailable ({error}); using in-memory state");
                AppState::new()
            }
        };
        let obs_config = obs_config_from_env();
        println!(
            "OBS_BRIDGE attached {}:{} (stinger `{}`@{}ms, standby scene `{}`)",
            obs_config.host,
            obs_config.port,
            obs_config.stinger_transition,
            obs_config.stinger_duration_ms,
            obs_config.standby_scene
        );
        state.attach_obs_bridge(Arc::new(CastObsBridge::spawn_obws(obs_config)));
        tauri::Builder::default()
            .manage(state)
            .setup(|app| {
                use tauri::Manager;
                let state = app.state::<AppState>().inner().clone();
                let setup_state = state.clone();
                tauri::async_runtime::spawn(async move {
                    crate::runtime::start_background_services(setup_state);
                });
                let bridge_state = state.clone();
                tauri::async_runtime::spawn(async move {
                    match commands::start_overlay_bridge(&bridge_state, "127.0.0.1:4880").await {
                        Ok(bridge) => {
                            println!(
                                "CAST_SERVER_LISTENING {} PIN={} TOUCH={}",
                                bridge.overlay_url(),
                                bridge.pin,
                                bridge.touch_url()
                            );
                            bridge.pump(bridge_state).await;
                        }
                        Err(error) => eprintln!("overlay server bridge failed: {error}"),
                    }
                });
                Ok(())
            })
            .invoke_handler(tauri::generate_handler![
                get_snapshot,
                load_preview,
                take_stinger,
                panic_standby,
                add_goal,
                simulate_overtime,
                advance_clock,
                tag_replay,
                create_or_update_team,
                list_teams,
                lock_roster,
                generate_vdo_room,
                run_preflight,
                fix_dependency,
                get_soundboard_pads,
                trigger_soundboard,
                get_deck_layout,
                license_status,
            ])
            .run(tauri::generate_context!())
            .expect("error while running Habiff Cast");
    }
}
