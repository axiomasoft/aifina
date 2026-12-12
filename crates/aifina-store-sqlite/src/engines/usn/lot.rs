use super::*;
use super::{asset_quarter::Expense, book::Line};
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, JournalEntryId, PrefixedUlid, QtyMicro, QtyScaled11};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Record {
    filing_unit_id: TaxId,
    source_line_id: PrefixedUlid,
    source_entry_id: JournalEntryId,
    tax_event_id: TaxId,
}

// These are accounting attributes of a posted document line. They cannot be supplied in the command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attributes {
    root_cost_lot_id: PrefixedUlid,
    item_variant_id: PrefixedUlid,
    expense_category: String,
    #[serde(default)]
    pre_transition_asset: bool,
    useful_life_months: Option<i64>,
    transition_on: Option<BusinessDate>,
    disposed_on: Option<BusinessDate>,
}
#[derive(Default)]
struct Quantities {
    received: i64,
    sold: i64,
    shortage: i64,
    net: i64,
    vat: i64,
    paid: i64,
}
impl Quantities {
    fn load(r: &Row) -> Result<Self> {
        Ok(Self {
            received: number(r, "qty")?,
            sold: number(r, "sold")?,
            shortage: number(r, "shortage")?,
            net: number(r, "net")?,
            vat: number(r, "vat")?,
            paid: number(r, "paid")?,
        })
    }
    fn checked_add(&self, d: &Self) -> Result<Self> {
        let add = |a: i64, b| {
            a.checked_add(b)
                .ok_or_else(|| invalid("lot accumulation overflow"))
        };
        Ok(Self {
            received: add(self.received, d.received)?,
            sold: add(self.sold, d.sold)?,
            shortage: add(self.shortage, d.shortage)?,
            net: add(self.net, d.net)?,
            vat: add(self.vat, d.vat)?,
            paid: add(self.paid, d.paid)?,
        })
    }
    fn delta(source: &Row, kind: &str) -> Result<Self> {
        let scaled = field(source, "qty")?.parse::<i128>().map_err(invalid)?;
        let factor = QtyScaled11::SCALE / i128::from(QtyMicro::SCALE);
        if scaled % factor != 0 {
            return Err(invalid("quantity exceeds warehouse precision"));
        }
        let qty = i64::try_from(scaled / factor).map_err(invalid)?;
        let amount = number(source, "amount")?;
        let vat = number(source, "vat")?;
        let mut d = Self::default();
        match kind {
            "RECEIPT" if qty > 0 && amount >= 0 && vat >= 0 => {
                d.received = qty;
                d.net = amount;
                d.vat = vat;
            }
            "SUPPLIER_PAY" if amount >= 0 => d.paid = amount,
            "CUSTOMER_SALE" if qty > 0 => d.sold = qty,
            "CUSTOMER_RETURN" if qty != 0 => {
                d.sold = qty
                    .checked_abs()
                    .and_then(i64::checked_neg)
                    .ok_or_else(|| invalid("return overflow"))?
            }
            "SHORTAGE_WRITEOFF" if qty > 0 => d.shortage = qty,
            "SUPPLIER_RETRO_DISCOUNT_UKD" if amount <= 0 && vat <= 0 => {
                d.net = amount;
                d.vat = vat;
            }
            "LOT_VAT_REGIME_CUT" => {}
            _ => return Err(invalid("unsupported lot document or invalid sign")),
        }
        Ok(d)
    }
}
const SOURCE: &str = include_str!("sql/posted_lot_source.sql");
const STATE: &str = include_str!("sql/lot_state.sql");
const SAVE: &str = include_str!("sql/save_lot_revision.sql");
const APPEND: &str = include_str!("sql/append_lot_event.sql");

pub(super) async fn record(
    db: &mut impl UsnStore,
    host: &impl PackHost,
    ctx: &TenantCtx,
    req: Record,
    now: i64,
) -> Result<String> {
    let org = ctx.org_id.as_str();
    let (event_unit, chain) = supersession::on(db)
        .event_unit(ctx, &req.filing_unit_id, &req.tax_event_id)
        .await?;
    let unit = &event_unit;
    db.lock(org, unit.as_str()).await?;
    let source = one(
        db,
        SOURCE,
        vec![
            org.into(),
            ctx.tenant_id.as_str().into(),
            unit.as_str().into(),
            req.tax_event_id.as_str().into(),
            req.source_line_id.as_str().into(),
            req.source_entry_id.as_str().into(),
            now.into(),
        ],
    )
    .await?;
    let date = BusinessDate::parse(field(&source, "economic_date")?).map_err(invalid)?;
    let period = open_period(db, ctx, unit, &date.to_string()).await?;
    let a: Attributes = parse(field(&source, "attrs")?)?;
    let root = a.root_cost_lot_id.as_str();
    db.lock(org, root).await?;
    let seen=db.rows("SELECT id,filing_unit_id,source_entry_id,tax_event_id FROM ru_usn_lot_event WHERE org_id=$1 AND source_line_id=$2",vec![org.into(),req.source_line_id.as_str().into()]).await?;
    if let Some(r) = seen.first() {
        let seen_unit = field(r, "filing_unit_id")?;
        if !chain.iter().any(|u| u.as_str() == seen_unit)
            || field(r, "source_entry_id")? != req.source_entry_id.as_str()
            || field(r, "tax_event_id")? != req.tax_event_id.as_str()
        {
            return Err(conflict("source line has different posting evidence"));
        }
        return receipt(field(r, "id")?);
    }
    let release = dated_pack(db, ctx, unit, &date.to_string(), now).await?;
    let initial =
        mode(field(&release, "code")?).ok_or_else(|| invalid("requires simplified filing unit"))?;
    let ccy = field(&source, "currency")?;
    if ccy != field(&release, "reporting_currency")?
        || field(&source, "pack_sha256")? != field(&release, "content_sha256")?
        || field(&source, "pack_sha256")? != field(&period, "pack_sha256")?
    {
        return Err(invalid("source currency or effective pack mismatch"));
    }
    let pack = Installed::read(&release)?;
    let state = db.rows(STATE, vec![org.into(), root.into()]).await?;
    let old = state.first();
    if let Some(s) = old
        && (!chain
            .iter()
            .any(|u| u.as_str() == s.get("filing_unit_id").map_or("", String::as_str))
            || field(s, "currency_code")? != ccy
            || field(s, "item_variant_id")? != a.item_variant_id.as_str()
            || field(s, "expense_category")? != a.expense_category)
    {
        return Err(conflict(
            "root lot belongs to a different filing unit, item, category or currency",
        ));
    }
    let lot_unit = old
        .map(|s| TaxId::parse(field(s, "filing_unit_id")?).map_err(invalid))
        .transpose()?
        .unwrap_or_else(|| unit.clone());
    if source
        .get("product_ref")
        .is_some_and(|p| p != a.item_variant_id.as_str())
    {
        return Err(invalid("source product differs from lot item"));
    }
    let lot_id = old
        .map(|r| field(r, "id").map(str::to_owned))
        .transpose()?
        .unwrap_or_else(|| TaxId::generate().to_string());
    let last = |k| {
        old.map(|r| number(r, k))
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let rev = last("rev")?
        .checked_add(1)
        .ok_or_else(|| invalid("revision overflow"))?;
    let mut recognized_net = last("recognized_net")?;
    let mut recognized_vat = last("recognized_vat")?;
    let kind = field(&source, "doc_type")?;
    let deltas = Quantities::delta(&source, kind)?;
    let totals = old
        .map(Quantities::load)
        .transpose()?
        .unwrap_or_default()
        .checked_add(&deltas)?;
    let gross = totals
        .net
        .checked_add(totals.vat)
        .ok_or_else(|| invalid("gross cost overflow"))?;
    let money = |n| mk_money(n, ccy);
    let event_date = date.to_string();
    let received = old
        .and_then(|r| r.get("received_on"))
        .map(String::as_str)
        .or((kind == "RECEIPT").then_some(event_date.as_str()));
    let paid = if kind == "SUPPLIER_PAY" {
        Some(event_date.as_str())
    } else {
        old.and_then(|r| r.get("paid_on")).map(String::as_str)
    };
    let active = cash::effective_mode(db, org, unit, date, initial).await?;
    let vat_mode = if active == "GENERAL_22" || active == "OSNO" {
        "EXCLUDED_DEDUCTIBLE_22"
    } else {
        "SEPARATE_KUDIR_LINE"
    };
    let previous_mode = old
        .map(|r| field(r, "vat_kudir_mode"))
        .transpose()?
        .unwrap_or(vat_mode);
    let cut = kind == "LOT_VAT_REGIME_CUT";
    let forward_cut = previous_mode == "SEPARATE_KUDIR_LINE"
        && vat_mode == "EXCLUDED_DEDUCTIBLE_22"
        && a.expense_category == "GOODS_RESALE";
    if cut != forward_cut || (!cut && previous_mode != vat_mode) {
        return Err(invalid("inconsistent lot VAT regime cut"));
    }
    let linked = if a.expense_category == "FA_QUARTERLY_SHARE" {
        !db.rows("SELECT c.id FROM cip_cost_item_08 c WHERE c.org_id=$1 AND (c.id=$2 OR EXISTS (SELECT 1 FROM ru_usn_lot_event e WHERE e.org_id=c.org_id AND e.source_line_id=c.id AND e.lot_lattice_id=$3)) LIMIT 1",vec![org.into(),req.source_line_id.as_str().into(),lot_id.as_str().into()]).await?.is_empty()
    } else {
        false
    };
    let row = json!({"category":a.expense_category,"root_cost_lot_id":root,"event_date":date,"is_received_in_stock":received.is_some(),
        "qty_rec_micro":QtyMicro(totals.received),"sold_qty_cum_micro":QtyMicro(totals.sold),"written_off_qty_micro":QtyMicro(totals.shortage),
        "cost_net":money(totals.net)?,"input_vat":money(totals.vat)?,"paid_cum":money(totals.paid)?,"recognized_net":money(recognized_net)?,"recognized_vat":money(recognized_vat)?,
        "vat_kudir_mode":previous_mode,"cut_to_full_credit":cut,"recognized":money(recognized_net)?,"accepted_cost":money(gross)?,
        "accepted_on":received,"paid_on":paid,"commissioned_on":received.filter(|_| !linked),"paid_cost":money(totals.paid.min(gross))?,"useful_life_months":a.useful_life_months,
        "pre_transition_asset":a.pre_transition_asset,"transition_on":a.transition_on,"disposed_on":a.disposed_on,"recapture_start_on":received});
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Plan {
        Expense(Expense),
        Cut(vat_cut::Cut),
    }
    let plan: Vec<Plan> = pack
        .run(
            db,
            host,
            ctx,
            now,
            "RU_USN_KUDIR_LATTICE",
            json!({"rows":[row]}),
        )
        .await?;
    let mut expenses = Vec::new();
    let mut transfer = None;
    for step in plan {
        match step {
            Plan::Expense(d) => expenses.push(d),
            Plan::Cut(c)
                if cut
                    && transfer.is_none()
                    && c.category == kind
                    && c.root_cost_lot_id == a.root_cost_lot_id
                    && c.operation_date == date
                    && c.purchase_book_vat.currency.as_str() == ccy
                    && c.purchase_book_vat.minor >= 0 =>
            {
                transfer = Some(c)
            }
            _ => return Err(invalid("unexpected VAT transfer")),
        }
    }
    if cut != transfer.is_some() {
        return Err(invalid("missing VAT transfer"));
    }
    for delta in &expenses {
        if delta.root_cost_lot_id != a.root_cost_lot_id
            || delta.recognized.currency.as_str() != ccy
            || delta.expense_gr5.currency.as_str() != ccy
        {
            return Err(invalid("expense outside source lot or currency"));
        }
        let target = match delta.category.as_str() {
            "INPUT_VAT_PP8" => &mut recognized_vat,
            "GOODS_COST_PP23" | "SERVICE_MAT_EXPENSE" | "FA_QUARTERLY_SHARE" => &mut recognized_net,
            _ => return Err(invalid("unexpected expense category")),
        };
        if target.checked_add(delta.expense_gr5.minor) != Some(delta.recognized.minor) {
            return Err(invalid("inconsistent cumulative expense"));
        }
        *target = delta.recognized.minor;
        if delta.operation_date != date {
            open_period(db, ctx, unit, &delta.operation_date.to_string()).await?;
        }
    }
    if let Some(c) = transfer {
        if c.recognized_vat != money(recognized_vat)? {
            return Err(invalid("recognized VAT differs from cut ceiling"));
        }
        vat_cut::claim(db, ctx, &lot_id, unit, &c, now).await?;
    }
    let saved = db
        .execute(
            SAVE,
            vec![
                org.into(),
                lot_id.as_str().into(),
                lot_unit.as_str().into(),
                root.into(),
                a.item_variant_id.as_str().into(),
                ccy.into(),
                rev.into(),
                received.unwrap_or_default().into(),
                Param::Bool(received.is_some()),
                totals.received.into(),
                totals.sold.into(),
                totals.shortage.into(),
                totals.net.into(),
                totals.vat.into(),
                gross.into(),
                totals.paid.into(),
                recognized_net.into(),
                recognized_vat.into(),
                vat_mode.into(),
                a.expense_category.as_str().into(),
                paid.unwrap_or_default().into(),
            ],
        )
        .await?;
    if saved != 1 {
        return Err(conflict("stale lot revision"));
    }
    let event = TaxId::generate();
    db.execute(
        APPEND,
        vec![
            org.into(),
            event.as_str().into(),
            lot_unit.as_str().into(),
            lot_id.as_str().into(),
            req.tax_event_id.as_str().into(),
            req.source_entry_id.as_str().into(),
            req.source_line_id.as_str().into(),
            event_date.into(),
            rev.into(),
            kind.into(),
            deltas.received.into(),
            deltas.sold.into(),
            deltas.shortage.into(),
            deltas.net.into(),
            deltas.vat.into(),
            deltas.paid.into(),
        ],
    )
    .await?;
    for delta in expenses {
        Line {
            unit: &lot_unit,
            lot: Some(&lot_id),
            event: req.tax_event_id.as_str(),
            source: req.source_entry_id.as_str(),
            currency: ccy,
            date: delta.operation_date,
            document: field(&source, "number")?,
            content: kind,
            category: &delta.category,
            income: 0,
            expense: delta.expense_gr5.minor,
            decision: None,
        }
        .insert(db, ctx)
        .await?;
    }
    receipt(event.as_str())
}
