//! One-request seller report intake and signed RU seller-tax execution SDK.
mod intake;
mod profiles;
pub use aifina_config_marketplaces::report::Report;
use aifina_config_marketplaces::{invalid, report::*, require};
use aifina_core::{
    BusinessDate, CurrencyCode, ProblemDetails, TenantCtx, WireMoney, canonicalize_jcs_string,
    jcs_sha256_hex,
};
/// Pure seller-tax delta record mapped 1:1 to WIT `aifina:tax/types.ledger-delta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SellerTaxDelta {
    /// Entry classification (`TAX_OUTPUT`, `TAX_INPUT`, etc.).
    pub entry_kind: String,
    /// Signed direction (`+1` or `-1`).
    pub sign: i8,
    /// Tax base in minor units.
    pub base_minor: i64,
    /// Tax amount in minor units.
    pub tax_minor: i64,
    /// Resolved GL account code from signed `coa_profile`.
    pub gl_account_code: Option<String>,
    /// Filing box tags `(tag_code, tag_sign)`.
    pub tags: Vec<(String, i8)>,
    /// Canonical RFC 8785 JCS metadata payload.
    pub metadata_json: String,
}
use aifina_parser_sandbox::{
    MAX_IPC_FRAME_BYTES, SandboxedParserHost, tabular_batch::WorkbookFormat,
};
use aifina_ports::{CommandBus, EgressPort, FileCustodyPort, SandboxQuota};
use aifina_tax::{
    domain::pack::{Archive, PackData},
    ports::CountryTaxPackRunner,
};
pub use intake::normalize_line;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, ProblemDetails>;
/// Pure RU seller tax procedure executed via native or WIT dispatch.
pub const SELLER_TAX_PROCEDURE: &str = "ru.marketplace.seller_tax";

/// A seller profile and its report-specific routing parameters.
#[derive(Clone, Debug)]
pub enum Profile {
    /// Sales report, either ordinary or buyout.
    Wb,
    /// Daily accruals and monthly realization.
    Ozon,
    /// Generated report, trusted business and campaign identifiers.
    Ym(String, String, String),
}

/// Trusted cabinet configuration, shared across report steps to enforce its request window.
pub type Cabinet = aifina_config_marketplaces::SellerCabinet<Profile>;
/// Resume point for one request or poll; preserve alongside its cabinet and report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cursor {
    /// Discover report metadata.
    #[default]
    Start,
    /// Offset in the report list.
    List(usize),
    /// Detail cursor and expiry (epoch seconds).
    Rows(String, i64),
    /// Fetch realization control totals.
    Realization,
    /// Generated report ID and next poll time (epoch seconds).
    Poll(String, i64),
    /// Approved report download URL.
    Download(String),
    /// Last batch acknowledged.
    Complete,
}
/// Production boundaries for a single-page import.
pub struct Intake<'a> {
    /// Controlled cabinet-authenticated HTTPS gateway.
    pub egress: &'a dyn EgressPort,
    /// Immutable original storage.
    pub custody: &'a dyn FileCustodyPort,
    /// Stage command receiver.
    pub bus: &'a dyn CommandBus,
    /// Isolated workbook worker.
    pub sandbox: &'a SandboxedParserHost,
    /// Caller ceilings.
    pub quota: &'a SandboxQuota,
}

/// Prior provisional WB supplement entry carried into monthly UPD true-up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionalComp {
    /// VAT rate code.
    pub rate_code: String,
    /// Gross supplement share.
    pub comp_gross: WireMoney,
    /// Provisional VAT.
    pub vat: WireMoney,
    /// Provisional net other income.
    pub net_income: WireMoney,
    /// Prior provisional UPD expense.
    pub upd_expense: WireMoney,
}

/// WB cabinet reward netting and optional monthly closing UPD parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WbRewardInput {
    /// Report ID (`REPORT_WEEKLY`) or month `YYYY-MM` (`MONTHLY_UPD_TRUEUP`).
    pub period_key: String,
    /// Netting horizon (`REPORT_WEEKLY` or `MONTHLY_UPD_TRUEUP`).
    pub netting_period: String,
    /// True when closing the month or settling a weekly report.
    pub is_closing_upd: bool,
    /// Signed reward entries (commission `+`, supplement `-`).
    pub reward_items: Vec<WireMoney>,
    /// Sales bases by VAT rate code for Hamilton allocation.
    pub rate_weights: BTreeMap<String, WireMoney>,
    /// Prior provisional deltas to true up.
    pub provisional: Vec<ProvisionalComp>,
    /// Optional VAT rate code on closing UPD expense.
    pub upd_vat_rate_code: Option<String>,
    /// Optional closing UPD reference.
    pub document_ref: Option<String>,
}

/// Typed seller tax request executed through the installed signed RU pack.
#[derive(Clone, Debug)]
pub struct SellerTaxRequest {
    /// Single report currency.
    pub currency: CurrencyCode,
    /// Whether the seller can deduct input VAT on services.
    pub input_vat_deductible: bool,
    /// Verified marketplace taxpayer identifier for buyout UPD 5.03.
    pub marketplace_inn: String,
    /// Optional WB netting period override.
    pub wb_netting_period: Option<String>,
    /// Optional Ozon excess points policy override.
    pub ozon_premium_policy: Option<String>,
    /// Normalized report lines.
    pub lines: Vec<ReportLine>,
    /// Optional WB reward netting input.
    pub wb_reward: Option<WbRewardInput>,
}

/// Verified, signed RU pack data pinned to `pack_sha256` and `rule_snapshot_hash`.
pub struct InstalledSellerTaxPack {
    pack_sha256: String,
    rule_snapshot_hash: String,
    data: PackData,
}

fn attr<'a>(data: &'a PackData, group: &str, section: &str, key: &str) -> Result<&'a str> {
    let err = || invalid(format!("missing policy `{group}.{section}.{key}`")).with_status(422);
    data.catalog_attrs
        .get(group)
        .and_then(|g| g.get(section))
        .and_then(|s| s.get(key))
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(err)
}

impl InstalledSellerTaxPack {
    /// Verify Ed25519 signature, parse archive and validate seller-tax policy completeness.
    pub fn from_signed_archive(archive: &Archive, pubkey_hex: &str) -> Result<Self> {
        use ed25519_dalek::{Signature, VerifyingKey};
        require(!archive.signature.is_empty(), "unsigned tax pack archive")?;
        let pk: [u8; 32] = hex::decode(pubkey_hex)
            .map_err(invalid)?
            .try_into()
            .map_err(|_| invalid("bad verifying key"))?;
        let sig = Signature::from_slice(&archive.signature).map_err(invalid)?;
        let vk = VerifyingKey::from_bytes(&pk).map_err(invalid)?;
        vk.verify_strict(&archive.manifest, &sig)
            .map_err(|_| invalid("invalid tax pack signature").with_status(403))?;
        let (_manifest, data) = archive.parse()?;
        let cat_raw = archive.files.get("catalogs/vat_kvo_and_kkt1199.json");
        let cat: Value =
            serde_json::from_slice(cat_raw.ok_or_else(|| invalid("missing KVO catalog"))?)
                .map_err(invalid)?;
        let obj = cat["kvo"].as_object();
        let kvos: BTreeSet<&str> = obj
            .ok_or_else(|| invalid("missing KVO table"))?
            .keys()
            .map(String::as_str)
            .collect();
        for key in "kvo_retail kvo_upd kvo_return_retail kvo_return_upd".split_whitespace() {
            require(
                kvos.contains(attr(&data, "seller_tax_entries", "default", key)?),
                "bad KVO",
            )?;
        }
        const REQ: &str = "seller_tax_ozon.policy.points_offset_until seller_tax_ozon.policy.direct_discount_from seller_tax_ozon.policy.premium_policies seller_tax_ozon.policy.default_premium_policy seller_tax_wb.policy.netting_periods seller_tax_wb.policy.default_netting_period seller_tax_wb.policy.rounding_mode seller_tax_roles.default.vat_payable seller_tax_rates.default.22/122";
        for path in REQ.split_whitespace() {
            let p: Vec<_> = path.split('.').collect();
            attr(&data, p[0], p[1], p[2])?;
        }
        Ok(Self {
            pack_sha256: hex::encode(Sha256::digest(&archive.manifest)),
            rule_snapshot_hash: jcs_sha256_hex(&data.rules).map_err(invalid)?,
            data,
        })
    }

    /// Pinned SHA-256 digest of the signed manifest.
    #[must_use]
    pub fn pack_sha256(&self) -> &str {
        &self.pack_sha256
    }

    /// Pinned JCS SHA-256 digest of the signed rules snapshot.
    #[must_use]
    pub fn rule_snapshot_hash(&self) -> &str {
        &self.rule_snapshot_hash
    }

    fn resolve_rate(&self, rate_code: &str, date: BusinessDate) -> Result<Value> {
        let code = attr(&self.data, "seller_tax_rates", "default", rate_code)?;
        let hits: Vec<_> = self
            .data
            .rules
            .iter()
            .filter(|r| {
                r.rule_code == code && r.valid_from <= date && r.valid_to.is_none_or(|to| date < to)
            })
            .collect();
        require(hits.len() == 1, "ambiguous or missing VAT rule")?;
        let r = hits[0];
        Ok(
            json!({"rate_num": r.rate_num, "rate_den": r.rate_den, "rounding_mode": r.rounding_mode, "rule_code": r.rule_code}),
        )
    }

    /// Assemble one canonical JCS snapshot for `ru.marketplace.seller_tax`.
    pub fn build_snapshot(&self, req: &SellerTaxRequest) -> Result<String> {
        let attrs = &self.data.catalog_attrs;
        let accounts: BTreeMap<_, _> = attrs["seller_tax_roles"]["default"]
            .iter()
            .map(|(k, v)| (k.clone(), self.data.accounts.get(v).unwrap_or(v).clone()))
            .collect();
        let entries = &attrs["seller_tax_entries"]["default"];
        let (wb_pol, oz_pol) = (
            &attrs["seller_tax_wb"]["policy"],
            &attrs["seller_tax_ozon"]["policy"],
        );
        let wb_period = req
            .wb_netting_period
            .as_deref()
            .unwrap_or(&wb_pol["default_netting_period"]);
        require(
            wb_pol["netting_periods"]
                .split_whitespace()
                .any(|p| p == wb_period),
            "wb",
        )?;
        let oz_prem = req
            .ozon_premium_policy
            .as_deref()
            .unwrap_or(&oz_pol["default_premium_policy"]);
        require(
            oz_pol["premium_policies"]
                .split_whitespace()
                .any(|p| p == oz_prem),
            "oz",
        )?;
        let (mut rates, mut fallback) = (BTreeMap::<String, Value>::new(), None);
        let mut bind = |rc: &str, d: BusinessDate| -> Result<()> {
            let v = self.resolve_rate(rc, d)?;
            let ok = rates.insert(rc.into(), v.clone()).is_none_or(|p| p == v);
            require(ok, "ambiguous VAT rule")
        };
        for line in &req.lines {
            line.validate()?;
            line.check_currency(req.currency)?;
            let d = line
                .economic_date
                .or(line.redemption_date)
                .or(line.sale_economic_date);
            fallback = fallback.or(d);
            if let Some(rc) = line.vat_rate_code.as_deref() {
                let err = || invalid(format!("missing date on `{}`", line.fingerprint));
                bind(rc, d.ok_or_else(err)?)?;
            }
        }
        if let Some(wb) = &req.wb_reward {
            let d = fallback.or_else(|| format!("{}-01", wb.period_key).parse().ok());
            let d = d.ok_or_else(|| invalid("missing date for wb_reward"))?;
            for rc in wb.rate_weights.keys().chain(wb.upd_vat_rate_code.iter()) {
                bind(rc, d)?;
            }
        }
        let policy = json!({"rounding_mode":wb_pol["rounding_mode"],"wb_netting_period":wb_period,"ozon_points_offset_until":oz_pol["points_offset_until"],"ozon_direct_discount_from":oz_pol["direct_discount_from"],"ozon_premium_policy":oz_prem,"input_vat_deductible":req.input_vat_deductible,"marketplace_inn":req.marketplace_inn,"kvo_retail":entries["kvo_retail"],"kvo_upd":entries["kvo_upd"],"kvo_return_retail":entries["kvo_return_retail"],"kvo_return_upd":entries["kvo_return_upd"],"accounts":accounts,"entries":entries,"rates":rates});
        let snap = json!({"currency":req.currency,"pack_sha256":self.pack_sha256,"rule_snapshot_hash":self.rule_snapshot_hash,"policy":policy,"lines":req.lines,"wb_reward":req.wb_reward});
        canonicalize_jcs_string(&snap).map_err(invalid)
    }

    /// Execute `ru.marketplace.seller_tax` through the native guest dispatcher (tests only).
    #[cfg(test)]
    pub fn run_native(&self, req: &SellerTaxRequest) -> Result<Vec<SellerTaxDelta>> {
        let snap = self.build_snapshot(req)?;
        let map = |e: aifina_pack_ru_wasm::math::PackErr| {
            ProblemDetails::from_code(&e.code, e.detail)
                .with_hint(e.hint)
                .with_status(422)
        };
        let rows =
            aifina_pack_ru_wasm::dispatch_procedure(SELLER_TAX_PROCEDURE, &snap).map_err(map)?;
        Ok(rows
            .into_iter()
            .map(|d| SellerTaxDelta {
                entry_kind: d.entry_kind,
                sign: d.sign,
                base_minor: d.base_minor,
                tax_minor: d.tax_minor,
                gl_account_code: d.gl_account_code,
                tags: d.tags,
                metadata_json: d.metadata_json,
            })
            .collect())
    }

    /// Execute `ru.marketplace.seller_tax` through a pinned `CountryTaxPackRunner` (WIT / host).
    pub fn run_with_runner(
        &self,
        runner: &mut impl CountryTaxPackRunner,
        req: &SellerTaxRequest,
    ) -> Result<Vec<SellerTaxDelta>> {
        let raw = runner.run_period_procedure(SELLER_TAX_PROCEDURE, &self.build_snapshot(req)?)?;
        let rows: Vec<Value> = serde_json::from_str(&raw).map_err(invalid)?;
        fn s<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
            v[k].as_str().ok_or_else(|| invalid(k))
        }
        rows.into_iter()
            .map(|w| {
                let sign = w["sign"].as_i64().and_then(|n| i8::try_from(n).ok());
                Ok(SellerTaxDelta {
                    entry_kind: s(&w, "entryKind")?.into(),
                    sign: sign.ok_or_else(|| invalid("sign"))?,
                    base_minor: s(&w, "baseMinor")?.parse().map_err(invalid)?,
                    tax_minor: s(&w, "taxMinor")?.parse().map_err(invalid)?,
                    gl_account_code: w["account"].as_str().map(str::to_owned),
                    tags: serde_json::from_value(w["tags"].clone()).map_err(invalid)?,
                    metadata_json: s(&w, "metadata")?.into(),
                })
            })
            .collect()
    }
}
