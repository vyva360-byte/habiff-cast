//! QA gate 2 — Overtime FSM Torture Test.
//!
//! Forces 0:00 tie -> OvertimeCountUp -> mid-OT disconnect (5s) -> reconnect ->
//! OT goal, and verifies the clock never freezes and Roster Lock names never
//! revert to raw lobby strings.

use cast_adapters::{AdapterMessage, RocketLeagueSosAdapter, SosConfig};
use cast_schema::{
    AdapterHealth, BroadcastEventKind, ClockPhase, HeatLevel, RosterLockManifest, Side,
    TeamIdentity,
};

fn lock() -> RosterLockManifest {
    RosterLockManifest::new(
        "habiff-league",
        "season-1",
        "torture-match",
        TeamIdentity::new("t-obs", "Obsidian", "OBS", "#38BDF8", "#0C0C0F"),
        TeamIdentity::new("t-apx", "Apex Nova", "APX", "#FF8A3D", "#0C0C0F"),
        5,
        0,
    )
}

#[test]
fn overtime_fsm_torture_mid_ot_disconnect_reconnect_and_ot_goal() {
    let mut adapter = RocketLeagueSosAdapter::new(
        SosConfig {
            match_id: "torture-match".to_string(),
            ..SosConfig::default()
        }
        .with_roster_lock(lock()),
    );

    // Dirty lobby names must be ignored from the first moment.
    adapter.handle_message(
        r#"{"type":"match_start","team_names":{"blue":"dirty_lobby_B","orange":"dirty_lobby_O"}}"#,
        0,
    );
    assert_eq!(adapter.state().blue.name, "Obsidian");
    assert_eq!(adapter.state().orange.name, "Apex Nova");

    adapter.handle_message(r#"{"type":"clock","seconds_remaining":2.0}"#, 3_000);
    adapter.handle_message(
        r#"{"type":"goal","side":"blue","player":"Vex","score":{"blue":1,"orange":0}}"#,
        3_500,
    );
    adapter.handle_message(
        r#"{"type":"goal","side":"orange","player":"Kilo","score":{"blue":1,"orange":1}}"#,
        4_000,
    );

    // 1.0s later the tied regulation clock reaches 0:00 -> overtime count-up.
    let messages = adapter.tick(5_000);
    assert_eq!(adapter.state().clock.phase, ClockPhase::OvertimeCountUp);
    assert_eq!(adapter.state().clock.remaining_ms, 0);
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Event(e) if e.kind == BroadcastEventKind::OvertimeStart
    )));

    // Mid-OT disconnect: no telemetry for 5 seconds (last packet at t=4000).
    let messages = adapter.tick(8_000);
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Degraded);
    assert!(adapter.state().manual_control_unlocked());
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Health {
            health: AdapterHealth::Degraded,
            ..
        }
    )));
    let elapsed_at_8s = adapter.state().clock.overtime_elapsed_ms;
    assert!(elapsed_at_8s >= 3_000, "clock must keep counting during the disconnect");

    let messages = adapter.tick(9_000);
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Degraded);
    let elapsed_at_9s = adapter.state().clock.overtime_elapsed_ms;
    assert!(
        elapsed_at_9s > elapsed_at_8s,
        "clock freezes during disconnect: {elapsed_at_8s} -> {elapsed_at_9s}"
    );
    assert_eq!(elapsed_at_9s, 4_000);
    assert_eq!(adapter.state().clock.phase, ClockPhase::OvertimeCountUp);

    // Score, roster and heat are preserved (overlays never blank).
    assert_eq!(adapter.state().blue_score, 1);
    assert_eq!(adapter.state().orange_score, 1);
    assert_eq!(adapter.state().blue.name, "Obsidian");
    assert_eq!(adapter.state().orange.name, "Apex Nova");
    assert_eq!(adapter.state().blue.tag, "OBS");
    assert_eq!(adapter.state().orange.tag, "APX");
    assert_eq!(adapter.state().heat.level, HeatLevel::High);
    assert!(!messages.iter().any(|m| matches!(
        m,
        AdapterMessage::State(state) if state.blue.name.contains("dirty") || state.orange.name.contains("dirty")
    )));

    // Reconnect: fresh telemetry at t=10000 (6s after the disconnect started).
    let messages = adapter.handle_message(
        r#"{"type":"clock","overtime":true,"overtime_elapsed_seconds":6.0}"#,
        10_000,
    );
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Healthy);
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Health {
            health: AdapterHealth::Healthy,
            ..
        }
    )));
    assert_eq!(adapter.state().clock.display(), "+0:06");
    assert_eq!(adapter.state().blue.name, "Obsidian");
    assert_eq!(adapter.state().orange.name, "Apex Nova");

    // Overtime goal -> POST_MATCH, winner blue, locked names intact.
    let messages = adapter.handle_message(
        r#"{"type":"goal","side":"blue","player":"Vex","ball_speed_kph":131,"score":{"blue":2,"orange":1}}"#,
        12_000,
    );
    assert_eq!(adapter.state().clock.phase, ClockPhase::PostMatch);
    assert_eq!(adapter.state().blue_score, 2);
    assert_eq!(adapter.state().orange_score, 1);
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch && e.side == Some(Side::Blue)
    )));
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd
    )));
    assert_eq!(adapter.state().blue.name, "Obsidian");
    assert_eq!(adapter.state().orange.name, "Apex Nova");
    assert_eq!(adapter.state().blue.tag, "OBS");
}
