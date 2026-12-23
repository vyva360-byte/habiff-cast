//! Windows-only MIDI listener built on `midir`.
//!
//! Raw messages are parsed and mapped by the cross-platform [`crate::midi`]
//! helpers, so the listener only forwards bytes to the caller.

use midir::{Ignore, MidiInput, MidiInputConnection};

use crate::error::HardwareError;

/// List available MIDI input port names.
pub fn list_midi_ports() -> Result<Vec<String>, HardwareError> {
    let input = MidiInput::new("Habiff Cast MIDI")
        .map_err(|e| HardwareError::Device(e.to_string()))?;
    let ports = input.ports();
    let names = ports
        .iter()
        .filter_map(|port| input.port_name(port).ok())
        .filter(|name| !name.is_empty())
        .collect();
    Ok(names)
}

/// Open a MIDI input port and call `on_message` for every incoming message.
/// Keep the returned connection alive for as long as the listener is needed.
pub fn start_midi_listener<F>(
    port_name: &str,
    mut on_message: F,
) -> Result<MidiInputConnection<()>, HardwareError>
where
    F: FnMut(&[u8]) + Send + 'static,
{
    let mut input = MidiInput::new("Habiff Cast MIDI")
        .map_err(|e| HardwareError::Device(e.to_string()))?;
    input.ignore(Ignore::None);
    let ports = input.ports();
    let port = ports
        .iter()
        .find(|port| {
            input
                .port_name(port)
                .map(|name| name == port_name)
                .unwrap_or(false)
        })
        .ok_or_else(|| HardwareError::Device(format!("MIDI port not found: {port_name}")))?;
    input
        .connect(
            port,
            "habiff-cast-midi-read",
            move |_timestamp, message, _| on_message(message),
            (),
        )
        .map_err(|e| HardwareError::Device(e.to_string()))
}
