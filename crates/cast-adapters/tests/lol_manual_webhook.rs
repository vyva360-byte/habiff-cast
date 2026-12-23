//! LoL fixture replay, Universal Manual command sequence and Generic Webhook
//! update sequence.

use std::collections::HashMap;

use cast_adapters::{
    AdapterMessage, GenericWebhookAdapter, LolConfig, LolDataSource, LolLiveAdapter,
    ManualCommand, ManualConfig, UniversalManualAdapter, WebhookConfig,
};
use cast_schema::{BroadcastEvent, BroadcastEventKind, ClockPhase};
use serde_json::Value;

fn fixture(name: &str) -> String {
    let path = format!("{}/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

struct OfflineSource;

#[async_trait::async_trait]
impl LolDataSource for OfflineSource {
    async fn fetch_allgamedata(&self) -> Result<Value, cast_adapters::AdapterError> {
        Err(cast_adapters::AdapterError::Transport("offline".into()))
    }
}

#[tokio::test]
async fn lol_fixture_replay_to_game_end() {
    let mut adapter = LolLiveAdapter::with_source(LolConfig::default(), Box::new(OfflineSource));
    let live: Value = serde_json::from_str(&fixture("lol_liveclient.json")).unwrap();
    let messages = adapter.handle_payload(&live, 10_000);
    let state = adapter.state();
    assert_eq!(state.blue_score, 16);
    assert_eq!(state.orange_score, 11);
    assert_eq!(state.players.len(), 6);
    assert_eq!(state.clock.phase, ClockPhase::OvertimeCountUp);
    assert_eq!(state.clock.display(), "+12:22");
    let dragon_events = messages
        .iter()
        .filter(|m| matches!(m, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch))
        .count();
    assert_eq!(dragon_events, 2, "two DragonKill clutch events");

    // Replaying the same payload does not duplicate events.
    let messages = adapter.handle_payload(&live, 11_000);
    assert!(!messages
        .iter()
        .any(|m| matches!(m, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch)));

    let end: Value = serde_json::from_str(&fixture("lol_game_end.json")).unwrap();
    let messages = adapter.handle_payload(&end, 20_000);
    let state = adapter.state();
    assert_eq!(state.clock.phase, ClockPhase::PostMatch);
    assert_eq!(state.blue_score, 31);
    assert_eq!(state.orange_score, 13);
    let match_end = messages
        .iter()
        .find_map(|m| match m {
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd => Some(e.clone()),
            _ => None,
        })
        .expect("MatchEnd event");
    assert_eq!(match_end.payload["winner"], "Order");
    assert_eq!(match_end.replay_tag, false);
}

#[test]
fn manual_fixture_command_sequence() {
    let raw: Value = serde_json::from_str(&fixture("manual_updates.json")).unwrap();
    assert_eq!(raw["match_id"], "manual-match-1");
    let commands = raw["commands"].as_array().unwrap();
    let mut adapter = UniversalManualAdapter::new(ManualConfig::default());
    let mut events: Vec<BroadcastEvent> = Vec::new();
    for (index, command_value) in commands.iter().enumerate() {
        let command: ManualCommand = serde_json::from_value(command_value.clone()).unwrap();
        let now_ms = (index as i64 + 1) * 1_000;
        for message in adapter.apply_command(command, now_ms) {
            if let AdapterMessage::Event(event) = message {
                events.push(event);
            }
        }
    }
    let state = adapter.state();
    assert_eq!(state.blue_score, 1);
    assert_eq!(state.orange_score, 1);
    assert_eq!(state.clock.phase, ClockPhase::Regulation);
    // 300s - 1s (blue goal) - 1s (orange goal) - 1s (pause) - 0s (paused/resume) - 1s (adjust) - 60s - 1s (emit) = 235s = 3:55 (ceil).
    assert_eq!(state.clock.display(), "3:55");
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::MatchStart));
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == BroadcastEventKind::Goal)
            .count(),
        2
    );
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::LowerThird && e.description.contains("Analyst desk")));
}

#[tokio::test]
async fn webhook_fixture_update_sequence_reaches_overtime_winner() {
    let raw: Value = serde_json::from_str(&fixture("webhook_updates.json")).unwrap();
    let updates = raw["updates"].as_array().unwrap();
    let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
    let mut events: Vec<BroadcastEvent> = Vec::new();
    let mut phases: HashMap<i64, ClockPhase> = HashMap::new();
    for update in updates {
        let at_ms = update["at_ms"].as_i64().unwrap();
        let payload = update["payload"].to_string();
        let messages = adapter.handle_update(&payload, at_ms).unwrap();
        for message in messages {
            if let AdapterMessage::Event(event) = message {
                events.push(event);
            }
        }
        phases.insert(at_ms, adapter.state().clock.phase);
    }
    assert_eq!(phases.get(&0), Some(&ClockPhase::Regulation));
    assert_eq!(phases.get(&9_000), Some(&ClockPhase::Regulation));
    // 0:00 tie at 290s moves to overtime, overtime goal at 293s ends the match.
    assert_eq!(phases.get(&290_000), Some(&ClockPhase::OvertimeCountUp));
    assert_eq!(phases.get(&293_000), Some(&ClockPhase::PostMatch));

    let state = adapter.state();
    assert_eq!(state.blue_score, 2);
    assert_eq!(state.orange_score, 1);
    assert_eq!(state.clock.phase, ClockPhase::PostMatch);
    assert_eq!(state.players.len(), 2);
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::OvertimeStart));
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::Kickoff));
    assert!(events.iter().any(
        |e| e.kind == BroadcastEventKind::Goal && e.replay_tag && e.player.as_deref() == Some("Ace")
    ));
    assert!(events.iter().any(|e| e.kind == BroadcastEventKind::Clutch && e.replay_tag));
    assert!(events.iter().any(|e| e.kind == BroadcastEventKind::MatchEnd));
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == BroadcastEventKind::Goal)
            .count(),
        3
    );
}
