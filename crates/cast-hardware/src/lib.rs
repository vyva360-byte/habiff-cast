//! # cast-hardware
//!
//! Hardware control ecosystem for HABIFF CAST:
//! - Elgato Stream Deck tally grid (`elgato-streamdeck` HID driver on Windows,
//!   [`SimulatedDeck`] for tests and headless rigs).
//! - MIDI note / control-change parsing and mapping (`midir` listener on
//!   Windows, pure parser everywhere).
//! - Bitfocus Companion WebSocket bridge (`start_companion`) that exchanges
//!   tally/heat state and commands over JSON WebSocket messages.
//!
//! Anti-double-cut guard: [`Debouncer`] prevents a key from firing twice
//! inside the debounce window.

pub mod companion;
pub mod deck;
pub mod error;
pub mod midi;
pub mod tally;

#[cfg(target_os = "windows")]
pub mod windows_deck;
#[cfg(target_os = "windows")]
pub mod windows_midi;

pub use companion::{
    parse_client_command, start_companion, ClientCommand, CompanionConfig, CompanionHandle,
    CompanionServerMessage, CompanionState, DEFAULT_COMPANION_ADDR,
};
pub use deck::{DeckDriver, SimulatedDeck};
pub use error::HardwareError;
pub use midi::{
    parse_midi_message, MidiBinding, MidiEvent, MidiEventKind, MidiKind, MidiMapper,
};
pub use tally::{
    action_for_key, is_flash_on, render_deck_grid, Debouncer, DeckKeyState, HardwareAction,
    TallyColor, COLOR_HEAT_ALERT, COLOR_IDLE, COLOR_PREVIEW, COLOR_PROGRAM, DECK_KEY_COUNT,
    DEFAULT_DEBOUNCE_MS, FLASH_PERIOD_MS, HEAT_ALERT_THRESHOLD, KEY_PANIC, KEY_REPLAY, KEY_TAKE,
    MATCH_KEY_SLOTS,
};
