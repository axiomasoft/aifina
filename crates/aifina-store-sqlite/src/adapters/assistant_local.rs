//! Verify signed local hardware shares against the activated organization before inference.
use super::hitl::{denied, invalid};
use aifina_core::ProblemDetails;
use aifina_licensing::{
    ClockAnchorCheckInput, HwTraitKind, TrustedKeyRing,
    assistant_admission::{
        AssistantEvidence, AssistantOperation, AssistantProvider, AssistantRoute, admit_assistant,
    },
};
use aifina_tax::ports::TaxStorePort;
use std::collections::BTreeMap;

/// Organization-bound license state loaded from the tenant database.
pub struct LocalLicense(BTreeMap<String, String>);
impl LocalLicense {
    pub(super) async fn load(
        db: &mut impl TaxStorePort,
        org: &str,
    ) -> Result<Self, ProblemDetails> {
        let row=db.rows("SELECT b.account_id,s.signed_envelope_jcs AS license,s.payload_sha256 AS hash,CAST(s.last_accepted_envelope_seq AS TEXT) AS seq,CAST(c.hwm_epoch_secs AS TEXT) AS hwm FROM lic_org_scope_binding b JOIN lic_scope_state s ON b.scope_key=s.scope_key JOIN lic_clock_anchor c ON c.scope_key=s.scope_key JOIN lic_state l ON l.id=s.lic_state_id WHERE b.org_id=$1 AND NOT b.over_quota_demoted AND NOT s.tamper_detected AND NOT c.tamper_detected AND NOT l.tamper_detected AND c.envelope_seq=s.last_accepted_envelope_seq AND l.envelope_seq=c.envelope_seq AND l.payload_sha256=s.payload_sha256 AND l.signed_envelope_jcs=s.signed_envelope_jcs AND l.verification_state<>'UNVERIFIED_LOCKED' AND s.plane_a_state<>'ENVELOPE_CONFLICT_QUARANTINE'",vec![org.into()]).await?.pop().ok_or_else(denied)?;
        Ok(Self(row))
    }
    /// Check hardware quorum and authenticate the installed retrieval shard with its locked key.
    pub fn verify(
        &self,
        ring: &TrustedKeyRing,
        instance: Option<&str>,
        traits: Option<&BTreeMap<HwTraitKind, String>>,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        #[derive(serde::Deserialize)]
        struct Bundle {
            shares: Vec<aifina_licensing::ShamirShare>,
            signature: String,
            pack_sha256: String,
            nonce: String,
            shard: String,
        }
        let bytes = zeroize::Zeroizing::new(
            std::fs::read(std::env::var_os("AIFINA_LOCAL_AI_BUNDLE").ok_or_else(denied)?)
                .map_err(invalid)?,
        );
        let b: Bundle = serde_json::from_slice(&bytes).map_err(invalid)?;
        let sig = ed25519_dalek::Signature::from_slice(&hex::decode(b.signature).map_err(invalid)?)
            .map_err(invalid)?;
        let r = &self.0;
        let evidence = AssistantEvidence {
            account_id: &r["account_id"],
            instance_id: instance,
            stored_seq: r["seq"].parse().map_err(invalid)?,
            stored_payload_sha256: Some(&r["hash"]),
            quarantined: false,
            over_quota: false,
            paid_periods_closed: false,
            clock: ClockAnchorCheckInput {
                os_now_epoch_secs: now,
                stored_hwm_epoch_secs: r["hwm"].parse().map_err(invalid)?,
                signed_receipt_utc_secs: None,
                journal_max_posted_secs: None,
                lic_state_updated_secs: None,
                envelope_clock_anchor_secs: None,
                monotonic_timer_sample: None,
                persisted_tamper_detected: false,
            },
            traits: traits.ok_or_else(denied)?,
            air_gapped: true,
            breaker_open: false,
        };
        let op = AssistantOperation {
            class: aifina_licensing::OperationLicenseClass::ReadOrExport,
            period: None,
            open_close_run: false,
            package_published_at_secs: None,
            active_tks_orgs: 0,
        };
        let (_, route) = admit_assistant(
            &r["license"],
            ring,
            &evidence,
            &op,
            AssistantProvider::Local(&b.shares, &sig),
        )?;
        let AssistantRoute::Local(secret) = route else {
            return Err(denied());
        };
        use hex::FromHex;
        let digest = <[u8; 32]>::from_hex(b.pack_sha256).map_err(invalid)?;
        let nonce = <[u8; 24]>::from_hex(b.nonce).map_err(invalid)?;
        let shard = hex::decode(b.shard).map_err(invalid)?;
        if shard.len() != 4096 + 16 {
            return Err(denied());
        }
        #[cfg(target_os = "linux")]
        return aifina_crypto_gost::mlock_rag_dek::RagDek::derive(&secret, &digest)
            .and_then(|k| k.with_shard(&nonce, &digest, &shard, |_| ()))
            .map_err(|_| denied());
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (secret, digest, nonce);
            Err(denied())
        }
    }
}
