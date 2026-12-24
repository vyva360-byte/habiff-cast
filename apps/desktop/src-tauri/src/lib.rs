//! # habiff-cast-desktop
//!
//! Director Control UI for HABIFF CAST. All broadcast logic lives in
//! [`commands`] (platform independent, unit tested on every OS). The Tauri v2
//! shell wraps those commands on Windows and macOS; on Linux the crate still
//! builds as the shared command library (and `run()` prints a hint).

pub mod commands;
pub mod obs_bridge;
pub mod runtime;
pub mod sidecar_runtime;

pub use commands::*;
pub use obs_bridge::*;
pub use sidecar_runtime::{MediaRuntimeState, MediaRuntimeStatus, MediaToolHealth, SidecarRuntime};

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
    use tauri::State;

    use crate::commands::{self, AppState, DesktopError};
    use crate::sidecar_runtime::{self, MediaRuntimeStatus, SidecarRuntime};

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

    #[tauri::command]
    pub async fn take_stinger(state: State<'_, AppState>) -> Result<commands::UiSnapshot, String> {
        commands::take_stinger_with_obs(&state).await.map_err(err)
    }

    #[tauri::command]
    pub async fn panic_standby(state: State<'_, AppState>) -> Result<commands::UiSnapshot, String> {
        commands::panic_standby_with_obs(&state).await.map_err(err)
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

    #[tauri::command]
    pub async fn get_sidecar_health(
        runtime: State<'_, SidecarRuntime>,
    ) -> Result<MediaRuntimeStatus, String> {
        Ok(runtime.health().await)
    }

    #[tauri::command]
    pub async fn restart_sidecars(
        runtime: State<'_, SidecarRuntime>,
    ) -> Result<MediaRuntimeStatus, String> {
        runtime.shutdown().await;
        Ok(runtime.start().await)
    }

    #[tauri::command]
    pub async fn stop_sidecars(
        runtime: State<'_, SidecarRuntime>,
    ) -> Result<MediaRuntimeStatus, String> {
        Ok(runtime.shutdown().await)
    }

    pub fn run() {
        tauri::Builder::default()
            .manage(AppState::new())
            .setup(|app| {
                use tauri::Manager;

                let executable_dir = std::env::current_exe()
                    .ok()
                    .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
                    .or_else(|| app.path().resource_dir().ok())
                    .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                let resource_dir = app
                    .path()
                    .resource_dir()
                    .unwrap_or_else(|_| executable_dir.clone());
                let app_data_dir = app
                    .path()
                    .app_data_dir()
                    .unwrap_or_else(|_| std::env::temp_dir().join("si.habiff.cast"));
                let paths = sidecar_runtime::MediaRuntimePaths::new(
                    executable_dir.clone(),
                    resource_dir.clone(),
                    app_data_dir,
                );
                let mut doctor = commands::doctor_config(&app.state::<AppState>())
                    .with_installed_layout(executable_dir.clone(), resource_dir.clone())
                    .with_bundled_ffmpeg(executable_dir.join("ffmpeg.exe"));
                doctor.sidecar_manifest_path = paths.manifest_path();
                doctor.ffmpeg_library_dir = Some(resource_dir.join("sidecars"));
                commands::configure_doctor(&app.state::<AppState>(), doctor);
                let runtime = SidecarRuntime::new(paths);
                app.manage(runtime.clone());
                let runtime_start = runtime.clone();
                tauri::async_runtime::spawn(async move {
                    let status = runtime_start.start().await;
                    println!(
                        "SIDECAR_RUNTIME state={:?} mediamtx={} ffmpeg={}",
                        status.state, status.message, status.ffmpeg.detail
                    );
                });
                tauri::async_runtime::spawn(async move {
                    runtime.monitor().await;
                });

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
                get_sidecar_health,
                restart_sidecars,
                stop_sidecars,
            ])
            .build(tauri::generate_context!())
            .expect("error while building Habiff Cast")
            .run(|app_handle, event| {
                if matches!(
                    event,
                    tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }
                ) {
                    use tauri::Manager;
                    if let Some(runtime) = app_handle.try_state::<SidecarRuntime>() {
                        let _ = tauri::async_runtime::block_on(runtime.shutdown());
                    }
                }
            });
    }
}
