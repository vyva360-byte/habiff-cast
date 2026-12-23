//! Windows-only Elgato Stream Deck HID driver (elgato-streamdeck 0.14).
//!
//! Keys are painted with solid tally colors (Program red, Preview green,
//! flashing amber for RedZone heat alerts). Text labels are rendered by the
//! Companion / Director UI; this driver handles the hardware tally lights and
//! exposes a shared device handle for the input reader.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use elgato_streamdeck::{list_devices, new_hidapi, StreamDeck};
use image::{DynamicImage, Rgba, RgbaImage};

use crate::error::HardwareError;
use crate::tally::{is_flash_on, DeckKeyState};

const KEY_IMAGE_SIZE: u32 = 72;

/// List connected Stream Decks as `(kind, serial)` pairs.
pub fn list_stream_decks() -> Result<Vec<(String, String)>, HardwareError> {
    let hidapi = new_hidapi().map_err(|e| HardwareError::Device(e.to_string()))?;
    Ok(list_devices(&hidapi)
        .into_iter()
        .map(|(kind, serial)| (format!("{kind:?}"), serial))
        .collect())
}

/// Build a solid `72x72` tally image. Unlit (flash-off) frames are dimmed.
pub fn tally_image(hex_color: &str, lit: bool) -> DynamicImage {
    let [r, g, b] = parse_hex_rgb(hex_color).unwrap_or([31, 36, 48]);
    let (r, g, b) = if lit {
        (r, g, b)
    } else {
        (r / 4, g / 4, b / 4)
    };
    let image = RgbaImage::from_pixel(KEY_IMAGE_SIZE, KEY_IMAGE_SIZE, Rgba([r, g, b, 255]));
    DynamicImage::ImageRgba8(image)
}

/// Parse `#RRGGBB` into RGB bytes.
pub fn parse_hex_rgb(hex_color: &str) -> Option<[u8; 3]> {
    let hex = hex_color.trim().strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Elgato Stream Deck HID driver for a single connected device.
pub struct StreamDeckHidDriver {
    device: Arc<StreamDeck>,
    kind_name: String,
    serial: String,
    last_keys: Vec<DeckKeyState>,
}

impl StreamDeckHidDriver {
    /// Connect to the first attached Stream Deck and set a comfortable
    /// brightness.
    pub fn connect_first() -> Result<Self, HardwareError> {
        let hidapi = new_hidapi().map_err(|e| HardwareError::Device(e.to_string()))?;
        let (kind, serial) = list_devices(&hidapi)
            .into_iter()
            .next()
            .ok_or_else(|| HardwareError::Device("no Elgato Stream Deck found".into()))?;
        let device = StreamDeck::connect(&hidapi, kind, &serial)
            .map_err(|e| HardwareError::Device(e.to_string()))?;
        let _ = device.set_brightness(80);
        Ok(Self {
            device: Arc::new(device),
            kind_name: format!("{kind:?}"),
            serial,
            last_keys: Vec::new(),
        })
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    pub fn kind_name(&self) -> &str {
        &self.kind_name
    }

    /// Shared device handle used to read button state.
    pub fn device_arc(&self) -> Arc<StreamDeck> {
        self.device.clone()
    }

    /// Flush buffered key images to the device.
    pub fn flush(&self) -> Result<(), HardwareError> {
        self.device
            .flush()
            .map_err(|e| HardwareError::Device(e.to_string()))
    }

    /// Paint tally colors for every key. Flashing keys alternate between the
    /// full color and a dimmed frame on the 500 ms cycle.
    pub fn set_keys(&mut self, keys: &[DeckKeyState]) -> Result<(), HardwareError> {
        let now_ms = current_time_ms();
        for key in keys {
            if key.index >= 32 {
                continue;
            }
            let lit = if key.flashing {
                is_flash_on(now_ms)
            } else {
                true
            };
            let image = tally_image(&key.hex, lit);
            self.device
                .set_button_image(key.index as u8, image)
                .map_err(|e| HardwareError::Device(e.to_string()))?;
        }
        self.last_keys = keys.to_vec();
        Ok(())
    }

    pub fn last_keys(&self) -> &[DeckKeyState] {
        &self.last_keys
    }
}

fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}