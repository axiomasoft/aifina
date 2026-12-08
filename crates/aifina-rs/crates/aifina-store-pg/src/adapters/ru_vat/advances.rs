//! PostgreSQL 19 `RuVatDispatchPort` + atomic cap & advance-ledger mutations.

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PartyId, PrefixedUlid, ProblemDetails, TaxId,
};
use aifina_pack_ru_connector::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatPackConfig,
};
use aifina_pack_ru_connector::vat::dispatch_dto::RuVatDispatchPort;
use sqlx::Row;

use super::books::{PgRuVatRepo, adv_kind_str, db_err, mk_money, parse_adv_kind};

pub(super) async fn claim_cap(
    repo: &mut PgRuVatRepo<'_>,
    inv_id: &TaxId,
    claim_minor: i64,
    updated_at_ms: i64,
) -> Result<RuVatDeductionCap, ProblemDetails> {
    let org = repo.ctx.org_id.as_str();
    let locked = sqlx::query(
        "SELECT id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,\
                window_expires_on,no_partial_split,updated_at_ms \
         FROM public.ru_vat_deduction_cap WHERE org_id=$1 AND vat_invoice_id=$2 FOR UPDATE",
    )
    .bind(org)
    .bind(inv_id.as_str())
    .fetch_optional(&mut *repo.conn)
    .await
    .map_err(db_err)?
    .ok_or_else(|| {
        ProblemDetails::from_code("aifina.tax.cap_not_found", "cap missing").with_status(404)
    })?;
    let orig: i64 = locked.try_get("orig_vat_minor").map_err(db_err)?;
    let cum: i64 = locked.try_get("cum_deducted_minor").map_err(db_err)?;
    let no_split: bool = locked.try_get("no_partial_split").map_err(db_err)?;
    if no_split && claim_minor < orig {
        return Err(ProblemDetails::from_code(
            "aifina.tax.vat_os_partial_deduction_forbidden",
            "partial OS/NMA deduction forbidden",
        )
        .with_status(422));
    }
    let next_cum = cum
        .checked_add(claim_minor)
        .ok_or_else(|| db_err("cap overflow"))?;
    if next_cum > orig {
        return Err(ProblemDetails::from_code(
            "aifina.tax.vat_deduction_cap_exceeded",
            format!("cum {next_cum} > orig {orig}"),
        )
        .with_status(422));
    }
    let res = sqlx::query(
        "UPDATE public.ru_vat_deduction_cap \
         SET cum_deducted_minor = cum_deducted_minor + $3, updated_at_ms = $4 \
         WHERE org_id = $1 AND vat_invoice_id = $2 AND cum_deducted_minor + $3 <= orig_vat_minor",
    )
    .bind(org)
    .bind(inv_id.as_str())
    .bind(claim_minor)
    .bind(updated_at_ms)
    .execute(&mut *repo.conn)
    .await
    .map_err(db_err)?;
    if res.rows_affected() != 1 {
        return Err(ProblemDetails::from_code(
            "aifina.tax.vat_deduction_cap_exceeded",
            "concurrent deduction ceiling exceeded",
        )
        .with_status(422));
    }
    let ccy: String = locked.try_get("currency_code").map_err(db_err)?;
    Ok(RuVatDeductionCap {
        id: TaxId::parse(&locked.try_get::<String, _>("id").map_err(db_err)?).map_err(db_err)?,
        org_id: repo.ctx.org_id.clone(),
        vat_invoice_id: inv_id.clone(),
        orig_vat: mk_money(orig, &ccy)?,
        cum_deducted: mk_money(next_cum, &ccy)?,
        window_expires_on: BusinessDate::parse(
            &locked
                .try_get::<String, _>("window_expires_on")
                .map_err(db_err)?,
        )
        .map_err(db_err)?,
        no_partial_split: no_split,
        updated_at_ms,
    })
}

pub(super) async fn upsert_advance(
    repo: &mut PgRuVatRepo<'_>,
    r: &RuVatAdvanceLedgerRow,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "INSERT INTO public.ru_vat_advance_ledger \
         (id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,\
          orig_vat_minor,open_vat_minor,updated_at_ms) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) \
         ON CONFLICT (org_id,ledger_kind,vat_invoice_id) \
         DO UPDATE SET open_vat_minor=EXCLUDED.open_vat_minor,updated_at_ms=EXCLUDED.updated_at_ms",
    )
    .bind(r.id.as_str())
    .bind(r.org_id.as_str())
    .bind(adv_kind_str(r.ledger_kind))
    .bind(r.vat_invoice_id.as_str())
    .bind(r.open_item_id.as_ref().map(PrefixedUlid::as_str))
    .bind(r.party_id.as_str())
    .bind(r.orig_vat.currency.as_str())
    .bind(r.orig_vat.minor)
    .bind(r.open_vat.minor)
    .bind(r.updated_at_ms)
    .execute(&mut *repo.conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

impl RuVatDispatchPort for PgRuVatRepo<'_> {
    async fn load_active_ru_pack(&mut self) -> Result<RuVatPackConfig, ProblemDetails> {
        let row = sqlx::query(
            "SELECT i.pack_data_jcs, i.manifest_jcs FROM public.tax_pack_install i \
             JOIN public.tax_jurisdiction j ON j.id = i.jurisdiction_id \
             WHERE i.org_id=$1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE' \
             ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1",
        )
        .bind(self.ctx.org_id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.tax.pack_not_installed",
                "active signed RU VAT .atcp pack not installed",
            )
            .with_status(422)
        })?;
        let pd: String = row.try_get("pack_data_jcs").map_err(db_err)?;
        let mj: String = row.try_get("manifest_jcs").map_err(db_err)?;
        RuVatPackConfig::from_installed_pack_data(&pd, &mj)
    }

    async fn init_deduction_cap(&mut self, c: &RuVatDeductionCap) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.ru_vat_deduction_cap \
             (id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,\
              window_expires_on,no_partial_split,updated_at_ms) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(c.id.as_str())
        .bind(c.org_id.as_str())
        .bind(c.vat_invoice_id.as_str())
        .bind(c.orig_vat.currency.as_str())
        .bind(c.orig_vat.minor)
        .bind(c.cum_deducted.minor)
        .bind(c.window_expires_on.to_string())
        .bind(c.no_partial_split)
        .bind(c.updated_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn load_deduction_cap(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatDeductionCap>, ProblemDetails> {
        let row = sqlx::query(
            "SELECT id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,\
                    window_expires_on,no_partial_split,updated_at_ms \
             FROM public.ru_vat_deduction_cap WHERE org_id=$1 AND vat_invoice_id=$2 FOR UPDATE",
        )
        .bind(self.ctx.org_id.as_str())
        .bind(inv_id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let Some(r) = row else { return Ok(None) };
        let ccy: String = r.try_get("currency_code").map_err(db_err)?;
        Ok(Some(RuVatDeductionCap {
            id: TaxId::parse(&r.try_get::<String, _>("id").map_err(db_err)?).map_err(db_err)?,
            org_id: self.ctx.org_id.clone(),
            vat_invoice_id: inv_id.clone(),
            orig_vat: mk_money(r.try_get("orig_vat_minor").map_err(db_err)?, &ccy)?,
            cum_deducted: mk_money(r.try_get("cum_deducted_minor").map_err(db_err)?, &ccy)?,
            window_expires_on: BusinessDate::parse(
                &r.try_get::<String, _>("window_expires_on")
                    .map_err(db_err)?,
            )
            .map_err(db_err)?,
            no_partial_split: r.try_get("no_partial_split").map_err(db_err)?,
            updated_at_ms: r.try_get("updated_at_ms").map_err(db_err)?,
        }))
    }

    async fn clear_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
        clear_minor: i64,
        updated_at_ms: i64,
    ) -> Result<RuVatAdvanceLedgerRow, ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let ks = adv_kind_str(kind);
        let row = sqlx::query(
            "SELECT id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,\
                    orig_vat_minor,open_vat_minor \
             FROM public.ru_vat_advance_ledger \
             WHERE org_id=$1 AND ledger_kind=$2 AND vat_invoice_id=$3 FOR UPDATE",
        )
        .bind(org)
        .bind(ks)
        .bind(inv_id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.tax.advance_ledger_not_found", "ledger missing")
                .with_status(404)
        })?;
        let open: i64 = row.try_get("open_vat_minor").map_err(db_err)?;
        if clear_minor <= 0 || open < clear_minor {
            return Err(ProblemDetails::from_code(
                "aifina.tax.advance_vat_overdraft",
                format!("clear {clear_minor} > open {open}"),
            )
            .with_status(422));
        }
        let res = sqlx::query(
            "UPDATE public.ru_vat_advance_ledger \
             SET open_vat_minor = open_vat_minor - $4, updated_at_ms = $5 \
             WHERE org_id=$1 AND ledger_kind=$2 AND vat_invoice_id=$3 AND open_vat_minor >= $4",
        )
        .bind(org)
        .bind(ks)
        .bind(inv_id.as_str())
        .bind(clear_minor)
        .bind(updated_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        if res.rows_affected() != 1 {
            return Err(ProblemDetails::from_code(
                "aifina.tax.advance_vat_overdraft",
                "concurrent overdraft",
            )
            .with_status(422));
        }
        let ccy: String = row.try_get("currency_code").map_err(db_err)?;
        let cur = CurrencyCode::parse(&ccy).map_err(db_err)?;
        let oi: Option<String> = row.try_get("open_item_id").map_err(db_err)?;
        Ok(RuVatAdvanceLedgerRow {
            id: TaxId::parse(&row.try_get::<String, _>("id").map_err(db_err)?).map_err(db_err)?,
            org_id: self.ctx.org_id.clone(),
            ledger_kind: parse_adv_kind(&row.try_get::<String, _>("ledger_kind").map_err(db_err)?)?,
            vat_invoice_id: inv_id.clone(),
            open_item_id: oi
                .map(|s| PrefixedUlid::parse(&s).map_err(db_err))
                .transpose()?,
            party_id: PartyId::parse(&row.try_get::<String, _>("party_id").map_err(db_err)?)
                .map_err(db_err)?,
            orig_vat: Money::new(row.try_get("orig_vat_minor").map_err(db_err)?, cur)
                .map_err(db_err)?,
            open_vat: Money::new(open - clear_minor, cur).map_err(db_err)?,
            updated_at_ms,
        })
    }
}
