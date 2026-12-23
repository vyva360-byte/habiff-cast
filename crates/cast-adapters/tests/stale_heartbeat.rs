//! Stale-heartbeat protection: >3s without telemetry marks the adapter
//! Degraded, preserves score and roster, and unlocks manual producer control.

use cast_adapters::{AdapterMessage, RocketLeagueSosAdapter, SosConfig};
use cast_schema::AdapterHealth;

#[test]
fn stale_heartbeat_after_three_seconds_preserves_score_and_unlocks_manual() {
    let mut adapter = RocketLeagueSosAdapter::new(SosConfig::default());
    adapter.handle_message(r#"{"type":"match_start"}"#, 0);
    adapter.handle_message(r#"{"type":"clock","seconds_remaining":200}"#, 3_000);
    adapter.handle_message(
        r#"{"type":"goal","side":"orange","player":"Kilo","score":{"blue":1,"orange":2}}"#,
        4_000,
    );
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Healthy);
    assert!(!adapter.state().manual_control_unlocked());

    // Exactly 3.000s after the last packet: not stale yet.
    let messages = adapter.tick(7_000);
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Healthy);
    assert!(!messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Health {
            health: AdapterHealth::Degraded,
            ..
        }
    )));

    // 1 ms past 3s: Degraded, manual unlocked, score preserved.
    let messages = adapter.tick(7_001);
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Degraded);
    assert!(adapter.state().manual_control_unlocked());
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Health {
            health: AdapterHealth::Degraded,
            ..
        }
    )));
    assert_eq!(adapter.state().blue_score, 1);
    assert_eq!(adapter.state().orange_score, 2);
    assert_eq!(adapter.state().blue.name, "Blue Squad");
    assert_eq!(adapter.state().orange.name, "Orange Squad");

    // Overlays are never blanked: the state still carries full teams and scores.
    let state_message = messages.iter().find_map(|m| match m {
        AdapterMessage::State(state) => Some(state),
        _ => None,
    });
    if let Some(state) = state_message {
        assert_eq!(state.blue_score, 1);
        assert_eq!(state.orange_score, 2);
        assert_eq!(state.blue.name, "Blue Squad");
        assert!(!state.blue.primary_color.is_empty());
    }

    // Degraded health is reported once, not on every tick.
    let messages = adapter.tick(7_200);
    assert!(!messages.iter().any(|m| matches!(m, AdapterMessage::Health { .. })));

    // Fresh telemetry restores Healthy immediately.
    let messages = adapter.handle_message(r#"{"type":"clock","seconds_remaining":180}"#, 7_500);
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Healthy);
    assert!(!adapter.state().manual_control_unlocked());
    assert!(messages.iter().any(|m| matches!(
        m,
        AdapterMessage::Health {
            health: AdapterHealth::Healthy,
            ..
        }
    )));
    assert_eq!(adapter.state().blue_score, 1);
    assert_eq!(adapter.state().orange_score, 2);
}

#[tokio::test]
async fn webhook_adapter_goes_degraded_too() {
    use cast_adapters::{GenericWebhookAdapter, WebhookConfig};
    let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
    adapter
        .handle_update(r#"{"phase":"REGULATION","clock_seconds":60,"blue_score":3,"orange_score":1}"#, 1_000)
        .unwrap();
    adapter.tick(5_000);
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Degraded);
    assert_eq!(adapter.state().blue_score, 3);
    assert_eq!(adapter.state().orange_score, 1);
    adapter
        .handle_update(r#"{"clock_seconds":50}"#, 5_100)
        .unwrap();
    assert_eq!(adapter.state().adapter_health, AdapterHealth::Healthy);
}
