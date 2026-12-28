//! Translate stored estimates and the public schedule into the domain revision.
use super::helpers::{Result, conflict, invalid, text};
use crate::model::*;
use aifina_core::{
    AssetId, BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails,
    domain::temporal::ValidInterval,
};
use aifina_ports::{DualDbSqlTx, SqlRow};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Estimate {
    salvage: Money,
    life_months: u32,
    method: String,
}

impl Estimate {
    pub(super) fn book(&self) -> Result<BookEstimate> {
        Ok(BookEstimate {
            salvage: self.salvage,
            months: self.life_months,
            method: method(&self.method)?,
        })
    }
}

fn method(code: &str) -> Result<DepreciationMethod> {
    match code {
        "LINEAR" => Ok(DepreciationMethod::Linear),
        "DIMINISHING" => Ok(DepreciationMethod::Diminishing),
        _ => Err(invalid("unsupported depreciation method")),
    }
}

pub(super) fn class(code: &str) -> Result<AssetClass> {
    match code {
        "FIXED" => Ok(AssetClass::Fixed),
        "INTANGIBLE" => Ok(AssetClass::Intangible),
        _ => Err(invalid("unknown asset class")),
    }
}

pub(super) fn money(row: &SqlRow, key: &str) -> Result<Money> {
    Money::new(
        text(row, key)?.parse().map_err(invalid)?,
        CurrencyCode::parse(text(row, "currency")?).map_err(invalid)?,
    )
    .map_err(invalid)
}

pub(super) struct Stored {
    pub(super) id: PrefixedUlid,
    pub(super) revision: AssetRevision,
    pub(super) bonus: u16,
}

const COLUMNS: &str =
    "r.id,r.asset_id,a.asset_class,a.currency_code AS currency,r.valid_from,r.valid_to,
CAST(r.opening_minor AS TEXT) AS opening,CAST(r.salvage_minor AS TEXT) AS salvage,
CAST(r.life_months AS TEXT) AS life,r.method,r.nu_start,CAST(r.nu_basis_minor AS TEXT) AS basis,
CAST(r.nu_life_months AS TEXT) AS nu_life,CAST(r.nu_amort_bonus_bps AS TEXT) AS bonus";

const FROM: &str = "FROM fa_asset_revision r JOIN fa_asset a ON a.id=r.asset_id AND a.org_id=r.org_id WHERE r.org_id=$1";

impl Stored {
    fn read(org: &OrgId, row: &SqlRow) -> Result<Self> {
        let day = |k| BusinessDate::parse(text(row, k)?).map_err(invalid);
        let months = |k| text(row, k)?.parse().map_err(invalid);
        Ok(Self {
            id: PrefixedUlid::parse(text(row, "id")?).map_err(invalid)?,
            bonus: text(row, "bonus")?.parse().map_err(invalid)?,
            revision: AssetRevision {
                key: AssetKey {
                    org_id: org.clone(),
                    asset_id: AssetId::parse(text(row, "asset_id")?).map_err(invalid)?,
                },
                class: class(text(row, "asset_class")?)?,
                valid: ValidInterval {
                    valid_from: day("valid_from")?,
                    valid_to: row
                        .os("valid_to")?
                        .map(|s| BusinessDate::parse(&s))
                        .transpose()
                        .map_err(invalid)?,
                },
                opening: money(row, "opening")?,
                estimate: BookEstimate {
                    salvage: money(row, "salvage")?,
                    months: months("life")?,
                    method: method(text(row, "method")?)?,
                },
                tax: TaxSchedule {
                    start: day("nu_start")?,
                    basis: money(row, "basis")?,
                    months: months("nu_life")?,
                },
            },
        })
    }
}

pub(super) async fn find(
    db: &mut impl DualDbSqlTx,
    org: &OrgId,
    asset: &AssetId,
    date: Option<BusinessDate>,
    known: Option<i64>,
) -> Result<Stored> {
    let rows = db
        .query_rows(
            &format!(
                "SELECT {COLUMNS} {FROM} AND r.asset_id=$2 AND r.recorded_at<=$3 AND (r.superseded_at IS NULL OR r.superseded_at>$3) AND ($4='' OR (r.valid_from<=$4 AND (r.valid_to IS NULL OR r.valid_to>$4))) ORDER BY r.valid_from DESC LIMIT 1"
            ),
            vec![
                org.as_str().into(),
                asset.as_str().into(),
                known.unwrap_or(i64::MAX).into(),
                date.map(|d| d.to_string()).unwrap_or_default().into(),
            ],
        )
        .await?;
    let row = rows.first().ok_or_else(|| {
        ProblemDetails::from_code("aifina.resource.not_found", "asset revision unavailable")
            .with_status(404)
    })?;
    Stored::read(org, row)
}

pub(super) async fn effective(
    db: &mut impl DualDbSqlTx,
    org: &OrgId,
    end: BusinessDate,
    opening_td: bool,
) -> Result<Vec<(Stored, i64)>> {
    let opening = if opening_td {
        "(SELECT CAST(e.closing_nbv_minor-e.closing_nu_minor AS TEXT) FROM fa_depreciation_entry e
          WHERE e.org_id=r.org_id AND e.asset_id=r.asset_id AND e.period_end<$2 ORDER BY e.period_end DESC LIMIT 1)"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT {COLUMNS}, {opening} AS td {FROM}
        AND r.superseded_at IS NULL AND r.valid_from<=$2 AND (r.valid_to IS NULL OR r.valid_to>$2) ORDER BY r.asset_id"
    );
    db.query_rows(&sql, vec![org.as_str().into(), end.to_string().into()])
        .await?
        .iter()
        .map(|r| {
            Ok((
                Stored::read(org, r)?,
                r.os("td")?
                    .map(|v| v.parse())
                    .transpose()
                    .map_err(invalid)?
                    .unwrap_or(0),
            ))
        })
        .collect()
}

pub(super) async fn insert(
    db: &mut impl DualDbSqlTx,
    r: &AssetRevision,
    id: &PrefixedUlid,
    bonus: u16,
    now: i64,
) -> Result<()> {
    let code = match r.estimate.method {
        DepreciationMethod::Linear => "LINEAR",
        DepreciationMethod::Diminishing => "DIMINISHING",
        _ => return Err(invalid("production totals required")),
    };
    db.execute(
        "INSERT INTO fa_asset_revision (
            org_id,asset_id,id,valid_from,valid_to,recorded_at,opening_minor,salvage_minor,
            life_months,method,nu_start,nu_basis_minor,nu_life_months,nu_amort_bonus_bps)
         VALUES ($1,$2,$3,$4,NULLIF($5,''),$6,$7,$8,$9,$10,$11,$12,$13,$14)",
        vec![
            r.key.org_id.as_str().into(),
            r.key.asset_id.as_str().into(),
            id.as_str().into(),
            r.valid.valid_from.to_string().into(),
            r.valid
                .valid_to
                .map(|d| d.to_string())
                .unwrap_or_default()
                .into(),
            now.into(),
            r.opening.minor.into(),
            r.estimate.salvage.minor.into(),
            i64::from(r.estimate.months).into(),
            code.into(),
            r.tax.start.to_string().into(),
            r.tax.basis.minor.into(),
            i64::from(r.tax.months).into(),
            i64::from(bonus).into(),
        ],
    )
    .await
    .map_err(|e| {
        if e.detail.contains("23P01") || e.detail.contains("excl_fa_asset_revision_active_slice") {
            conflict("OverlapViolation")
        } else {
            e
        }
    })?;
    Ok(())
}
