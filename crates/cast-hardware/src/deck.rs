//! Stream Deck driver abstraction and simulated driver.

use crate::error::HardwareError;
use crate::tally::DeckKeyState;

/// Minimal driver contract for a hardware deck.
///
/// The real Elgato HID driver lives in `windows_deck` (Windows only). Tests
/// and headless rigs use [`SimulatedDeck`].
pub trait DeckDriver {
    fn connect() -> Result<Self, HardwareError>
    where
        Self: Sized;
    fn set_keys(&mut self, keys: &[DeckKeyState]) -> Result<(), HardwareError>;
}

/// In-memory deck that records what was last painted.
#[derive(Debug, Default, Clone)]
pub struct SimulatedDeck {
    keys: Vec<DeckKeyState>,
    updates: usize,
}

impl SimulatedDeck {
    pub fn new() -> Self {
        Self::default()
    }

    /// Last painted key states.
    pub fn keys(&self) -> &[DeckKeyState] {
        &self.keys
    }

    /// Number of successful `set_keys` calls.
    pub fn update_count(&self) -> usize {
        self.updates
    }
}

impl DeckDriver for SimulatedDeck {
    fn connect() -> Result<Self, HardwareError> {
        Ok(Self::new())
    }

    fn set_keys(&mut self, keys: &[DeckKeyState]) -> Result<(), HardwareError> {
        if keys.is_empty() {
            return Err(HardwareError::InvalidConfig(
                "deck key state must not be empty".into(),
            ));
        }
        self.keys = keys.to_vec();
        self.updates += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tally::{render_deck_grid, TallyColor, KEY_TAKE};

    #[test]
    fn simulated_deck_records_painted_keys() {
        let mut deck = SimulatedDeck::connect().unwrap();
        assert_eq!(deck.update_count(), 0);
        assert!(deck.keys().is_empty());

        let keys = render_deck_grid(Some(0), Some(1), &[30, 75, 92], &[]);
        deck.set_keys(&keys).unwrap();
        assert_eq!(deck.update_count(), 1);
        assert_eq!(deck.keys().len(), 15);
        assert_eq!(deck.keys()[0].color, TallyColor::Program);
        assert_eq!(deck.keys()[1].color, TallyColor::Preview);
        assert_eq!(deck.keys()[2].color, TallyColor::HeatAlert);
        assert!(deck.keys()[2].flashing);
        assert_eq!(deck.keys()[KEY_TAKE].label, "TAKE");

        // A second paint replaces the snapshot.
        let next = render_deck_grid(Some(1), Some(0), &[30, 75, 92], &[]);
        deck.set_keys(&next).unwrap();
        assert_eq!(deck.update_count(), 2);
        assert_eq!(deck.keys()[0].color, TallyColor::Preview);
        assert_eq!(deck.keys()[1].color, TallyColor::Program);
    }

    #[test]
    fn simulated_deck_rejects_empty_paint() {
        let mut deck = SimulatedDeck::new();
        let err = deck.set_keys(&[]).unwrap_err();
        assert!(matches!(err, HardwareError::InvalidConfig(_)));
        assert_eq!(deck.update_count(), 0);
    }
}
