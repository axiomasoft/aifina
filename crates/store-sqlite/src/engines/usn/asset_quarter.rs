//! Quarter-end recognition for commissioned, paid asset lots against the installed country pack.
use super::{book::Line, *};
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, Money, PrefixedUlid};

#[derive(Deserialize)]
pub(super) struct Expense {
    pub(super) category: String,
    pub(super) root_cost_lot_id: PrefixedUlid,
    pub(super) operation_date: BusinessDate,
    pub(super) expense_gr5: Money,
    pub(super) recognized: Money,
}

/// Accrue the signed pack's quarterly shares using purchase and payment evidence at the cut.
pub async fn accrue(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    end: BusinessDate,
    now: i64,
) -> Result<()> {
    if end.inner().month() % 3 != 0 {
        return Ok(());
    }
    let org = ctx.org_id.as_str();
    let rows = db
        .rows(
            include_str!("sql/asset_quarter.sql"),
            vec![org.into(), end.to_string().into()],
        )
        .await?;
    for r in rows {
        let unit = TaxId::parse(field(&r, "filing_unit_id")?).map_err(invalid)?;
        db.lock(org, unit.as_str()).await?;
        let root = field(&r, "root_cost_lot_id")?;
        let lot = field(&r, "lot_id")?;
        let ccy = field(&r, "currency_code")?;
        let prior=db.rows("SELECT CAST(COALESCE(SUM(expense_gr5_minor),0) AS TEXT) AS total FROM ru_usn_kudir_entry WHERE org_id=$1 AND lot_lattice_id=$2 AND entry_category='FA_QUARTERLY_SHARE' AND operation_date<=$3",vec![org.into(),lot.into(),end.to_string().into()]).await?;
        let mut recognized = number(
            prior
                .first()
                .ok_or_else(|| invalid("missing recognition total"))?,
            "total",
        )?;
        let release = dated_pack(db, ctx, &unit, &end.to_string(), now).await?;
        let paid = number(&r, "paid")?.min(number(&r, "gross")?);
        let row = json!({"category":"FA_QUARTERLY_SHARE","root_cost_lot_id":root,"event_date":end,"commissioned_on":field(&r,"commissioned_on")?,"paid_on":field(&r,"paid_on")?,"useful_life_months":number(&r,"life")?,"pre_transition_asset":false,"paid_cost":mk_money(paid,ccy)?,"recognized":mk_money(recognized,ccy)?,"disposed_on":r.get("disposed_on"),"recapture_start_on":field(&r,"commissioned_on")?});
        let shares: Vec<Expense> = Installed::read(&release)?
            .run(
                db,
                host,
                ctx,
                now,
                "RU_USN_KUDIR_LATTICE",
                json!({"rows":[row]}),
            )
            .await?;
        for s in shares {
            if s.category != "FA_QUARTERLY_SHARE"
                || s.root_cost_lot_id.as_str() != root
                || s.operation_date > end
                || s.expense_gr5.currency.as_str() != ccy
                || s.recognized.currency != s.expense_gr5.currency
                || recognized.checked_add(s.expense_gr5.minor) != Some(s.recognized.minor)
                || s.recognized.minor > paid
            {
                return Err(invalid("invalid quarterly asset allocation"));
            }
            let period = open_period(db, ctx, &unit, &s.operation_date.to_string()).await?;
            if field(&period, "pack_sha256")? != field(&release, "content_sha256")? {
                return Err(invalid("quarterly pack mismatch"));
            }
            Line {
                unit: &unit,
                lot: Some(lot),
                event: field(&r, "tax_event_id")?,
                source: field(&r, "source_entry_id")?,
                currency: ccy,
                date: s.operation_date,
                document: field(&r, "document_id")?,
                content: "Asset quarter close",
                category: &s.category,
                income: 0,
                expense: s.expense_gr5.minor,
                decision: None,
            }
            .insert(db, ctx)
            .await?;
            recognized = s.recognized.minor;
        }
    }
    Ok(())
}
