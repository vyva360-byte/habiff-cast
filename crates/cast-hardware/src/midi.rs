//! MIDI message parsing and binding map.
//!
//! Pure logic shared by the Windows `midir` listener and unit tests.

use serde::{Deserialize, Serialize};

use crate::tally::HardwareAction;

/// Kind of MIDI control bound to an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiKind {
    Note,
    ControlChange,
}

/// Decoded MIDI event from a channel voice message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEventKind {
    NoteOn { note: u8, velocity: u8 },
    NoteOff { note: u8, velocity: u8 },
    ControlChange { controller: u8, value: u8 },
}

/// A parsed MIDI channel message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    /// MIDI channel 0-15.
    pub channel: u8,
    pub kind: MidiEventKind,
}

/// Parse a 3-byte MIDI channel message. System and realtime bytes return
/// `None`. A Note On with velocity 0 is treated as Note Off.
pub fn parse_midi_message(bytes: &[u8]) -> Option<MidiEvent> {
    if bytes.len() < 3 {
        return None;
    }
    let status = bytes[0];
    if !(0x80..0xF0).contains(&status) {
        return None;
    }
    let channel = status & 0x0F;
    let data1 = bytes[1] & 0x7F;
    let data2 = bytes[2] & 0x7F;
    let kind = match status & 0xF0 {
        0x80 => MidiEventKind::NoteOff {
            note: data1,
            velocity: data2,
        },
        0x90 => {
            if data2 == 0 {
                MidiEventKind::NoteOff {
                    note: data1,
                    velocity: 0,
                }
            } else {
                MidiEventKind::NoteOn {
                    note: data1,
                    velocity: data2,
                }
            }
        }
        0xB0 => MidiEventKind::ControlChange {
            controller: data1,
            value: data2,
        },
        _ => return None,
    };
    Some(MidiEvent { channel, kind })
}

/// A binding from a physical control to a broadcast action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiBinding {
    /// MIDI channel 0-15.
    pub controller: u8,
    pub kind: MidiKind,
    /// Note number or CC number.
    pub number: u8,
    pub action: HardwareAction,
}

impl MidiBinding {
    pub fn new(controller: u8, kind: MidiKind, number: u8, action: HardwareAction) -> Self {
        Self {
            controller,
            kind,
            number,
            action,
        }
    }
}

/// Maps MIDI events to actions using a binding table.
#[derive(Debug, Clone, Default)]
pub struct MidiMapper {
    bindings: Vec<MidiBinding>,
}

impl MidiMapper {
    pub fn new(bindings: Vec<MidiBinding>) -> Self {
        Self { bindings }
    }

    pub fn bindings(&self) -> &[MidiBinding] {
        &self.bindings
    }

    pub fn add_binding(&mut self, binding: MidiBinding) {
        self.bindings.push(binding);
    }

    /// Return the bound action for an event. Note Off and zero-velocity
    /// messages never trigger. Control Change values pass through (faders
    /// trigger on every move so the consumer can scale values).
    pub fn map(&self, event: &MidiEvent) -> Option<HardwareAction> {
        let (kind, number) = match event.kind {
            MidiEventKind::NoteOn { note, velocity } if velocity > 0 => (MidiKind::Note, note),
            MidiEventKind::NoteOff { .. } => return None,
            MidiEventKind::NoteOn { .. } => return None,
            MidiEventKind::ControlChange { controller, .. } => {
                (MidiKind::ControlChange, controller)
            }
        };
        self.bindings
            .iter()
            .find(|b| b.controller == event.channel && b.kind == kind && b.number == number)
            .map(|b| b.action.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_note_on_off_and_control_change() {
        let on = parse_midi_message(&[0x90, 60, 127]).unwrap();
        assert_eq!(on.channel, 0);
        assert_eq!(
            on.kind,
            MidiEventKind::NoteOn {
                note: 60,
                velocity: 127
            }
        );

        let zero_velocity = parse_midi_message(&[0x91, 36, 0]).unwrap();
        assert_eq!(zero_velocity.channel, 1);
        assert_eq!(
            zero_velocity.kind,
            MidiEventKind::NoteOff {
                note: 36,
                velocity: 0
            }
        );

        let off = parse_midi_message(&[0x82, 60, 64]).unwrap();
        assert_eq!(off.channel, 2);
        assert_eq!(
            off.kind,
            MidiEventKind::NoteOff {
                note: 60,
                velocity: 64
            }
        );

        let cc = parse_midi_message(&[0xB3, 7, 100]).unwrap();
        assert_eq!(cc.channel, 3);
        assert_eq!(
            cc.kind,
            MidiEventKind::ControlChange {
                controller: 7,
                value: 100
            }
        );
    }

    #[test]
    fn ignores_short_system_and_unsupported_messages() {
        assert_eq!(parse_midi_message(&[]), None);
        assert_eq!(parse_midi_message(&[0x90, 60]), None);
        assert_eq!(parse_midi_message(&[0xF8, 0, 0]), None);
        assert_eq!(parse_midi_message(&[0xF0, 0x7E, 0x7F]), None);
        // Polyphonic aftertouch (0xA0) and pitch bend (0xE0) are not mapped.
        assert_eq!(parse_midi_message(&[0xA0, 60, 1]), None);
        assert_eq!(parse_midi_message(&[0xE0, 0, 64]), None);
    }

    #[test]
    fn mapper_maps_note_and_cc_bindings() {
        let mapper = MidiMapper::new(vec![
            MidiBinding::new(0, MidiKind::Note, 60, HardwareAction::Take),
            MidiBinding::new(0, MidiKind::Note, 61, HardwareAction::PanicToggle),
            MidiBinding::new(0, MidiKind::Note, 62, HardwareAction::ReplayTag),
            MidiBinding::new(
                0,
                MidiKind::ControlChange,
                7,
                HardwareAction::Soundboard {
                    pad_id: "horn".into(),
                },
            ),
        ]);
        assert_eq!(mapper.bindings().len(), 4);

        let take = parse_midi_message(&[0x90, 60, 100]).unwrap();
        assert_eq!(mapper.map(&take), Some(HardwareAction::Take));

        let panic = parse_midi_message(&[0x90, 61, 1]).unwrap();
        assert_eq!(mapper.map(&panic), Some(HardwareAction::PanicToggle));

        // Note Off does not trigger.
        let note_off = parse_midi_message(&[0x80, 60, 0]).unwrap();
        assert_eq!(mapper.map(&note_off), None);

        // CC 7 maps on any value, including 0.
        let cc = parse_midi_message(&[0xB0, 7, 0]).unwrap();
        assert_eq!(
            mapper.map(&cc),
            Some(HardwareAction::Soundboard {
                pad_id: "horn".into()
            })
        );
    }

    #[test]
    fn mapper_respects_channel_and_unbound_controls() {
        let mut mapper = MidiMapper::default();
        mapper.add_binding(MidiBinding::new(
            2,
            MidiKind::Note,
            40,
            HardwareAction::PreviewMatch { index: 4 },
        ));

        let wrong_channel = parse_midi_message(&[0x90, 40, 99]).unwrap();
        assert_eq!(mapper.map(&wrong_channel), None);

        let right_channel = parse_midi_message(&[0x92, 40, 99]).unwrap();
        assert_eq!(
            mapper.map(&right_channel),
            Some(HardwareAction::PreviewMatch { index: 4 })
        );

        let unbound = parse_midi_message(&[0x92, 41, 99]).unwrap();
        assert_eq!(mapper.map(&unbound), None);
    }

    #[test]
    fn bindings_round_trip_through_json() {
        let binding = MidiBinding::new(1, MidiKind::ControlChange, 20, HardwareAction::MuteMaster);
        let json = serde_json::to_string(&binding).unwrap();
        assert!(json.contains("\"control_change\""));
        assert!(json.contains("\"mute_master\""));
        let back: MidiBinding = serde_json::from_str(&json).unwrap();
        assert_eq!(back, binding);
    }
}
