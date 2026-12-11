//! CRPT/RNPT trade traceability gateway: organization shipping profiles,
//! authority confirmations, and report classification.

use std::collections::{BTreeMap, BTreeSet};

use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_config_trade::{gs1::parse_kiz, marking::Channel};
use aifina_core::*;
use aifina_pack_ru_connector::tks::approval::forbidden;
use aifina_pack_ru_wasm::rnpt_tax_router::route;
use aifina_ports::HumanActorProof;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::invalid;

type Result<T> = std::result::Result<T, ProblemDetails>;

/// Variant policy in the organization's traceability catalog.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Sku {
    /// Each unit is tracked by GS1 identity.
    pub marked: bool,
    /// Receipt must establish a customs batch.
    pub customs: bool,
    /// Effective fulfilment profile.
    pub channel: Option<String>,
}

impl Sku {
    /// Translate the organization's marketplace service into its shipping rules.
    pub fn channel(&self) -> Result<Channel> {
        match self.channel.as_deref() {
            Some("FBO") => Ok(Channel::Fbo),
            Some("OZON_FBS" | "OZON_REAL_FBS") => Ok(Channel::OzonFbs),
            Some("WB_FBS") => Ok(Channel::WbFbs),
            Some("YANDEX_FBS" | "YANDEX_DBS") => Ok(Channel::YandexSellerFulfilled),
            _ => Err(invalid("missing or unknown shipping profile")),
        }
    }
}

/// Organization configuration under the traceability settings key.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Profile {
    /// Policy indexed by item variant.
    pub skus: BTreeMap<PrefixedUlid, Sku>,
    /// Effective-from dates and the corresponding pack VAT classification.
    pub tax_profiles: BTreeMap<BusinessDate, String>,
    /// Statutory and management inventory account codes by role.
    pub accounts: BTreeMap<String, [String; 2]>,
    /// Jurisdiction calendar selected for shipment deadlines.
    pub calendar_id: Option<PrefixedUlid>,
    /// Authority verification keys by event kind, hex-encoded Ed25519 public keys.
    pub confirmation_keys: BTreeMap<String, String>,
}

impl Profile {
    /// Decode the optional organization shipping settings.
    pub fn from_settings(raw: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Settings {
            #[serde(default)]
            traceability: Profile,
        }
        let settings: Settings = serde_json::from_str(raw).map_err(invalid)?;
        Ok(settings.traceability)
    }

    /// Configured source and destination accounts for agent custody.
    pub fn transfer_roles(&self) -> Result<[&[String; 2]; 2]> {
        let missing = || invalid("missing agent transfer account role");
        Ok([
            self.accounts.get("agentInventory").ok_or_else(missing)?,
            self.accounts.get("goodsInventory").ok_or_else(missing)?,
        ])
    }

    /// Check the signature over the exact operation, tenant and shipment facts.
    pub fn confirm<T: Serialize>(
        &self,
        org: &OrgId,
        kind: &str,
        facts: &T,
        signature: Option<&str>,
    ) -> Result<()> {
        let key = self.confirmation_keys.get(kind).ok_or_else(forbidden)?;
        let mut bytes = [0; 32];
        hex::decode_to_slice(key, &mut bytes).map_err(|_| forbidden())?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| forbidden())?;
        let sig = hex::decode(signature.ok_or_else(forbidden)?).map_err(|_| forbidden())?;
        let sig = Signature::from_slice(&sig).map_err(|_| forbidden())?;
        let bytes = canonicalize_jcs_bytes(&(org, kind, facts)).map_err(invalid)?;
        key.verify_strict(&bytes, &sig).map_err(|_| forbidden())
    }
}

/// Identity carried by UPD and read projections, without verification fields.
pub fn identity(scan: &str) -> Result<String> {
    let (aifina_config_trade::gs1::Sgtin { gtin, serial }, _) =
        parse_kiz(scan).ok_or_else(|| invalid("invalid GS1 unit"))?;
    Ok(format!("01{gtin}21{serial}"))
}

/// Shipment evidence supplied beside the existing stock payload.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Evidence {
    /// Posted primary source line.
    pub line_id: Option<PrefixedUlid>,
    /// Fiscal document for an approved stocktake.
    pub document_id: Option<DocumentId>,
    /// Exact scans for the affected units.
    pub scans: Vec<String>,
    /// Optional SSCC at receipt.
    pub sscc: Option<String>,
    /// Customs identity supplied on receipt.
    pub batch: Option<Batch>,
    /// Domestic purchase or intra-union import.
    pub import: bool,
    /// Source seller task on physical issue.
    pub task_id: Option<PrefixedUlid>,
    /// Authority signature for the specific transfer, sale or withdrawal.
    pub confirmation: Option<String>,
}

/// Imported goods identification at receipt.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    /// Customs declaration and item number.
    pub rnpt: String,
    /// Ten-digit commodity code.
    pub commodity_code: String,
    /// Three-digit country of origin.
    pub origin: String,
}

/// Report one actual share under the dated tax profile.
pub fn destination(
    profile: &Profile,
    date: BusinessDate,
    key: &str,
    import: bool,
    batch: &Batch,
    cost: Money,
) -> Result<(&'static str, &'static str)> {
    let mut profiles = profile.tax_profiles.range(..=date);
    let (_, profile) = profiles
        .next_back()
        .ok_or_else(|| invalid("no effective tax profile"))?;
    let (operation, ground) = match key {
        "inventory.receive" if import => ("EAEU_IMPORT", None),
        "inventory.receive" => ("PURCHASE_WITH_VAT", None),
        "inventory.issue" => ("TAXABLE_SALE", None),
        "inventory.transfer" => ("NON_TAXABLE_TRANSFER", None),
        aifina_config_trade::stocktake::APPROVE => ("WRITE_OFF", Some("SHORTAGE")),
        _ => return Err(invalid("unknown fiscal operation")),
    };
    let snapshot = serde_json::json!({
        "rnpt": batch.rnpt,
        "origin": batch.origin,
        "commodity_code": batch.commodity_code,
        "profile": profile,
        "operation": operation,
        "ground": ground,
        "ex_vat": cost
    });
    let raw = canonicalize_jcs_string(&snapshot).map_err(invalid)?;
    let dest = route(&raw).map_err(|_| invalid("invalid fiscal traceability facts"))?;
    Ok((operation, dest.code()))
}

/// Committed withdrawal task used for subsequent legal dispatch and authority receipt.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawalTask {
    /// Durable task identity.
    pub id: PrefixedUlid,
    /// Owner of the task.
    pub org: OrgId,
    /// Bound shipment document and line.
    pub document: DocumentId,
    /// Primary line.
    pub line: PrefixedUlid,
    /// Accepted identities, without crypto tails.
    pub units: BTreeSet<String>,
    /// Latest permitted withdrawal.
    pub due: BusinessDate,
    /// Whether physical handoff requires the receipt.
    pub receipt_before_handoff: bool,
}

impl WithdrawalTask {
    /// Verify fresh interactive approval against the committed task at legal egress.
    pub fn authorize(
        &self,
        ctx: &TenantCtx,
        proof: Option<&HumanActorProof>,
        evidence: Option<&TrustedMfaEvidence>,
        now_seconds: i64,
    ) -> Result<()> {
        let digest = jcs_sha256_hex(self).map_err(invalid)?;
        let operation = "inventory.withdrawal.submit";
        if self.org != ctx.org_id
            || ctx.actor_kind != ActorKind::Human
            || !evidence.is_some_and(|e| {
                e.bound_operation.as_deref() == Some(operation)
                    && e.bound_account.as_deref() == Some(&digest)
            })
        {
            return Err(forbidden());
        }
        let binding = OperationProofBinding::from_payload(
            operation,
            &self.org,
            &serde_json::json!({"bankAccount": digest}),
        );
        HumanActorProofVerifier::verify(
            proof,
            evidence,
            &ctx.actor_id,
            &ctx.session_id,
            Some(&binding),
            now_seconds,
        )
    }
}

/// Required scan was absent or did not match the accepted unit.
#[must_use]
pub fn scan_required() -> ProblemDetails {
    let code = "aifina.marking.fbs_kiz_scan_required";
    ProblemDetails::from_code(code, "full accepted unit scan required").with_status(422)
}

/// Match distinct GS1 identities to a warehouse quantity.
pub fn scans(e: &Evidence, qty: i64) -> Result<BTreeMap<String, &str>> {
    let mut scans = BTreeMap::new();
    for scan in &e.scans {
        if scans.insert(identity(scan)?, scan.as_str()).is_some() {
            return Err(invalid("duplicate unit scan"));
        }
    }
    if i128::from(qty).abs() != scans.len() as i128 * i128::from(QtyMicro::SCALE) {
        return Err(invalid("unit count differs from movement"));
    }
    Ok(scans)
}

/// Prorate the unreported ex-VAT balance, exhausting the final FIFO share.
pub fn ex_vat_share(minor: i64, available: i64, qty: i64) -> Result<i64> {
    if qty <= 0 || qty > available {
        return Err(invalid("customs quantity exhausted").with_status(409));
    }
    if qty == available {
        return Ok(minor);
    }
    let ratio = RationalRate::new(qty, available).map_err(invalid)?;
    apply_rational_rate(minor, ratio, RoundingMode::HalfUp).map_err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_gov_ex_vat_share_prorates_and_rejects_exhausted_qty()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        assert_eq!(ex_vat_share(1000, 10, 10)?, 1000);
        assert_eq!(ex_vat_share(1000, 10, 3)?, 300);
        assert!(ex_vat_share(1000, 10, 11).is_err());
        Ok(())
    }
}
