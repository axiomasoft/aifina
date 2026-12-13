//! Organization shipping profiles, authority confirmations and report classification.
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_config_trade::{gs1::parse_kiz, marking::Channel};
use aifina_core::*;
use aifina_ports::HumanActorProof;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::{tks::approval::forbidden, upd_503_ukd_502::invalid};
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
    /// Optional volume accounting evidence with exactly one scale.
    pub osu: Option<Volume>,
    /// Nested receipt containers, mutually exclusive with flat scans and SSCC.
    pub packing: Option<Vec<aifina_config_trade::marking::packing::Container>>,
    /// Physical handoff being returned, with scans or identity-only damaged labels.
    pub return_task_id: Option<PrefixedUlid>,
    /// Observed replacement identities when the commission reports a mismatch.
    pub regrade_scans: Option<Vec<String>>,
    /// Customs identity supplied on receipt.
    pub batch: Option<Batch>,
    /// Domestic purchase or intra-union import.
    pub import: bool,
    /// Source seller task on physical issue.
    pub task_id: Option<PrefixedUlid>,
    /// Authority signature for the specific transfer, sale or withdrawal.
    pub confirmation: Option<String>,
}
/// Alternative quantity representations of the same volume accounting line.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Volume {
    /// Warehouse scale.
    QtyMicro(QtyMicro),
    /// Document scale.
    QtyScaled11(QtyScaled11),
}
impl Volume {
    pub(crate) fn matches(&self, qty: QtyMicro) -> bool {
        match self {
            Self::QtyMicro(x) => *x == qty,
            Self::QtyScaled11(x) => {
                x.raw() == i128::from(qty.0) * (QtyScaled11::SCALE / i128::from(QtyMicro::SCALE))
            }
        }
    }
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
    let dest = route_traceability(profile, operation, ground, batch, cost)?;
    Ok((operation, dest))
}

fn digits(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit())
}

/// Classify one validated source share independently of the movement adapter.
pub fn route_traceability(
    profile: &str,
    operation: &str,
    ground: Option<&str>,
    batch: &Batch,
    cost: Money,
) -> Result<&'static str> {
    let mut groups = batch.rnpt.split('/');
    for width in [8, 6, 7] {
        if !groups.next().is_some_and(|s| digits(s, width)) {
            return Err(invalid("invalid RNPT group"));
        }
    }
    if !groups.next().is_some_and(|s| digits(s, 3) || digits(s, 4)) || groups.next().is_some() {
        return Err(invalid("invalid RNPT item number"));
    }
    if !digits(&batch.origin, 3)
        || batch.origin == "643"
        || !digits(&batch.commodity_code, 10)
        || cost.currency != CurrencyCode::RUB
        || cost.minor < 0
    {
        return Err(invalid("invalid fiscal traceability facts"));
    }
    let kind = match profile {
        "OSNO" | "GENERAL_22" | "GENERAL_10" => 0,
        "USN_VAT_5" | "USN_VAT_7" => 1,
        "EXEMPT_145" | "PSN" => 2,
        _ => return Err(invalid("unknown traceability VAT profile")),
    };
    match (operation, ground) {
        ("PURCHASE_WITH_VAT", None) if kind == 0 => Ok("VAT_SECTION_8"),
        ("TAXABLE_SALE", None) if kind != 2 => Ok("VAT_SECTION_9"),
        ("EAEU_IMPORT", None) => Ok("KND_1169008"),
        ("PURCHASE_WITH_VAT" | "TAXABLE_SALE" | "NON_TAXABLE_TRANSFER", None)
        | ("WRITE_OFF", Some("SHORTAGE" | "DEFECT")) => Ok("KND_1169010"),
        _ => Err(invalid("unknown traceability operation or ground")),
    }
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
            &serde_json::json!({"bankAccount":digest}),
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
pub fn scan_required() -> ProblemDetails {
    let code = "aifina.marking.fbs_kiz_scan_required";
    aifina_core::problem_from_code(code, "full accepted unit scan required").with_status(422)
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
