//! Stream Deck tally layout, key actions and debouncing.
//!
//! Deck layout (15 keys, Stream Deck MK.2):
//! - Keys 0..12: match slot keys. Program = Red, Preview = Green,
//!   Heat > 80 = flashing Amber, otherwise Idle.
//! - Key 12: TAKE (stinger).
//! - Key 13: REPLAY (tag & save clip).
//! - Key 14: PANIC (standby toggle).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Idle key color (obsidian slate).
pub const COLOR_IDLE: &str = "#1F2430";
/// Preview tally (broadcast green).
pub const COLOR_PREVIEW: &str = "#22C55E";
/// Program tally (broadcast red).
pub const COLOR_PROGRAM: &str = "#EF4444";
/// RedZone Heat alert (flashing amber).
pub const COLOR_HEAT_ALERT: &str = "#F59E0B";

/// Total keys on the deck (Stream Deck MK.2).
pub const DECK_KEY_COUNT: usize = 15;
/// Match keys available on the deck.
pub const MATCH_KEY_SLOTS: usize = 12;
/// Take key index.
pub const KEY_TAKE: usize = 12;
/// Replay key index.
pub const KEY_REPLAY: usize = 13;
/// Panic standby key index.
pub const KEY_PANIC: usize = 14;

/// Heat above this value makes an idle match key flash amber.
pub const HEAT_ALERT_THRESHOLD: u8 = 80;
/// Half period of the amber flash in milliseconds.
pub const FLASH_PERIOD_MS: i64 = 500;
/// Default per-key debounce window.
pub const DEFAULT_DEBOUNCE_MS: u64 = 120;

/// Tally color role for a deck key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TallyColor {
    Idle,
    Preview,
    Program,
    HeatAlert,
}

impl TallyColor {
    /// Hex color painted on the key.
    pub fn hex(self) -> &'static str {
        match self {
            TallyColor::Idle => COLOR_IDLE,
            TallyColor::Preview => COLOR_PREVIEW,
            TallyColor::Program => COLOR_PROGRAM,
            TallyColor::HeatAlert => COLOR_HEAT_ALERT,
        }
    }
}

/// Action emitted by a hardware control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HardwareAction {
    Take,
    PreviewMatch { index: usize },
    PanicToggle,
    ReplayTag,
    Soundboard { pad_id: String },
    MuteMaster,
    RefreshOverlay,
}

/// Rendered state of one Stream Deck key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckKeyState {
    pub index: usize,
    pub label: String,
    pub sublabel: String,
    pub color: TallyColor,
    pub hex: String,
    pub flashing: bool,
    pub action: Option<HardwareAction>,
}

/// True on the "on" half of the 500ms flash cycle.
pub fn is_flash_on(now_ms: i64) -> bool {
    (now_ms.max(0) / FLASH_PERIOD_MS) % 2 == 0
}

/// Map a deck key to its action. Keys 0..match_count load a match into
/// Preview; the three right-hand keys are Take, Replay and Panic.
pub fn action_for_key(
    index: usize,
    _program: Option<usize>,
    _preview: Option<usize>,
    match_count: usize,
) -> Option<HardwareAction> {
    match index {
        KEY_TAKE => Some(HardwareAction::Take),
        KEY_REPLAY => Some(HardwareAction::ReplayTag),
        KEY_PANIC => Some(HardwareAction::PanicToggle),
        i if i < MATCH_KEY_SLOTS && i < match_count => {
            Some(HardwareAction::PreviewMatch { index: i })
        }
        _ => None,
    }
}

/// Build the 15-key deck grid from live broadcast state.
///
/// `heat_scores` is indexed by match slot. `labels` are optional match labels
/// (defaults to `MATCH n`). Program wins over Preview, which wins over Heat.
pub fn render_deck_grid(
    program: Option<usize>,
    preview: Option<usize>,
    heat_scores: &[u8],
    labels: &[String],
) -> Vec<DeckKeyState> {
    let match_count = heat_scores.len().min(MATCH_KEY_SLOTS);
    let mut keys = Vec::with_capacity(DECK_KEY_COUNT);

    for index in 0..MATCH_KEY_SLOTS {
        let action = action_for_key(index, program, preview, match_count);
        if index < match_count {
            let heat = heat_scores[index].min(100);
            let label = labels
                .get(index)
                .filter(|l| !l.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| format!("MATCH {}", index + 1));
            let (color, sublabel, flashing) = if program == Some(index) {
                (TallyColor::Program, "PGM".to_string(), false)
            } else if preview == Some(index) {
                (TallyColor::Preview, "PVW".to_string(), false)
            } else if heat > HEAT_ALERT_THRESHOLD {
                (TallyColor::HeatAlert, format!("HOT {heat}"), true)
            } else {
                (TallyColor::Idle, format!("HEAT {heat}"), false)
            };
            keys.push(DeckKeyState {
                index,
                label,
                sublabel,
                color,
                hex: color.hex().to_string(),
                flashing,
                action,
            });
        } else {
            keys.push(DeckKeyState {
                index,
                label: "EMPTY".to_string(),
                sublabel: String::new(),
                color: TallyColor::Idle,
                hex: TallyColor::Idle.hex().to_string(),
                flashing: false,
                action: None,
            });
        }
    }

    keys.push(DeckKeyState {
        index: KEY_TAKE,
        label: "TAKE".to_string(),
        sublabel: "STINGER".to_string(),
        color: TallyColor::Idle,
        hex: TallyColor::Idle.hex().to_string(),
        flashing: false,
        action: Some(HardwareAction::Take),
    });
    keys.push(DeckKeyState {
        index: KEY_REPLAY,
        label: "REPLAY".to_string(),
        sublabel: "CLIP 15s".to_string(),
        color: TallyColor::Idle,
        hex: TallyColor::Idle.hex().to_string(),
        flashing: false,
        action: Some(HardwareAction::ReplayTag),
    });
    keys.push(DeckKeyState {
        index: KEY_PANIC,
        label: "PANIC".to_string(),
        sublabel: "STANDBY".to_string(),
        color: TallyColor::HeatAlert,
        hex: TallyColor::HeatAlert.hex().to_string(),
        flashing: false,
        action: Some(HardwareAction::PanicToggle),
    });

    keys
}

/// Per-key debouncer. Prevents a double-cut when a key bounces or is pressed
/// twice quickly.
#[derive(Debug, Clone)]
pub struct Debouncer {
    min_interval_ms: u64,
    last_fired: HashMap<usize, i64>,
}

impl Debouncer {
    pub fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_fired: HashMap::new(),
        }
    }

    /// Returns true when the key press should fire, then records the time.
    pub fn should_fire(&mut self, key: usize, now_ms: i64) -> bool {
        if let Some(&last) = self.last_fired.get(&key) {
            if now_ms.saturating_sub(last) < self.min_interval_ms as i64 {
                return false;
            }
        }
        self.last_fired.insert(key, now_ms);
        true
    }

    pub fn last_fired_ms(&self, key: usize) -> Option<i64> {
        self.last_fired.get(&key).copied()
    }
}

impl Default for Debouncer {
    fn default() -> Self {
        Self::new(DEFAULT_DEBOUNCE_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("Match {}", i + 1)).collect()
    }

    #[test]
    fn program_and_preview_tallies() {
        let keys = render_deck_grid(Some(0), Some(1), &[70, 40, 10], &labels(3));
        assert_eq!(keys.len(), DECK_KEY_COUNT);

        let program_key = &keys[0];
        assert_eq!(program_key.color, TallyColor::Program);
        assert_eq!(program_key.hex, "#EF4444");
        assert_eq!(program_key.sublabel, "PGM");
        assert!(!program_key.flashing);

        let preview_key = &keys[1];
        assert_eq!(preview_key.color, TallyColor::Preview);
        assert_eq!(preview_key.hex, "#22C55E");
        assert_eq!(preview_key.sublabel, "PVW");

        let idle = &keys[2];
        assert_eq!(idle.color, TallyColor::Idle);
        assert_eq!(idle.sublabel, "HEAT 10");

        // Unused match slots are EMPTY with no action.
        assert_eq!(keys[3].label, "EMPTY");
        assert_eq!(keys[3].action, None);
        assert_eq!(keys[3].sublabel, "");
    }

    #[test]
    fn program_tally_wins_over_preview_and_heat() {
        let keys = render_deck_grid(Some(0), Some(0), &[95], &labels(1));
        assert_eq!(keys[0].color, TallyColor::Program);
        assert!(!keys[0].flashing);
    }

    #[test]
    fn heat_above_80_flashes_amber_only_when_idle() {
        let heat = [81u8, 80, 79, 100];
        let keys = render_deck_grid(None, None, &heat, &labels(4));
        assert_eq!(keys[0].color, TallyColor::HeatAlert);
        assert!(keys[0].flashing);
        assert_eq!(keys[0].hex, COLOR_HEAT_ALERT);
        assert_eq!(keys[0].sublabel, "HOT 81");

        // 80 is not > 80: stays idle.
        assert_eq!(keys[1].color, TallyColor::Idle);
        assert!(!keys[1].flashing);
        assert_eq!(keys[2].color, TallyColor::Idle);
        assert_eq!(keys[3].color, TallyColor::HeatAlert);
        assert!(keys[3].flashing);
    }

    #[test]
    fn flash_cycle_is_500ms() {
        assert!(is_flash_on(0));
        assert!(is_flash_on(499));
        assert!(!is_flash_on(500));
        assert!(!is_flash_on(999));
        assert!(is_flash_on(1000));
        assert!(is_flash_on(1499));
        assert!(!is_flash_on(1500));
        assert!(is_flash_on(-5));
    }

    #[test]
    fn function_keys_and_match_key_actions() {
        let keys = render_deck_grid(Some(0), Some(1), &[10, 20, 30], &labels(3));
        assert_eq!(keys[0].action, Some(HardwareAction::PreviewMatch { index: 0 }));
        assert_eq!(keys[2].action, Some(HardwareAction::PreviewMatch { index: 2 }));

        let take = &keys[KEY_TAKE];
        assert_eq!(take.label, "TAKE");
        assert_eq!(take.action, Some(HardwareAction::Take));
        let replay = &keys[KEY_REPLAY];
        assert_eq!(replay.label, "REPLAY");
        assert_eq!(replay.action, Some(HardwareAction::ReplayTag));
        let panic = &keys[KEY_PANIC];
        assert_eq!(panic.label, "PANIC");
        assert_eq!(panic.action, Some(HardwareAction::PanicToggle));
        assert_eq!(panic.color, TallyColor::HeatAlert);
        assert!(!panic.flashing);

        assert_eq!(action_for_key(5, None, None, 3), None);
        assert_eq!(action_for_key(0, None, None, 0), None);
        assert_eq!(action_for_key(KEY_TAKE, None, None, 0), Some(HardwareAction::Take));
        assert_eq!(action_for_key(20, None, None, 16), None);
    }

    #[test]
    fn match_count_caps_at_twelve_slots() {
        let heat = vec![10u8; 16];
        let keys = render_deck_grid(None, None, &heat, &labels(16));
        assert_eq!(keys.len(), DECK_KEY_COUNT);
        assert_eq!(keys[11].label, "Match 12");
        assert_eq!(keys[KEY_TAKE].label, "TAKE");
        assert_eq!(keys[0].action, Some(HardwareAction::PreviewMatch { index: 0 }));
    }

    #[test]
    fn debouncer_blocks_double_cuts_per_key() {
        let mut debouncer = Debouncer::default();
        assert_eq!(debouncer.min_interval_ms, 120);
        assert!(debouncer.should_fire(KEY_TAKE, 1_000));
        assert!(!debouncer.should_fire(KEY_TAKE, 1_050));
        assert!(!debouncer.should_fire(KEY_TAKE, 1_119));
        assert!(debouncer.should_fire(KEY_TAKE, 1_120));
        assert_eq!(debouncer.last_fired_ms(KEY_TAKE), Some(1_120));

        // Other keys are independent.
        assert!(debouncer.should_fire(KEY_REPLAY, 1_050));
        assert!(!debouncer.should_fire(KEY_REPLAY, 1_100));
        assert!(debouncer.should_fire(KEY_REPLAY, 1_170));
        assert_eq!(debouncer.last_fired_ms(99), None);
    }

    #[test]
    fn hardware_action_json_is_tagged() {
        assert_eq!(
            serde_json::to_string(&HardwareAction::Take).unwrap(),
            "{\"type\":\"take\"}"
        );
        assert_eq!(
            serde_json::to_string(&HardwareAction::PreviewMatch { index: 2 }).unwrap(),
            "{\"type\":\"preview_match\",\"index\":2}"
        );
        assert_eq!(
            serde_json::to_string(&HardwareAction::Soundboard { pad_id: "horn".into() }).unwrap(),
            "{\"type\":\"soundboard\",\"pad_id\":\"horn\"}"
        );
        let parsed: HardwareAction =
            serde_json::from_str("{\"type\":\"panic_toggle\"}").unwrap();
        assert_eq!(parsed, HardwareAction::PanicToggle);
    }

    #[test]
    fn labels_default_when_missing_or_blank() {
        let keys = render_deck_grid(None, None, &[5, 5], &["  ".to_string()]);
        assert_eq!(keys[0].label, "MATCH 1");
        assert_eq!(keys[1].label, "MATCH 2");
    }
}
