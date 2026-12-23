//! Broadcast events and the in-process event bus.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::types::Side;

/// Canonical event kinds emitted by adapters, the clock FSM and the director.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BroadcastEventKind {
    MatchStart,
    Kickoff,
    Goal,
    Save,
    Assist,
    Shot,
    Demo,
    Clutch,
    RoundEnd,
    OvertimeStart,
    MatchEnd,
    Intermission,
    ReplayTagged,
    LowerThird,
    Custom,
}

/// One event on the broadcast timeline. Stored in SQLite and synced to cloud.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BroadcastEvent {
    pub id: String,
    pub match_id: String,
    pub ts_ms: i64,
    pub kind: BroadcastEventKind,
    #[serde(default)]
    pub side: Option<Side>,
    #[serde(default)]
    pub player: Option<String>,
    #[serde(default)]
    pub description: String,
    /// True when the replay engine should tag/save a clip for this event.
    #[serde(default)]
    pub replay_tag: bool,
    #[serde(default)]
    pub payload: Value,
}

impl BroadcastEvent {
    pub fn new(match_id: impl Into<String>, kind: BroadcastEventKind, ts_ms: i64) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            match_id: match_id.into(),
            ts_ms,
            kind,
            side: None,
            player: None,
            description: String::new(),
            replay_tag: matches!(
                kind,
                BroadcastEventKind::Goal
                    | BroadcastEventKind::Clutch
                    | BroadcastEventKind::OvertimeStart
            ),
            payload: Value::Null,
        }
    }

    pub fn with_side(mut self, side: Side) -> Self {
        self.side = Some(side);
        self
    }

    pub fn with_player(mut self, player: impl Into<String>) -> Self {
        self.player = Some(player.into());
        self
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn with_replay_tag(mut self, replay_tag: bool) -> Self {
        self.replay_tag = replay_tag;
        self
    }

    pub fn with_payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }

    /// Events that the Pro replay pipeline should save (goals, clutches and
    /// anything explicitly tagged for replay).
    pub fn is_high_value(&self) -> bool {
        matches!(
            self.kind,
            BroadcastEventKind::Goal
                | BroadcastEventKind::Clutch
                | BroadcastEventKind::OvertimeStart
        ) || self.replay_tag
    }
}

/// Fan-out event bus built on Tokio broadcast channels.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<BroadcastEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    /// Publish an event. Returns the number of active receivers that got it.
    pub fn publish(&self, event: BroadcastEvent) -> usize {
        self.sender.send(event).unwrap_or(0)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BroadcastEvent> {
        self.sender.subscribe()
    }

    pub fn receiver_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(512)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_builder_sets_replay_tags() {
        let goal = BroadcastEvent::new("m1", BroadcastEventKind::Goal, 1_000)
            .with_side(Side::Blue)
            .with_player("Vex")
            .with_description("Goal!");
        assert!(goal.is_high_value());
        assert!(goal.replay_tag);
        let save = BroadcastEvent::new("m1", BroadcastEventKind::Save, 1_100);
        assert!(!save.is_high_value());
        let tagged = BroadcastEvent::new("m1", BroadcastEventKind::Custom, 1_200).with_replay_tag(true);
        assert!(tagged.is_high_value());
    }

    #[tokio::test]
    async fn bus_delivers_events_to_subscribers() {
        let bus = EventBus::new(8);
        let mut rx = bus.subscribe();
        let ev = BroadcastEvent::new("m2", BroadcastEventKind::Kickoff, 5_000);
        assert_eq!(bus.publish(ev.clone()), 1);
        let got = rx.recv().await.unwrap();
        assert_eq!(got, ev);
        assert_eq!(bus.receiver_count(), 1);
    }
}
