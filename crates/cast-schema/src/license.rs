//! Offline-verifiable Ed25519 license tokens.
//!
//! Token format: `HC1.<base64url(payload_json)>.<base64url(signature)>`
//! Signature is Ed25519 over the ASCII bytes `HC1.<base64url(payload_json)>`.
//!
//! Pro / Studio / Network users never get locked out mid-tournament: the
//! desktop verifies the token locally with the embedded public key and keeps
//! working offline for the whole `offline_grace_days` window after the paid
//! period ends.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const TOKEN_PREFIX: &str = "HC1";
pub const DEFAULT_OFFLINE_GRACE_DAYS: u16 = 14;
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Commercial tiers. `Community` is the free open-core tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LicenseTier {
    Community,
    CasterPro,
    LeagueStudio,
    BroadcastNetwork,
    TournamentPass,
}

/// Hard limits attached to a tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TierLimits {
    pub seat_limit: u16,
    pub max_matches: u8,
    pub max_hosts: u16,
    pub r2_quota_gb: u32,
    pub watermark: bool,
}

impl LicenseTier {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseTier::Community => "community",
            LicenseTier::CasterPro => "caster_pro",
            LicenseTier::LeagueStudio => "league_studio",
            LicenseTier::BroadcastNetwork => "broadcast_network",
            LicenseTier::TournamentPass => "tournament_pass",
        }
    }

    pub fn parse(value: &str) -> Option<LicenseTier> {
        match value.trim().to_ascii_lowercase().as_str() {
            "community" => Some(LicenseTier::Community),
            "caster_pro" | "caster-pro" | "pro" => Some(LicenseTier::CasterPro),
            "league_studio" | "league-studio" | "studio" => Some(LicenseTier::LeagueStudio),
            "broadcast_network" | "broadcast-network" | "network" => {
                Some(LicenseTier::BroadcastNetwork)
            }
            "tournament_pass" | "tournament-pass" | "pass" => Some(LicenseTier::TournamentPass),
            _ => None,
        }
    }

    pub fn limits(self) -> TierLimits {
        match self {
            LicenseTier::Community => TierLimits {
                seat_limit: 1,
                max_matches: 1,
                max_hosts: 2,
                r2_quota_gb: 0,
                watermark: true,
            },
            LicenseTier::CasterPro => TierLimits {
                seat_limit: 1,
                max_matches: 4,
                max_hosts: 4,
                r2_quota_gb: 50,
                watermark: false,
            },
            LicenseTier::LeagueStudio => TierLimits {
                seat_limit: 5,
                max_matches: 16,
                max_hosts: 12,
                r2_quota_gb: 250,
                watermark: false,
            },
            LicenseTier::BroadcastNetwork => TierLimits {
                seat_limit: 25,
                max_matches: 16,
                max_hosts: 64,
                r2_quota_gb: 1024,
                watermark: false,
            },
            LicenseTier::TournamentPass => TierLimits {
                seat_limit: 3,
                max_matches: 4,
                max_hosts: 6,
                r2_quota_gb: 25,
                watermark: false,
            },
        }
    }

    pub fn default_features(self) -> Vec<String> {
        let base: &[&str] = match self {
            LicenseTier::Community => &[],
            LicenseTier::CasterPro => &["theme_studio", "event_replays", "sundial"],
            LicenseTier::LeagueStudio => &[
                "theme_studio",
                "event_replays",
                "sundial",
                "redzone",
                "multi_producer",
                "sponsor_rotation",
                "discord_bot",
                "stats_export",
            ],
            LicenseTier::BroadcastNetwork => &[
                "theme_studio",
                "event_replays",
                "sundial",
                "redzone",
                "multi_producer",
                "sponsor_rotation",
                "discord_bot",
                "stats_export",
                "white_label",
                "custom_adapter",
            ],
            LicenseTier::TournamentPass => &["theme_studio", "event_replays", "sundial"],
        };
        base.iter().map(|s| s.to_string()).collect()
    }
}

fn default_grace_days() -> u16 {
    DEFAULT_OFFLINE_GRACE_DAYS
}

/// Claims embedded in a signed license token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LicenseClaims {
    pub license_id: String,
    /// Billing subject, for example the Stripe customer id.
    pub sub: String,
    pub tier: LicenseTier,
    pub seat_limit: u16,
    pub max_matches: u8,
    pub max_hosts: u16,
    pub r2_quota_gb: u32,
    pub watermark: bool,
    /// Unix seconds when the token was issued.
    pub issued_at: i64,
    /// Unix seconds when the paid period ends.
    pub period_end: i64,
    /// Days the license stays valid offline after `period_end`.
    #[serde(default = "default_grace_days")]
    pub offline_grace_days: u16,
    #[serde(default)]
    pub features: Vec<String>,
}

impl LicenseClaims {
    /// Build claims with the tier's default limits and features.
    pub fn for_tier(
        license_id: impl Into<String>,
        sub: impl Into<String>,
        tier: LicenseTier,
        issued_at: i64,
        period_end: i64,
    ) -> Self {
        let limits = tier.limits();
        Self {
            license_id: license_id.into(),
            sub: sub.into(),
            tier,
            seat_limit: limits.seat_limit,
            max_matches: limits.max_matches,
            max_hosts: limits.max_hosts,
            r2_quota_gb: limits.r2_quota_gb,
            watermark: limits.watermark,
            issued_at,
            period_end,
            offline_grace_days: DEFAULT_OFFLINE_GRACE_DAYS,
            features: tier.default_features(),
        }
    }

    /// Unix seconds when the token finally stops verifying (end of grace).
    pub fn expires_at(&self) -> i64 {
        self.period_end
            .saturating_add(self.offline_grace_days as i64 * SECONDS_PER_DAY)
    }

    /// True while inside the 14-day offline grace window after `period_end`.
    pub fn in_grace(&self, now_unix: i64) -> bool {
        now_unix > self.period_end && now_unix <= self.expires_at()
    }

    pub fn is_expired(&self, now_unix: i64) -> bool {
        now_unix > self.expires_at()
    }

    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
}

/// License verification failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LicenseError {
    #[error("malformed license token")]
    Malformed,
    #[error("unsupported license token version")]
    UnsupportedVersion,
    #[error("invalid license public key")]
    InvalidPublicKey,
    #[error("invalid license signature")]
    InvalidSignature,
    #[error("invalid license payload")]
    InvalidPayload,
    #[error("license expired at {expired_at}")]
    Expired { expired_at: i64 },
}

/// Sign claims with an Ed25519 signing key and return the `HC1.` token.
pub fn sign_claims(claims: &LicenseClaims, signing_key: &SigningKey) -> String {
    let payload = serde_json::to_vec(claims).expect("license claims always serialize");
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
    let signing_input = format!("{TOKEN_PREFIX}.{payload_b64}");
    let signature = signing_key.sign(signing_input.as_bytes());
    format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

/// Verify a token with a hex-encoded Ed25519 public key (64 hex chars).
pub fn verify_license_token(
    token: &str,
    public_key_hex: &str,
    now_unix: i64,
) -> Result<LicenseClaims, LicenseError> {
    let pk_bytes = hex::decode(public_key_hex.trim()).map_err(|_| LicenseError::InvalidPublicKey)?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| LicenseError::InvalidPublicKey)?;
    let verifying_key =
        VerifyingKey::from_bytes(&pk_array).map_err(|_| LicenseError::InvalidPublicKey)?;
    verify_license_token_with_key(token, &verifying_key, now_unix)
}

/// Verify a token with a typed Ed25519 public key.
pub fn verify_license_token_with_key(
    token: &str,
    verifying_key: &VerifyingKey,
    now_unix: i64,
) -> Result<LicenseClaims, LicenseError> {
    let mut parts = token.trim().split('.');
    let prefix = parts.next().ok_or(LicenseError::Malformed)?;
    if prefix != TOKEN_PREFIX {
        return Err(LicenseError::UnsupportedVersion);
    }
    let payload_b64 = parts.next().ok_or(LicenseError::Malformed)?;
    let signature_b64 = parts.next().ok_or(LicenseError::Malformed)?;
    if parts.next().is_some() || payload_b64.is_empty() || signature_b64.is_empty() {
        return Err(LicenseError::Malformed);
    }

    let signature_bytes = URL_SAFE_NO_PAD
        .decode(signature_b64)
        .map_err(|_| LicenseError::Malformed)?;
    let signature = Signature::from_slice(&signature_bytes).map_err(|_| LicenseError::Malformed)?;

    let signing_input = format!("{TOKEN_PREFIX}.{payload_b64}");
    verifying_key
        .verify_strict(signing_input.as_bytes(), &signature)
        .map_err(|_| LicenseError::InvalidSignature)?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| LicenseError::Malformed)?;
    let claims: LicenseClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| LicenseError::InvalidPayload)?;

    if claims.is_expired(now_unix) {
        return Err(LicenseError::Expired {
            expired_at: claims.expires_at(),
        });
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(seed_byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed_byte; 32])
    }

    fn sample_claims(issued_at: i64, period_end: i64) -> LicenseClaims {
        LicenseClaims::for_tier(
            "lic_01TEST",
            "cus_TEST",
            LicenseTier::CasterPro,
            issued_at,
            period_end,
        )
    }

    #[test]
    fn valid_token_verifies() {
        let key = test_key(7);
        let pk_hex = hex::encode(key.verifying_key().to_bytes());
        let claims = sample_claims(1_000, 2_000_000);
        let token = sign_claims(&claims, &key);
        assert!(token.starts_with("HC1."));
        assert_eq!(token.split('.').count(), 3);

        let verified = verify_license_token(&token, &pk_hex, 1_500_000).unwrap();
        assert_eq!(verified, claims);
        assert_eq!(verified.tier, LicenseTier::CasterPro);
        assert!(!verified.watermark);
        assert!(verified.has_feature("theme_studio"));
        assert_eq!(verified.r2_quota_gb, 50);
    }

    #[test]
    fn offline_grace_window_is_fourteen_days() {
        let key = test_key(8);
        let pk_hex = hex::encode(key.verifying_key().to_bytes());
        let period_end = 10_000_000;
        let claims = sample_claims(period_end - 2_592_000, period_end);
        let token = sign_claims(&claims, &key);

        // During the paid period.
        assert!(verify_license_token(&token, &pk_hex, period_end - 1).is_ok());
        // One second after the period ends: still valid inside grace.
        let grace = verify_license_token(&token, &pk_hex, period_end + 1).unwrap();
        assert!(grace.in_grace(period_end + 1));
        // Exactly at the end of grace: still valid.
        let end = claims.expires_at();
        assert_eq!(end, period_end + 14 * SECONDS_PER_DAY);
        assert!(verify_license_token(&token, &pk_hex, end).is_ok());
        // One second later: expired.
        assert_eq!(
            verify_license_token(&token, &pk_hex, end + 1),
            Err(LicenseError::Expired { expired_at: end })
        );
    }

    #[test]
    fn tampered_payload_is_rejected() {
        let key = test_key(9);
        let pk_hex = hex::encode(key.verifying_key().to_bytes());
        let claims = sample_claims(1_000, 5_000_000);
        let token = sign_claims(&claims, &key);

        let mut parts: Vec<&str> = token.split('.').collect();
        let mut forged = claims.clone();
        forged.tier = LicenseTier::BroadcastNetwork;
        forged.watermark = false;
        forged.r2_quota_gb = 1024;
        let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
        parts[1] = &forged_payload;
        let forged_token = parts.join(".");
        assert_eq!(
            verify_license_token(&forged_token, &pk_hex, 2_000),
            Err(LicenseError::InvalidSignature)
        );
    }

    #[test]
    fn tampered_signature_is_rejected() {
        let key = test_key(10);
        let pk_hex = hex::encode(key.verifying_key().to_bytes());
        let claims = sample_claims(1_000, 5_000_000);
        let token = sign_claims(&claims, &key);
        let mut chars: Vec<char> = token.chars().collect();
        let last = chars.len() - 1;
        chars[last] = if chars[last] == 'A' { 'B' } else { 'A' };
        let tampered: String = chars.into_iter().collect();
        assert_eq!(
            verify_license_token(&tampered, &pk_hex, 2_000),
            Err(LicenseError::InvalidSignature)
        );
    }

    #[test]
    fn wrong_key_is_rejected() {
        let signer = test_key(11);
        let other = test_key(12);
        let other_hex = hex::encode(other.verifying_key().to_bytes());
        let token = sign_claims(&sample_claims(1_000, 5_000_000), &signer);
        assert_eq!(
            verify_license_token(&token, &other_hex, 2_000),
            Err(LicenseError::InvalidSignature)
        );
    }

    #[test]
    fn malformed_and_unsupported_tokens_are_rejected() {
        let key = test_key(13);
        let pk_hex = hex::encode(key.verifying_key().to_bytes());
        assert_eq!(
            verify_license_token("not-a-token", &pk_hex, 0),
            Err(LicenseError::UnsupportedVersion)
        );
        assert_eq!(
            verify_license_token("HC1.onlypayload", &pk_hex, 0),
            Err(LicenseError::Malformed)
        );
        assert_eq!(
            verify_license_token("HC1.a.b.c", &pk_hex, 0),
            Err(LicenseError::Malformed)
        );
        assert_eq!(
            verify_license_token("HC2.a.b", &pk_hex, 0),
            Err(LicenseError::UnsupportedVersion)
        );
        assert_eq!(
            verify_license_token("HC1.a.b", "zz", 0),
            Err(LicenseError::InvalidPublicKey)
        );
    }

    #[test]
    fn tier_limits_match_pricing_plan() {
        let pro = LicenseTier::CasterPro.limits();
        assert_eq!(pro.max_matches, 4);
        assert_eq!(pro.r2_quota_gb, 50);
        let studio = LicenseTier::LeagueStudio.limits();
        assert_eq!(studio.max_matches, 16);
        assert_eq!(studio.max_hosts, 12);
        assert_eq!(studio.r2_quota_gb, 250);
        let network = LicenseTier::BroadcastNetwork.limits();
        assert_eq!(network.r2_quota_gb, 1024);
        assert!(!network.watermark);
        let community = LicenseTier::Community.limits();
        assert!(community.watermark);
        assert_eq!(community.max_matches, 1);
        assert_eq!(community.max_hosts, 2);
        let pass = LicenseTier::TournamentPass.limits();
        assert_eq!(pass.max_matches, 4);
    }

    #[test]
    fn tier_round_trips_through_strings() {
        for tier in [
            LicenseTier::Community,
            LicenseTier::CasterPro,
            LicenseTier::LeagueStudio,
            LicenseTier::BroadcastNetwork,
            LicenseTier::TournamentPass,
        ] {
            assert_eq!(LicenseTier::parse(tier.as_str()), Some(tier));
            let json = serde_json::to_string(&tier).unwrap();
            assert_eq!(json, format!("\"{}\"", tier.as_str()));
        }
        assert_eq!(LicenseTier::parse("unknown"), None);
    }

    /// Cross-language reference vector. The TypeScript billing-api tests must
    /// produce and verify this exact token for seed [7u8; 32] (Ed25519 is
    /// deterministic), proving Rust and TypeScript share one license format.
    #[test]
    fn rust_reference_vector_matches_billing_fixture() {
        let key = test_key(7);
        assert_eq!(
            hex::encode(key.verifying_key().to_bytes()),
            "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
        );
        let claims = LicenseClaims::for_tier(
            "lic_01TEST",
            "cus_TEST",
            LicenseTier::CasterPro,
            1_000,
            2_000_000,
        );
        assert_eq!(
            sign_claims(&claims, &key),
            "HC1.eyJsaWNlbnNlX2lkIjoibGljXzAxVEVTVCIsInN1YiI6ImN1c19URVNUIiwidGllciI6ImNhc3Rlcl9wcm8iLCJzZWF0X2xpbWl0IjoxLCJtYXhfbWF0Y2hlcyI6NCwibWF4X2hvc3RzIjo0LCJyMl9xdW90YV9nYiI6NTAsIndhdGVybWFyayI6ZmFsc2UsImlzc3VlZF9hdCI6MTAwMCwicGVyaW9kX2VuZCI6MjAwMDAwMCwib2ZmbGluZV9ncmFjZV9kYXlzIjoxNCwiZmVhdHVyZXMiOlsidGhlbWVfc3R1ZGlvIiwiZXZlbnRfcmVwbGF5cyIsInN1bmRpYWwiXX0.ukO4cSPYAQ8K3P4DTXzga-UQpqPv2OvKm_fVGK7VdUB8LlXbV_O2uh_bsmURsL0-iZOV865yJJa4NQZ0Jzm5DQ"
        );
    }
}
