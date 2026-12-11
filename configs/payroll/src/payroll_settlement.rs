//! Payroll settlement policies (125-ФЗ retention, anonymous K3 summary, FSSP 229-ФЗ dispatch).

pub mod retention;
pub mod summary;

use crate::support::{Installed, field, forbidden, invalid, number, one, parse};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string,
};
use aifina_tax::{
    adapters::dispatch::PackHost,
    ports::{CountryTaxPackRunner, Param, TaxStorePort},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) type Result<T> = std::result::Result<T, ProblemDetails>;
/// Signed `.atcp` catalog attributes keyed by group, profile, and attribute name.
pub type CatalogAttrs = BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>;
const PROC: &str = "RU_PAYROLL_GARNISHMENT";
macro_rules! args { ($($v:expr),* $(,)?) => { vec![$(Param::from($v)),*] }; }

pub(crate) fn attr<'a>(attrs: &'a CatalogAttrs, g: &str, e: &str, k: &str) -> Result<&'a str> {
    let v = attrs.get(g).and_then(|m| m.get(e)).and_then(|r| r.get(k));
    v.filter(|s| !s.is_empty())
        .map(String::as_str)
        .ok_or_else(|| invalid(k))
}

/// Single-tranche garnishment request resolved after locking `(org, person)`.
pub struct TrancheGarnishment<'a> {
    /// Verified tenant context (sensitive read + complete direction scope).
    pub ctx: &'a TenantCtx,
    /// `(tranche_id, person_id)` ULID pair.
    pub subject: (&'a PrefixedUlid, &'a PrefixedUlid),
    /// `(payout_date, income_code, regional_pm, pack_digest, now_ms)`.
    pub meta: (BusinessDate, &'a str, Option<Money>, &'a str, i64),
    /// `(net_event, net_mtd, prior_withheld_event)` after PIT.
    pub amounts: (Money, Money, Money),
}

/// Calculated withholding movement for one garnishment order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GarnishmentOrderDelta {
    /// Order ULID.
    pub order_id: String,
    /// Statutory priority queue (`1..=5`).
    pub priority_queue: i64,
    /// Amount withheld from this payout.
    pub withheld: Money,
    /// Remaining debt after this payout (`None` for periodic claims).
    pub remaining_debt_after: Option<Money>,
    /// True iff a finite debt reached zero.
    pub completed: bool,
    /// Combined legal basis reference.
    pub basis_ref: String,
}

/// Payout-level garnishment summary for bank salary registry and GL posting.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GarnishmentSummary {
    /// Bank payment field 20 (`"1"`..`"5"`).
    pub field_20: String,
    /// Bank payment field 24 (`//ВЗС//rub-kop//` when `total_withheld > 0`).
    pub field_24: Option<String>,
    /// Protected subsistence minimum (`max(federal_pm, regional_pm)`).
    pub protected_pm: Money,
    /// Sum of withholdings across all orders.
    pub total_withheld: Money,
    /// Final cash payable to employee.
    pub payable: Money,
    /// MTD overpayment carry.
    pub overpayment: Money,
    /// Combined signed basis reference.
    pub basis_ref: String,
}

/// Verified garnishment plan returned to the Dual-DB payroll writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GarnishmentPlan {
    /// Per-order movements.
    pub orders: Vec<GarnishmentOrderDelta>,
    /// Payout totals, field 20/24, and payable amount.
    pub summary: GarnishmentSummary,
    /// Signed GL credit account (`76.41`).
    pub gl_account: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDelta {
    entry_kind: String,
    account: String,
    tax_minor: String,
    metadata: String,
}

fn build_plan(
    deltas: Vec<(String, String, i64, String)>,
    ccy: CurrencyCode,
) -> Result<GarnishmentPlan> {
    let (mut orders, mut summary, mut gl) = (Vec::new(), None, String::new());
    for (kind, acc, minor, meta) in deltas {
        if minor < 0 {
            return Err(invalid("negative delta"));
        }
        if gl.is_empty() {
            gl = acc;
        }
        if kind == "GARNISHMENT_WITHHOLDING" {
            let d: GarnishmentOrderDelta = parse(&meta)?;
            if d.withheld.currency != ccy || d.withheld.minor != minor {
                return Err(invalid("bad order"));
            }
            orders.push(d);
        } else if kind == "GARNISHMENT_SUMMARY" {
            let s: GarnishmentSummary = parse(&meta)?;
            if s.total_withheld.currency != ccy
                || s.payable.currency != ccy
                || s.total_withheld.minor != minor
            {
                return Err(invalid("bad summary"));
            }
            summary = Some(s);
        } else {
            return Err(invalid("unexpected delta"));
        }
    }
    let summary = summary.ok_or_else(|| invalid("missing summary"))?;
    if orders
        .iter()
        .try_fold(0i64, |a, o| a.checked_add(o.withheld.minor))
        != Some(summary.total_withheld.minor)
    {
        return Err(invalid("order sum disagrees with summary"));
    }
    Ok(GarnishmentPlan {
        orders,
        summary,
        gl_account: gl,
    })
}

/// Evaluates `RU_PAYROLL_GARNISHMENT` through a pinned [`CountryTaxPackRunner`].
pub fn evaluate_garnishment_snapshot(
    runner: &mut impl CountryTaxPackRunner,
    attrs: &CatalogAttrs,
    mut facts: Value,
    ccy: CurrencyCode,
) -> Result<GarnishmentPlan> {
    facts
        .as_object_mut()
        .ok_or_else(|| invalid("facts"))?
        .insert("catalog_attrs".into(), json!(attrs));
    let wire = canonicalize_jcs_string(&facts).map_err(invalid)?;
    let raw = runner.run_period_procedure(PROC, &wire)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WireDelta {
        entry_kind: String,
        account: Option<String>,
        tax_minor: String,
        metadata: String,
    }
    let ds: Vec<WireDelta> = parse(&raw)?;
    let rows = ds
        .into_iter()
        .map(|d| {
            Ok((
                d.entry_kind,
                d.account.unwrap_or_default(),
                d.tax_minor.parse::<i64>().map_err(invalid)?,
                d.metadata,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    build_plan(rows, ccy)
}

impl TrancheGarnishment<'_> {
    /// Loads active orders and prior MTD withholdings via `TaxStorePort` and dispatches the guest.
    pub async fn plan(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
    ) -> Result<GarnishmentPlan> {
        if !self.ctx.read_sensitive || self.ctx.visible_direction_ids != "*" {
            return Err(forbidden());
        }
        let ((net_ev, net_mtd, prior_ev), (dt, code, reg_pm, digest, now)) =
            (self.amounts, self.meta);
        let ccy = net_ev.currency;
        if net_mtd.currency != ccy || prior_ev.currency != ccy {
            return Err(invalid("currency"));
        }
        let money = |v| Money::new(v, ccy).map_err(invalid);
        let (date, org, person) = (
            dt.to_string(),
            self.ctx.org_id.as_str(),
            self.subject.1.as_str(),
        );
        let order_rows = db.rows("SELECT id,claim_kind,CAST(priority_queue AS TEXT) AS priority_queue,\
            CASE WHEN preserve_subsistence_pm THEN '1' ELSE '0' END AS preserve_pm,\
            CAST(share_bps AS TEXT) AS share_bps,CAST(fixed_pm_multiple_nano AS TEXT) AS fixed_pm_multiple_nano,\
            CAST(remaining_debt_minor AS TEXT) AS remaining_debt_minor,currency,basis_ref \
            FROM pay_garnishment_order WHERE org_id=$1 AND person_id=$2 AND is_sensitive AND status='ACTIVE' ORDER BY priority_queue,id",
            args![org, person]).await?;
        let prior_rows = db.rows("SELECT garnishment_order_id,currency,CAST(SUM(withheld_minor) AS TEXT) AS withheld_minor \
            FROM pay_fssp_withholding_log WHERE org_id=$1 AND person_id=$2 AND is_sensitive AND calendar_month=$3 GROUP BY garnishment_order_id,currency",
            args![org, person, &date[..7]]).await?;
        let (mut by_ord, mut prior_tot) = (BTreeMap::new(), 0i64);
        for r in prior_rows {
            if field(&r, "currency")? != ccy.as_str() {
                return Err(invalid("prior currency"));
            }
            let w = number(&r, "withheld_minor")?;
            prior_tot = prior_tot
                .checked_add(w)
                .ok_or_else(|| invalid("prior overflow"))?;
            by_ord.insert(field(&r, "garnishment_order_id")?.to_owned(), w);
        }
        let mut orders = Vec::with_capacity(order_rows.len());
        for r in order_rows {
            if field(&r, "currency")? != ccy.as_str() {
                return Err(invalid("order currency"));
            }
            let id = field(&r, "id")?;
            let opt = |k| {
                r.get(k)
                    .filter(|v| !v.is_empty())
                    .map(|v| v.parse::<i64>().map_err(invalid))
                    .transpose()
            };
            orders.push(json!({"order_id":id,"claim_kind":field(&r,"claim_kind")?,"priority_queue":number(&r,"priority_queue")?,
                "preserve_subsistence_pm":field(&r,"preserve_pm")?=="1","share_bps":opt("share_bps")?,
                "fixed_pm_multiple_nano":opt("fixed_pm_multiple_nano")?,"remaining_debt":opt("remaining_debt_minor")?.map(money).transpose()?,
                "basis_ref":field(&r,"basis_ref")?,"prior_withheld_mtd":money(by_ord.get(id).copied().unwrap_or(0))?}));
        }
        let mut batch = json!({"currency":ccy,"payout_date":date,"tranche_id":self.subject.0.as_str(),"income_code":code,
            "net_event":net_ev,"net_mtd":net_mtd,"prior_withheld_mtd":money(prior_tot)?,"prior_withheld_event":prior_ev,"orders":orders});
        if let Some(pm) = reg_pm {
            batch["subsistence"] = json!({"regional_pm": pm});
        }
        let pack = one(db, "SELECT id AS pack_id,manifest_jcs,pack_data_jcs FROM tax_pack_install \
            WHERE tenant_id=$1 AND org_id=$2 AND content_sha256=$3 AND status='ACTIVE' AND installed_at_ms <= $4 AND module_bytes IS NOT NULL",
            args![self.ctx.tenant_id.as_str(), org, digest, now]).await?;
        let raw = Installed::read(&pack)?
            .run_deltas(db, host, self.ctx, now, PROC, batch)
            .await?;
        let mut rows = Vec::new();
        for d in parse::<Vec<RawDelta>>(&raw)? {
            rows.push((
                d.entry_kind,
                d.account,
                d.tax_minor.parse().map_err(invalid)?,
                d.metadata,
            ));
        }
        build_plan(rows, ccy)
    }
}
