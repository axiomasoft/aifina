//! Persist the signed period procedure's output once on the same writer as its return.
use super::{
    returns::ReturnRequest,
    storage::{Row, amount, field, insert, missing},
};
use crate::{
    domain::{entry_kind::EntryKind, pack::PackData},
    ports::{Param, TaxStorePort},
};
use aifina_core::{
    CurrencyCode, Money, ProblemDetails, TaxId, TenantCtx, jcs_sha256_hex, scan_json_strict,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Delta {
    entry_kind: EntryKind,
    sign: i64,
    base_minor: String,
    tax_minor: String,
    account: Option<String>,
    tags: Vec<(String, i64)>,
    metadata: String,
}
impl Delta {
    fn money(&self, currency: CurrencyCode) -> Result<(Money, Money), ProblemDetails> {
        let parse = |s: &str| {
            let n = s.parse::<i64>().map_err(missing)?;
            if n.to_string() != s {
                return Err(missing("noncanonical minor units"));
            }
            Money::new(n, currency).map_err(missing)
        };
        Ok((parse(&self.base_minor)?, parse(&self.tax_minor)?))
    }
    pub(super) fn accumulate(
        &self,
        tags: &mut BTreeMap<String, i64>,
        currency: CurrencyCode,
        data: &PackData,
    ) -> Result<(), ProblemDetails> {
        let (_, tax) = self.money(currency)?;
        scan_json_strict(self.metadata.as_bytes()).map_err(missing)?;
        if !matches!(self.sign, -1 | 1)
            || self
                .account
                .as_ref()
                .is_some_and(|code| !data.accounts.values().any(|a| a == code))
        {
            return Err(missing("invalid procedure sign or account"));
        }
        let mut keys = BTreeSet::new();
        for (code, sign) in &self.tags {
            if !matches!(sign, -1 | 1) || code.is_empty() || !keys.insert(code) {
                return Err(missing("invalid procedure tag"));
            }
            let n = tags.entry(code.clone()).or_default();
            *n = Money::new(*n, currency)
                .map_err(missing)?
                .checked_add(Money::new(tax.minor * self.sign * sign, currency).map_err(missing)?)
                .map_err(missing)?
                .minor;
        }
        Ok(())
    }
}
pub(super) struct Procedure<'a> {
    pub(super) input: &'a ReturnRequest,
    pub(super) code: &'a str,
    pub(super) pack: &'a Row,
    pub(super) currency: CurrencyCode,
    pub(super) snapshot: &'a str,
}
impl Procedure<'_> {
    pub(super) async fn persist(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        deltas: &[Delta],
        now: i64,
    ) -> Result<(), ProblemDetails> {
        if deltas.is_empty() {
            return Ok(());
        }
        let org = ctx.org_id.as_str();
        let unit = self.input.filing_unit_id.as_str();
        let period = &self.input.period;
        let key = jcs_sha256_hex(&(
            unit,
            period,
            self.code,
            field(self.pack, "content_sha256")?,
            self.snapshot,
        ))
        .map_err(missing)?;
        if !db
            .rows(
                "SELECT id FROM tax_event WHERE org_id=$1 AND idempotency_key=$2",
                vec![org.into(), key.as_str().into()],
            )
            .await?
            .is_empty()
        {
            return Ok(());
        }
        let event = TaxId::generate();
        let currency = self.currency.as_str();
        let end = field(self.pack, "period_end")?;
        let jur = field(self.pack, "jurisdiction_id")?;
        insert(
            db,
            "tax_event",
            vec![
                ("id", event.as_str().into()),
                ("org_id", org.into()),
                ("tenant_id", ctx.tenant_id.as_str().into()),
                ("filing_unit_id", unit.into()),
                ("idempotency_key", key.into()),
                ("source_doc_type", "tax.period_procedure".into()),
                ("source_doc_id", field(self.pack, "lock_id")?.into()),
                ("event_status", "ADJUSTED".into()),
                ("economic_date", end.into()),
                ("tax_point_date", end.into()),
                ("reporting_period", period.as_str().into()),
                ("recorded_at_ms", now.into()),
                ("pack_semver", field(self.pack, "semver")?.into()),
                ("pack_sha256", field(self.pack, "content_sha256")?.into()),
                (
                    "rule_snapshot_hash",
                    field(self.pack, "rule_snapshot_hash")?.into(),
                ),
                ("currency_code", currency.into()),
                ("currency_exponent", amount(self.pack, "exponent")?.into()),
                ("fx_rate_num", 1.into()),
                ("fx_rate_den", 1.into()),
                ("supply_jurisdiction_id", jur.into()),
                ("taxability_reason", self.code.into()),
                ("reporting_basis_minor", 0.into()),
                ("context_snapshot_jcs", self.snapshot.into()),
            ],
        )
        .await?;
        for delta in deltas {
            let id = TaxId::generate();
            let (base, tax) = delta.money(self.currency)?;
            let mut fields = vec![
                ("id", id.as_str().into()),
                ("org_id", org.into()),
                ("event_id", event.as_str().into()),
                ("filing_unit_id", unit.into()),
                ("jurisdiction_id", jur.into()),
                ("entry_kind", delta.entry_kind.as_str().into()),
                ("sign", delta.sign.into()),
                ("base_amount_minor", base.minor.into()),
                ("tax_amount_minor", tax.minor.into()),
                ("reporting_base_minor", base.minor.into()),
                ("reporting_tax_minor", tax.minor.into()),
                ("currency_code", currency.into()),
                ("reporting_currency", currency.into()),
                ("tax_point_date", end.into()),
                ("reporting_period", period.as_str().into()),
                ("recorded_at_ms", now.into()),
                ("metadata_json", Param::Json(delta.metadata.clone())),
            ];
            if let Some(account) = &delta.account {
                fields.push(("gl_account_code", account.as_str().into()));
            }
            insert(db, "tax_ledger_entry", fields).await?;
            for (tag, sign) in &delta.tags {
                insert(
                    db,
                    "tax_entry_tag",
                    vec![
                        ("org_id", org.into()),
                        ("ledger_entry_id", id.as_str().into()),
                        ("tag_code", tag.as_str().into()),
                        ("tag_sign", (*sign).into()),
                    ],
                )
                .await?;
            }
        }
        Ok(())
    }
}
