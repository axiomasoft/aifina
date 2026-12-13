//! Typed payment rules from the canonical catalog supplied by the content pack.
use super::statement::StatementStore;
use aifina_core::{ProblemDetails, TenantCtx, scan_json_strict};
use aifina_pack_ru_wasm::bank::order_58n_loader::PaymentRules as PackRules;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) fn invalid(field: &str) -> ProblemDetails {
    aifina_core::problem_from_code("aifina.bank.payment_58n_invalid", field)
}

/// Payment form boxes retain leading zeroes on the wire.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetFields {
    /// Payer status.
    #[serde(rename = "101")]
    pub status: String,
    /// Payer registration code.
    #[serde(rename = "102")]
    pub payer_kpp: String,
    /// Budget classification.
    #[serde(rename = "104")]
    pub kbk: String,
    /// Municipality.
    #[serde(rename = "105")]
    pub municipality: String,
    /// Payment basis.
    #[serde(rename = "106")]
    pub basis: String,
    /// Tax period.
    #[serde(rename = "107")]
    pub period: String,
    /// Basis document number.
    #[serde(rename = "108")]
    pub document: String,
    /// Basis document date.
    #[serde(rename = "109")]
    pub date: String,
    /// Unique accrual identifier.
    #[serde(rename = "22")]
    pub uin: String,
    /// Payment purpose.
    #[serde(rename = "24")]
    pub purpose: String,
}

/// Native projection of the same authenticated rules used in the guest.
pub struct PaymentRules(pub(super) PackRules);

impl PaymentRules {
    /// Decode the catalog entry from an already authenticated pack.
    pub fn from_catalog(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(|e| invalid(&e.to_string()))?;
        PackRules::from_catalog_jcs(
            std::str::from_utf8(bytes).map_err(|_| invalid("catalog encoding"))?,
        )
        .map(Self)
        .map_err(|e| invalid(&e.detail))
    }

    /// Select the payment entry from a pack whose manifest signature the caller verified.
    pub fn from_pack(
        archive: &aifina_parser_sandbox::atcp_archive::PackArchive,
    ) -> Result<Self, ProblemDetails> {
        let bytes = archive
            .files
            .get("catalogs/payment_58n_rules.json")
            .ok_or_else(|| invalid("missing payment catalog"))?;
        Self::from_catalog(bytes)
    }

    /// The immutable bundled template provides no regional or payer evidence.
    pub fn bundled() -> Result<Self, ProblemDetails> {
        Self::from_catalog(PackRules::BUNDLED.as_bytes())
    }

    /// Identify regional fund payments from the catalog's administrator and payer status.
    pub fn is_sfr_payment(&self, kbk: &str, payer_status: &str) -> bool {
        self.0.is_sfr_payment(kbk, payer_status)
    }

    // Install authenticated the TUF target. Recheck its digest and inventory at use.
    pub(super) async fn active<S: StatementStore>(
        db: &mut S,
        ctx: &TenantCtx,
    ) -> Result<Self, ProblemDetails> {
        let sql = format!(
            "SELECT i.content_sha256,p.manifest_hash,{} AS archive FROM tax_pack_install i
            JOIN regc_package p ON p.id=i.package_id
            WHERE i.tenant_id=$1 AND i.org_id=$2 AND i.status='ACTIVE'
            AND i.manifest_jcs LIKE '%catalogs/payment!_58n!_rules.json%' ESCAPE '!' LIMIT 2",
            S::PACK_HEX
        );
        let rows = db
            .rows(
                &sql,
                vec![ctx.tenant_id.as_str().into(), ctx.org_id.as_str().into()],
            )
            .await?;
        let row = match &rows[..] {
            [] => return Self::bundled(),
            [one] => one,
            _ => return Err(invalid("ambiguous active payment catalogs")),
        };
        let bytes = hex::decode(&row["archive"]).map_err(|_| invalid("pack encoding"))?;
        if row["manifest_hash"] != row["content_sha256"]
            || hex::encode(Sha256::digest(&bytes)) != row["content_sha256"]
        {
            return Err(invalid("payment pack digest mismatch"));
        }
        let archive = aifina_parser_sandbox::atcp_archive::read_pack(&bytes)
            .map_err(|_| invalid("invalid payment pack"))?;
        Self::from_pack(&archive)
    }
}
