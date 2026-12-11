//! Session-scoped model boundary for direct, HTTP MCP and native invocations.
use crate::mcp::McpServices;
use aifina_authz::PiiScrubber;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_org::pii_vault::{AadContextParts, PiiEnvelopeCrypto};
use aifina_ports::SubjectKeySlotRef;
use aifina_store_sqlite::adapters::assistant_metering::VaultUpdate;
use serde_json::Value;
use zeroize::Zeroizing;

fn failure(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.assistant.vault_unavailable",
        "Session dictionary authentication failed",
    )
    .with_status(503)
}
pub(crate) struct SessionVault<'a> {
    pii: PiiScrubber,
    key: Zeroizing<[u8; 32]>,
    aad: AadContextParts<'a>,
    previous: Vec<u8>,
}
impl<'a> SessionVault<'a> {
    pub(crate) fn load(
        ctx: &'a TenantCtx,
        host: &McpServices<'_>,
        encrypted: Option<&str>,
    ) -> Result<Self, ProblemDetails> {
        let aad = AadContextParts {
            org_id: ctx.org_id.as_str(),
            subject_id: ctx.session_id.as_str(),
            key_id: "assistant.surrogates",
            schema_version: 1,
        };
        let slot =
            SubjectKeySlotRef::new(aad.org_id, "assistant", aad.subject_id, "pii_surrogates");
        let key = if encrypted.is_some() {
            host.session_keys.get_subject_slot_key(&slot)
        } else {
            host.session_keys.get_or_create_subject_slot_key(&slot)
        }
        .map_err(failure)?;
        let previous = hex::decode(encrypted.unwrap_or("")).map_err(failure)?;
        let pii = if encrypted.is_some() {
            let (nonce, ct) = previous
                .split_at_checked(24)
                .ok_or_else(|| failure("nonce"))?;
            let plain =
                PiiEnvelopeCrypto::decrypt_payload(&key, &aad, nonce, ct).map_err(failure)?;
            PiiScrubber::from_dictionary(
                ctx.session_id.clone(),
                serde_json::from_slice(&plain).map_err(failure)?,
            )?
        } else {
            host.authz
                .with_lock(|s| s.session_scrubber(&ctx.org_id, &ctx.session_id).cloned())?
        };
        Ok(Self {
            pii,
            key,
            aad,
            previous,
        })
    }
    pub(crate) fn restore(&self, v: &mut Value) {
        strings(v, &mut |s| self.pii.restore_tokens(s));
    }
    pub(crate) fn mask(&mut self, v: &mut Value) {
        strings(v, &mut |s| self.pii.scrub_str(s).text);
    }
    pub(crate) fn snapshot(&mut self) -> Result<VaultUpdate, ProblemDetails> {
        let bytes = Zeroizing::new(canonicalize_jcs_bytes(self.pii.dictionary()).map_err(failure)?);
        let (nonce, _, ct) =
            PiiEnvelopeCrypto::encrypt_payload(&self.key, &self.aad, &bytes).map_err(failure)?;
        let sealed = [nonce.as_slice(), &ct].concat();
        let previous = std::mem::replace(&mut self.previous, sealed.clone());
        Ok(VaultUpdate { previous, sealed })
    }
}
fn strings(value: &mut Value, map: &mut impl FnMut(&str) -> String) {
    match value {
        Value::String(s) => *s = map(s),
        Value::Array(values) => values.iter_mut().for_each(|v| strings(v, map)),
        Value::Object(fields) => fields.values_mut().for_each(|v| strings(v, map)),
        _ => (),
    }
}
