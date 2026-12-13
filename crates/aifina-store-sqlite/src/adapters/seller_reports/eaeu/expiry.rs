//! Reopen the exact archive authorized at installation. The external package pins
//! the whole ZIP (including the delegated publisher signature), not just its data.
use super::*;
use aifina_tax::{
    adapters::dispatch::PackHost, domain::pack::Archive, ports::CountryTaxPackRunner,
};
use aifina_tax_host::{CountryPackHost, TaxPackRunner, atcp_archive::read_pack};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

fn bad(e: impl ToString) -> ProblemDetails {
    invalid(e).with_status(422)
}

pub(super) struct Calculator {
    pub policy: EaeuCompliancePolicy,
    schedules: BTreeMap<String, BTreeMap<String, String>>,
    runner: TaxPackRunner,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delta {
    entry_kind: String,
    sign: i8,
    base_minor: String,
    tax_minor: String,
    metadata: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Evidence {
    procedure: String,
    currency: CurrencyCode,
    rule_digest: String,
    segment_totals: Vec<String>,
}

impl Calculator {
    pub(super) async fn load(
        db: &mut impl SellerWriter,
        ctx: &TenantCtx,
        now: i64,
    ) -> Result<Self> {
        let org = ctx.org_id.as_str();
        let row = one(
            db,
            "SELECT i.id,i.content_sha256,i.trust_state_jcs,i.manifest_jcs,i.signature_ed25519,i.pack_data_jcs,
            p.manifest_hash,CAST(p.signature_meta AS TEXT) AS publisher
            FROM tax_pack_install i JOIN regc_package p ON p.id=i.package_id
            WHERE i.org_id=$1 AND i.tenant_id=$2 AND i.status='ACTIVE'
            ORDER BY i.activated_at_ms DESC,i.id DESC LIMIT 1",
            bind![org, ctx.tenant_id.as_str()],
        )
        .await?;
        let bytes = db.pack_bytes(org, &row["id"]).await?;
        if hex::encode(Sha256::digest(&bytes)) != row["content_sha256"]
            || row["manifest_hash"] != row["content_sha256"]
        {
            return Err(bad("installed archive digest mismatch"));
        }
        let decoded = read_pack(&bytes)?;
        if decoded.manifest != row["manifest_jcs"].as_bytes()
            || decoded.signature.len() != 64
            || STANDARD.encode(&decoded.signature) != row["signature_ed25519"]
        {
            return Err(bad("installed manifest or publisher signature mismatch"));
        }
        let archive = Archive {
            bytes,
            manifest: decoded.manifest,
            signature: decoded.signature,
            files: decoded.files,
            module: None,
        };
        let publisher: Value = serde_json::from_str(&row["publisher"]).map_err(bad)?;
        if let Some(key) = publisher["publisherVerifyingKeyHex"].as_str() {
            crate::engines::marketplaces::InstalledSellerTaxPack::from_signed_archive(
                &archive, key,
            )?;
        } else {
            // TUF installations retain the verified successor state and the exact ZIP hash,
            // not the delegated publisher key. A root signing key cannot substitute for it.
            use aifina_tax::application::trust::TrustState;
            let anchor = publisher["trustedRootJcs"]
                .as_str()
                .ok_or_else(|| bad("missing publisher evidence"))?;
            TrustState::from_anchor(anchor)?;
            let _: TrustState = serde_json::from_str(&row["trust_state_jcs"]).map_err(bad)?;
        }
        let (manifest, mut data) = archive.parse()?;
        if canonicalize_jcs_string(&data).map_err(bad)? != row["pack_data_jcs"] {
            return Err(bad("installed policy mismatch"));
        }
        let schedules = data
            .catalog_attrs
            .remove("export_penalty")
            .ok_or_else(|| bad("missing signed export penalty schedule"))?;
        let policy = EaeuCompliancePolicy::from_pack_data(&data)?;
        let digest = manifest
            .wasm_module_sha256
            .ok_or_else(|| bad("missing component digest"))?;
        let module = db.module(org, &row["id"]).await?;
        if hex::encode(Sha256::digest(&module)) != digest {
            return Err(bad("installed component digest mismatch"));
        }
        Ok(Self {
            policy,
            schedules,
            runner: CountryPackHost.component(&module, &digest, org, now)?,
        })
    }

    pub(super) fn calculate(
        &mut self,
        shipment: &str,
        as_of: BusinessDate,
        tax: Money,
    ) -> Result<(Money, String, Vec<String>)> {
        let raw = self
            .schedules
            .get(shipment)
            .and_then(|s| s.get("schedule"))
            .ok_or_else(|| bad("missing shipment schedule"))?;
        let schedule: Value = serde_json::from_str(raw).map_err(bad)?;
        let start = parse_date(&schedule, "start").map_err(bad)?;
        let days = (as_of.to_utc_midnight_ms().map_err(bad)?
            - start.to_utc_midnight_ms().map_err(bad)?)
            / 86_400_000
            + 1;
        if days < 1
            || start < BusinessDate::parse(shipment).map_err(bad)?
            || jcs(&schedule)? != *raw
        {
            return Err(bad("invalid effective dates or noncanonical schedule"));
        }
        let code = "ru.vat.export_penalty";
        let snapshot = jcs(
            &json!({"schedule":schedule,"asOf":as_of,"eligibleDays":days,"principal":WireMoney::from(tax)}),
        )?;
        let result = self.runner.run_period_procedure(code, &snapshot)?;
        let [delta]: [Delta; 1] = serde_json::from_str(&result).map_err(bad)?;
        let meta: Evidence = serde_json::from_str(&delta.metadata).map_err(bad)?;
        let amount =
            Money::new(delta.tax_minor.parse().map_err(bad)?, tax.currency).map_err(bad)?;
        let sum = meta.segment_totals.iter().try_fold(0i64, |acc, n| {
            let part = n.parse::<i64>().map_err(bad)?;
            acc.checked_add(part)
                .filter(|_| part >= 0)
                .ok_or_else(|| bad("invalid penalty total"))
        })?;
        if delta.entry_kind != "PENALTY_ACCRUAL"
            || delta.sign != 1
            || delta.base_minor != tax.minor.to_string()
            || meta.procedure != code
            || meta.currency != tax.currency
            || meta.rule_digest != jcs_sha256_hex(&schedule).map_err(bad)?
            || meta.segment_totals.is_empty()
            || sum != amount.minor
            || (tax.minor == 0 && sum != 0)
        {
            return Err(bad("inconsistent export penalty delta"));
        }
        Ok((amount, meta.rule_digest, meta.segment_totals))
    }
}
