//! SQLite 3.54+ STRICT `RuVatDispatchPort` + atomic cap & advance-ledger mutations.

use aifina_core::{BusinessDate, Money, PartyId, PrefixedUlid, ProblemDetails, TaxId};
use aifina_pack_ru_connector::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatPackConfig,
};
use aifina_pack_ru_connector::vat::dispatch_dto::RuVatDispatchPort;
use rusqlite::{OptionalExtension, params};

use super::books::{SqliteRuVatRepo, adv_kind_str, db_err, mk_money, parse_adv_kind};

pub(super) async fn claim_cap(
    repo: &mut SqliteRuVatRepo<'_>,
    inv_id: &TaxId,
    claim_minor: i64,
    updated_at_ms: i64,
) -> Result<RuVatDeductionCap, ProblemDetails> {
    let cap = repo.load_deduction_cap(inv_id).await?.ok_or_else(|| {
        ProblemDetails::from_code("aifina.tax.cap_not_found", "cap missing").with_status(404)
    })?;
    if cap.no_partial_split && claim_minor < cap.orig_vat.minor {
        return Err(ProblemDetails::from_code(
            "aifina.tax.vat_os_partial_deduction_forbidden",
            "partial OS/NMA deduction forbidden",
        )
        .with_status(422));
    }
    let next = cap
        .cum_deducted
        .minor
        .checked_add(claim_minor)
        .ok_or_else(|| db_err("ovf"))?;
    if next > cap.orig_vat.minor {
        return Err(ProblemDetails::from_code(
            "aifina.tax.vat_deduction_cap_exceeded",
            format!("cum {next} > orig {}", cap.orig_vat.minor),
        )
        .with_status(422));
    }
    let n = repo
        .conn
        .execute(
            "UPDATE ru_vat_deduction_cap \
             SET cum_deducted_minor = cum_deducted_minor + ?3, updated_at_ms = ?4 \
             WHERE org_id = ?1 AND vat_invoice_id = ?2 AND cum_deducted_minor + ?3 <= orig_vat_minor",
            params![
                repo.ctx.org_id.as_str(),
                inv_id.as_str(),
                claim_minor,
                updated_at_ms
            ],
        )
        .map_err(db_err)?;
    if n != 1 {
        return Err(ProblemDetails::from_code(
            "aifina.tax.vat_deduction_cap_exceeded",
            "deduction cap exceeded",
        )
        .with_status(422));
    }
    Ok(RuVatDeductionCap {
        cum_deducted: Money::new(next, cap.orig_vat.currency).map_err(db_err)?,
        updated_at_ms,
        ..cap
    })
}

pub(super) fn upsert_advance(
    repo: &SqliteRuVatRepo<'_>,
    r: &RuVatAdvanceLedgerRow,
) -> Result<(), ProblemDetails> {
    repo.conn
        .execute(
            "INSERT INTO ru_vat_advance_ledger \
             (id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,\
              orig_vat_minor,open_vat_minor,updated_at_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) \
             ON CONFLICT (org_id,ledger_kind,vat_invoice_id) \
             DO UPDATE SET open_vat_minor=excluded.open_vat_minor,updated_at_ms=excluded.updated_at_ms",
            params![
                r.id.as_str(),
                r.org_id.as_str(),
                adv_kind_str(r.ledger_kind),
                r.vat_invoice_id.as_str(),
                r.open_item_id.as_ref().map(PrefixedUlid::as_str),
                r.party_id.as_str(),
                r.orig_vat.currency.as_str(),
                r.orig_vat.minor,
                r.open_vat.minor,
                r.updated_at_ms,
            ],
        )
        .map_err(db_err)?;
    Ok(())
}

impl RuVatDispatchPort for SqliteRuVatRepo<'_> {
    async fn load_active_ru_pack(&mut self) -> Result<RuVatPackConfig, ProblemDetails> {
        let row = self
            .conn
            .query_row(
                "SELECT i.pack_data_jcs, i.manifest_jcs FROM tax_pack_install i \
                 JOIN tax_jurisdiction j ON j.id = i.jurisdiction_id \
                 WHERE i.org_id=?1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE' \
                 ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1",
                params![self.ctx.org_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>("pack_data_jcs")?,
                        r.get::<_, String>("manifest_jcs")?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.tax.pack_not_installed",
                    "active signed RU VAT .atcp pack not installed",
                )
                .with_status(422)
            })?;
        RuVatPackConfig::from_installed_pack_data(&row.0, &row.1)
    }

    async fn init_deduction_cap(&mut self, c: &RuVatDeductionCap) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO ru_vat_deduction_cap \
                 (id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,\
                  window_expires_on,no_partial_split,updated_at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    c.id.as_str(),
                    c.org_id.as_str(),
                    c.vat_invoice_id.as_str(),
                    c.orig_vat.currency.as_str(),
                    c.orig_vat.minor,
                    c.cum_deducted.minor,
                    c.window_expires_on.to_string(),
                    i64::from(c.no_partial_split),
                    c.updated_at_ms,
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn load_deduction_cap(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatDeductionCap>, ProblemDetails> {
        let row = self
            .conn
            .query_row(
                "SELECT id,currency_code,orig_vat_minor,cum_deducted_minor,\
                        window_expires_on,no_partial_split,updated_at_ms \
                 FROM ru_vat_deduction_cap WHERE org_id=?1 AND vat_invoice_id=?2",
                params![self.ctx.org_id.as_str(), inv_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>("id")?,
                        r.get::<_, String>("currency_code")?,
                        r.get::<_, i64>("orig_vat_minor")?,
                        r.get::<_, i64>("cum_deducted_minor")?,
                        r.get::<_, String>("window_expires_on")?,
                        r.get::<_, i64>("no_partial_split")?,
                        r.get::<_, i64>("updated_at_ms")?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some(t) = row else { return Ok(None) };
        Ok(Some(RuVatDeductionCap {
            id: TaxId::parse(&t.0).map_err(db_err)?,
            org_id: self.ctx.org_id.clone(),
            vat_invoice_id: inv_id.clone(),
            orig_vat: mk_money(t.2, &t.1)?,
            cum_deducted: mk_money(t.3, &t.1)?,
            window_expires_on: BusinessDate::parse(&t.4).map_err(db_err)?,
            no_partial_split: t.5 != 0,
            updated_at_ms: t.6,
        }))
    }

    async fn clear_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
        clear_minor: i64,
        updated_at_ms: i64,
    ) -> Result<RuVatAdvanceLedgerRow, ProblemDetails> {
        let ks = adv_kind_str(kind);
        let row = self
            .conn
            .query_row(
                "SELECT id,ledger_kind,open_item_id,party_id,currency_code,orig_vat_minor,open_vat_minor \
                 FROM ru_vat_advance_ledger WHERE org_id=?1 AND ledger_kind=?2 AND vat_invoice_id=?3",
                params![self.ctx.org_id.as_str(), ks, inv_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>("id")?,
                        r.get::<_, String>("ledger_kind")?,
                        r.get::<_, Option<String>>("open_item_id")?,
                        r.get::<_, String>("party_id")?,
                        r.get::<_, String>("currency_code")?,
                        r.get::<_, i64>("orig_vat_minor")?,
                        r.get::<_, i64>("open_vat_minor")?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.tax.advance_ledger_not_found",
                    "advance ledger missing",
                )
                .with_status(404)
            })?;
        if clear_minor <= 0 || row.6 < clear_minor {
            return Err(ProblemDetails::from_code(
                "aifina.tax.advance_vat_overdraft",
                format!("clear {clear_minor} > open {}", row.6),
            )
            .with_status(422));
        }
        let n = self
            .conn
            .execute(
                "UPDATE ru_vat_advance_ledger \
                 SET open_vat_minor = open_vat_minor - ?4, updated_at_ms = ?5 \
                 WHERE org_id=?1 AND ledger_kind=?2 AND vat_invoice_id=?3 AND open_vat_minor >= ?4",
                params![
                    self.ctx.org_id.as_str(),
                    ks,
                    inv_id.as_str(),
                    clear_minor,
                    updated_at_ms
                ],
            )
            .map_err(db_err)?;
        if n != 1 {
            return Err(
                ProblemDetails::from_code("aifina.tax.advance_vat_overdraft", "overdraft")
                    .with_status(422),
            );
        }
        Ok(RuVatAdvanceLedgerRow {
            id: TaxId::parse(&row.0).map_err(db_err)?,
            org_id: self.ctx.org_id.clone(),
            ledger_kind: parse_adv_kind(&row.1)?,
            vat_invoice_id: inv_id.clone(),
            open_item_id: row
                .2
                .map(|s| PrefixedUlid::parse(&s).map_err(db_err))
                .transpose()?,
            party_id: PartyId::parse(&row.3).map_err(db_err)?,
            orig_vat: mk_money(row.5, &row.4)?,
            open_vat: mk_money(row.6 - clear_minor, &row.4)?,
            updated_at_ms,
        })
    }
}
