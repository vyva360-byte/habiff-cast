//! Full Rocket League overtime match replayed from the deterministic fixture.

use cast_adapters::{AdapterMessage, RocketLeagueSosAdapter, SosConfig};
use cast_schema::{
    BroadcastEvent, BroadcastEventKind, ClockPhase, HeatLevel, RosterLockManifest, Side,
};
use serde_json::Value;

fn fixture(name: &str) -> String {
    let path = format!("{}/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

fn fixture_lines() -> Vec<(i64, String)> {
    fixture("rl_ot_match.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let value: Value = serde_json::from_str(line).expect("valid fixture line");
            (value["at_ms"].as_i64().expect("at_ms"), line.to_string())
        })
        .collect()
}

#[test]
fn full_overtime_match_replays_with_roster_lock_and_heat() {
    let lock: RosterLockManifest =
        serde_json::from_str(&fixture("rl_roster_lock.json")).expect("roster lock fixture");
    let mut adapter = RocketLeagueSosAdapter::new(SosConfig::default().with_roster_lock(lock));

    let mut events: Vec<BroadcastEvent> = Vec::new();
    let mut phase_at_112 = None;
    let mut display_at_100 = None;
    let mut display_at_129 = None;
    let mut heat_at_129 = None;
    let mut ot_elapsed_at_112_5 = None;
    let mut states_seen = 0usize;

    for (at_ms, line) in fixture_lines() {
        let messages = adapter.handle_message(&line, at_ms);
        for message in messages {
            match message {
                AdapterMessage::Event(event) => events.push(event),
                AdapterMessage::State(state) => {
                    states_seen += 1;
                    assert_eq!(state.blue.name, "Obsidian", "at_ms={at_ms}");
                    assert_eq!(state.orange.name, "Apex Nova", "at_ms={at_ms}");
                    assert!(state.roster_locked);
                }
                AdapterMessage::Health { .. } => {}
            }
        }
        let state = adapter.state();
        // Roster Lock must hold at EVERY single point of the match.
        assert_eq!(state.blue.name, "Obsidian", "roster lock reverted at at_ms={at_ms}");
        assert_eq!(state.orange.name, "Apex Nova", "roster lock reverted at at_ms={at_ms}");
        assert_eq!(state.blue.tag, "OBS");
        assert_eq!(state.orange.tag, "APX");

        match at_ms {
            100_000 => display_at_100 = Some(state.clock.display()),
            112_000 => phase_at_112 = Some(state.clock.phase),
            112_500 => ot_elapsed_at_112_5 = Some(state.clock.overtime_elapsed_ms),
            129_000 => {
                display_at_129 = Some(state.clock.display());
                heat_at_129 = Some(state.heat.clone());
            }
            _ => {}
        }
    }

    // Countdown (3s) completed before the first regulation clock message.
    assert!(states_seen > 0, "adapter must emit state snapshots");

    // 0:12 left in regulation with a 2-2 tie.
    assert_eq!(display_at_100.as_deref(), Some("0:12"));

    // Tied 0:00 -> OVERTIME_COUNTUP.
    assert_eq!(phase_at_112, Some(ClockPhase::OvertimeCountUp));

    // Clock counts up: +0:17 at 129s.
    assert_eq!(ot_elapsed_at_112_5, Some(500));
    assert_eq!(display_at_129.as_deref(), Some("+0:17"));

    // Tied overtime on series match point is HIGH heat (85 + 10 series = 95).
    let heat = heat_at_129.expect("heat snapshot at 129s");
    assert_eq!(heat.level, HeatLevel::High);
    assert_eq!(heat.score, 95);
    assert!(heat.reasons.iter().any(|r| r == "sudden death"));
    assert!(heat.reasons.iter().any(|r| r == "overtime"));
    assert!(heat.reasons.iter().any(|r| r == "series match point"));

    // Overtime goal -> POST_MATCH with locked names and 2-3 score.
    let final_state = adapter.state();
    assert_eq!(final_state.clock.phase, ClockPhase::PostMatch);
    assert_eq!(final_state.blue_score, 2);
    assert_eq!(final_state.orange_score, 3);
    assert_eq!(final_state.blue.name, "Obsidian");
    assert_eq!(final_state.orange.name, "Apex Nova");
    assert_eq!(
        final_state.resolve_team_name(Side::Blue, Some("xX_dirty_lobby_Xx")),
        "Obsidian"
    );

    // Events: 5 replay-tagged goals (4 regulation + OT winner), OT start,
    // clutch winner, match end.
    let goals: Vec<&BroadcastEvent> = events
        .iter()
        .filter(|e| e.kind == BroadcastEventKind::Goal)
        .collect();
    assert_eq!(goals.len(), 5, "one Goal event per goal");
    assert!(goals.iter().all(|e| e.replay_tag));

    let overtime_start = events
        .iter()
        .find(|e| e.kind == BroadcastEventKind::OvertimeStart)
        .expect("OvertimeStart event");
    assert!(overtime_start.replay_tag);

    let clutch = events
        .iter()
        .find(|e| e.kind == BroadcastEventKind::Clutch)
        .expect("Clutch event for the overtime winner");
    assert_eq!(clutch.side, Some(Side::Orange));
    assert!(clutch.replay_tag);
    assert!(clutch.description.contains("Apex Nova"));
    assert_eq!(clutch.payload["winner"], "Apex Nova");

    let final_goal = goals.last().unwrap();
    assert_eq!(final_goal.side, Some(Side::Orange));
    assert_eq!(final_goal.player.as_deref(), Some("Kilo"));
    assert_eq!(
        final_goal.payload["ball_speed_kph"].as_f64(),
        Some(128.0)
    );
    assert_eq!(final_goal.payload["overtime"].as_bool(), Some(true));

    let match_end = events
        .iter()
        .find(|e| e.kind == BroadcastEventKind::MatchEnd)
        .expect("MatchEnd event");
    assert_eq!(match_end.payload["blue_score"], 2);
    assert_eq!(match_end.payload["orange_score"], 3);

    // Save/Shot statfeed events were normalized.
    assert!(events.iter().any(|e| e.kind == BroadcastEventKind::Save));
    assert!(events.iter().any(|e| e.kind == BroadcastEventKind::Shot));
    assert!(events.iter().any(|e| e.kind == BroadcastEventKind::Kickoff));
    assert!(events.iter().any(|e| e.kind == BroadcastEventKind::MatchStart));

    // No event descriptions leaked dirty lobby names.
    assert!(!events.iter().any(|e| e.description.contains("dirty")));
}
