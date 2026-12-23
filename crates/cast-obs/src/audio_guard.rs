//! Global Host Audio Bus guard.
//!
//! Host microphone inputs (VDO.Ninja feeds) and the soundboard bus must stay
//! live across scene changes. They are never allowed to be bound to volatile
//! game/desktop capture sources.

use crate::controller::ObsConfig;
use crate::error::ObsError;
use crate::transport::ObsTransport;

/// Validates that the global audio inputs are present, unmuted, and separate
/// from volatile capture sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalAudioGuard {
    pub global_audio_inputs: Vec<String>,
    pub volatile_sources: Vec<String>,
}

impl GlobalAudioGuard {
    pub fn from_config(config: &ObsConfig) -> Self {
        Self {
            global_audio_inputs: config.global_audio_inputs.clone(),
            volatile_sources: config.volatile_sources.clone(),
        }
    }

    /// Static configuration check: non-empty global bus and no overlap with
    /// volatile sources.
    pub fn validate_config(&self) -> Result<(), ObsError> {
        if self.global_audio_inputs.is_empty() {
            return Err(ObsError::AudioGuardViolation(
                "no global audio inputs are configured".to_string(),
            ));
        }
        for global in &self.global_audio_inputs {
            if global.trim().is_empty() {
                return Err(ObsError::AudioGuardViolation(
                    "global audio input name must not be empty".to_string(),
                ));
            }
            if self
                .volatile_sources
                .iter()
                .any(|volatile| volatile == global)
            {
                return Err(ObsError::AudioGuardViolation(format!(
                    "input `{global}` is configured both as a global audio bus and as a volatile capture source"
                )));
            }
        }
        Ok(())
    }

    /// Live check against OBS: every global audio input exists and is unmuted.
    pub async fn verify<T: ObsTransport + ?Sized>(
        &self,
        transport: &mut T,
    ) -> Result<(), ObsError> {
        self.validate_config()?;
        let inputs = transport.list_inputs().await?;
        for global in &self.global_audio_inputs {
            if !inputs.iter().any(|input| input == global) {
                return Err(ObsError::AudioGuardViolation(format!(
                    "global audio input `{global}` is missing from OBS"
                )));
            }
            if transport.input_muted(global).await? {
                return Err(ObsError::AudioGuardViolation(format!(
                    "global audio input `{global}` is muted"
                )));
            }
        }
        Ok(())
    }
}
