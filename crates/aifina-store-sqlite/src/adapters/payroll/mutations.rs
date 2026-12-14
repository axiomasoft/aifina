//! SQLite 3.54+ STRICT write mutations and sensitive GL posting for `configs/payroll`.

use std::collections::BTreeMap;

use aifina_core::{
    Money, PrefixedUlid, ProblemDetails, QtyMicro, canonicalize_jcs_string,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::application::posting_pipeline::PostingPipeline;
use aifina_ledger::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use aifina_ledger::domain::dimensions::HotDimensionSlots;
use aifina_ledger::domain::journal::{
    JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ports::ports::payroll::{
    PayrollRepoMutation, PayrollRepoReceipt, SensitivePayrollPosting,
};
use futures_util::FutureExt;
use rusqlite::{OptionalExtension, params};

use crate::adapters::coa::SqliteCoaRepository;
use crate::adapters::journal::Repository as SqliteJournalRepo;

use super::{SqlitePayrollRepo, db_err};

const INSERT_EVENT: &str = "INSERT INTO hr_efs1_outbox (id,org_id,employment_id,signed_event_id,\
                     event_code,gph_trauma_insured,event_date,statutory_deadline_ts,status,xml_vaulter_ref,created_at) \
                     VALUES (?1,?2,?3,?4,?5,CASE WHEN ?5='GPH_END' THEN
                     (SELECT CASE WHEN count(*)=1 THEN max(gph_trauma_insured) END FROM hr_efs1_outbox
                      WHERE org_id=?2 AND employment_id=?3 AND event_code='GPH_START')
                     ELSE ?6 END,?7,?8,?9,?10,?11)";

fn post_sensitive_gl(
    repo: &mut SqlitePayrollRepo<'_>,
    p: &SensitivePayrollPosting,
    now_ms: i64,
) -> Result<PayrollRepoReceipt, ProblemDetails> {
    let sl = TemporalSlice {
        valid_on: p.occurred_on,
        known_at_ms: now_ms,
    };
    let mut coa = SqliteCoaRepository::new(repo.conn);
    let dr_v = coa
        .resolve_account_by_code(repo.ctx, BookScope::Rsbu, &p.debit_account_code, sl)
        .now_or_never()
        .ok_or_else(|| db_err("sync yield"))??
        .ok_or_else(|| {
            db_err(format!(
                "missing payroll debit account `{}`",
                p.debit_account_code
            ))
        })?;
    let cr_v = coa
        .resolve_account_by_code(repo.ctx, BookScope::Rsbu, &p.credit_account_code, sl)
        .now_or_never()
        .ok_or_else(|| db_err("sync yield"))??
        .ok_or_else(|| {
            db_err(format!(
                "missing payroll credit account `{}`",
                p.credit_account_code
            ))
        })?;
    let m = Money::new(p.amount_minor, p.currency).map_err(db_err)?;
    let zero_m = Money::new(0, p.currency).map_err(db_err)?;
    let dr_nu = if dr_v.is_tax_tracked { m } else { zero_m };
    let cr_nu = if cr_v.is_tax_tracked { m } else { zero_m };
    let pair_nu = if dr_nu.minor != 0 { dr_nu } else { cr_nu };
    let d = p.occurred_on.inner();
    let qtr = format!("{:04}-Q{}", d.year(), (d.month() - 1) / 3 + 1);
    let slots_for = |av: &AccountVersion| {
        let req = |k: &str| {
            av.subkonto_schema
                .required_dims
                .iter()
                .any(|d| d.as_str() == k)
        };
        HotDimensionSlots {
            party_id: req("PARTY").then(|| p.party_id.clone()).flatten(),
            contract_id: req("CONTRACT").then(|| p.contract_id.clone()).flatten(),
            direction_id: p.direction_id.clone(),
            article_id: p.article_id.clone(),
            open_item_id: None,
        }
    };
    let mk = |av: &AccountVersion, side: LegSide, nu_m: Money| JournalLine {
        leg: LegInput {
            account_version_id: av.id.clone(),
            side,
            amount: m,
            base_amount: m,
            hot_slots: slots_for(av),
            extra_dims: BTreeMap::new(),
        },
        nu_amount: nu_m,
        qty_micro: QtyMicro(0),
        dimension_set_id: None,
        pbu18_origin: None,
        tax_diff_code: None,
        tax_calculation_id: None,
    };
    let group = PostingGroup {
        document_id: None,
        economic_date: p.occurred_on,
        doc_signed_on: p.occurred_on,
        edo_received_on: None,
        occurred_on: p.occurred_on,
        tax_period_nu: (dr_nu.minor != 0 || cr_nu.minor != 0).then_some(qtr),
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: p.currency,
        recon_bridge_code: ReconBridgeCode::ValuationPolicyDiff,
        entries: vec![JournalEntry {
            book_code: BookScope::Rsbu,
            occurred_on: None,
            lines: vec![
                mk(&dr_v, LegSide::Debit, dr_nu),
                mk(&cr_v, LegSide::Credit, cr_nu),
            ],
            pairs: vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: m,
                nu_amount: pair_nu,
            }],
        }],
    };
    repo.group_seq += 1;
    let entry_key = format!("{}:{}", repo.idempotency, repo.group_seq);
    let mut jrepo = SqliteJournalRepo {
        conn: repo.conn,
        ctx: repo.ctx,
        now: now_ms,
        soft_override: false,
        request_hash: repo.req_hash.clone(),
        key: &entry_key,
    };
    let sealed = PostingPipeline::commit_sensitive_payroll(
        &mut jrepo,
        group,
        Some(p.description.clone()),
        now_ms,
    )
    .now_or_never()
    .ok_or_else(|| db_err("sync yield"))??;
    Ok(PayrollRepoReceipt::Entry(sealed.identities[0].id.clone()))
}

pub(super) fn execute_mutation(
    repo: &mut SqlitePayrollRepo<'_>,
    m: PayrollRepoMutation,
    now_ms: i64,
) -> Result<PayrollRepoReceipt, ProblemDetails> {
    let org = repo.ctx.org_id.as_str();
    match m {
        PayrollRepoMutation::InsertVaultAndPerson(mut v, p) => {
            let (bundle, op, arch) = super::settlement::prepare_hr_subject_bundle(
                repo.keyring,
                &repo.ctx.org_id,
                v.subject_id.as_str(),
                repo.hire_pii.as_ref(),
                now_ms,
            )?;
            crate::pii_vault_sqlite::mutations::insert_bundle_in_tx(
                repo.conn,
                &bundle.subject,
                &bundle.keys,
                &bundle.ciphers,
                &bundle.blind_indexes,
            )
            .map_err(db_err)?;
            (v.operational_pii_ciphertext, v.statutory_archive_ciphertext) = (op, arch);
            repo.conn
                .execute(
                    "INSERT INTO hr_pii_vault (id,org_id,subject_id,snils_hmac_sha256_hex,\
                     inn_hmac_sha256_hex,operational_pii_ciphertext,statutory_archive_ciphertext,\
                     archive_lock_state,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![
                        v.id.as_str(),
                        org,
                        v.subject_id.as_str(),
                        v.snils_hmac_sha256_hex,
                        v.inn_hmac_sha256_hex,
                        v.operational_pii_ciphertext,
                        v.statutory_archive_ciphertext,
                        v.archive_lock_state,
                        now_ms,
                    ],
                )
                .map_err(db_err)?;
            repo.conn
                .execute(
                    "INSERT INTO hr_person (id,org_id,hr_pii_vault_id,snils_blind_idx,\
                     inn_blind_idx,tax_residency_kind,is_eio_director,children_deduction_spec_jcs,created_at) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![
                        p.id.as_str(), org, p.hr_pii_vault_id.as_str(), p.snils_blind_idx,
                        p.inn_blind_idx, p.tax_residency_kind, i64::from(p.is_eio_director),
                        p.children_deduction_spec_jcs, now_ms,
                    ],
                )
                .map_err(db_err)?;
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::InsertStaffingSlot(s) => {
            repo.conn
                .execute(
                    "INSERT INTO hr_staffing_slot (id,org_id,direction_id,position_title,\
                     okz_code_5,sout_hazard_class,fte_limit_bps,base_salary_minor,is_active,created_at) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                    params![
                        s.id.as_str(), org, s.direction_id.as_str(), s.position_title,
                        s.okz_code_5, s.sout_hazard_class, s.fte_limit_bps, s.base_salary_minor,
                        i64::from(s.is_active), now_ms,
                    ],
                )
                .map_err(db_err)?;
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::InsertEmploymentAndEfs1(e, f) => {
            let slot_direction: Option<String> =
                if let Some(slot) = &e.staffing_slot_id {
                    Some(repo.conn.query_row(
                    "SELECT direction_id FROM hr_staffing_slot WHERE org_id=?1 AND id=?2
                     AND (?3='*' OR instr(',' || ?3 || ',', ',' || direction_id || ',') > 0)",
                    params![org, slot.as_str(), repo.ctx.visible_direction_ids], |r| r.get(0),
                ).optional().map_err(db_err)?.ok_or_else(|| db_err("ERR_HR_SLOT_NOT_FOUND"))?)
                } else {
                    None
                };
            repo.conn
                .execute(
                    "INSERT INTO hr_employment (id,org_id,person_id,staffing_slot_id,direction_id,\
                     employment_kind,fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,\
                     is_executive_secret,hired_on,terminated_on,created_at) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                    params![
                        e.id.as_str(),
                        org,
                        e.person_id.as_str(),
                        e.staffing_slot_id.as_ref().map(PrefixedUlid::as_str),
                        slot_direction.as_deref().unwrap_or(e.direction_id.as_str()),
                        e.employment_kind,
                        e.fte_fraction_bps,
                        e.rk_statutory_bps,
                        e.sn_statutory_bps,
                        i64::from(e.is_executive_secret),
                        e.hired_on.to_string(),
                        e.terminated_on.map(|d| d.to_string()),
                        now_ms,
                    ],
                )
                .map_err(db_err)?;
            if let (Some(slot), Some(direction)) = (&e.staffing_slot_id, slot_direction) {
                let id = PrefixedUlid::generate("occ").map_err(db_err)?;
                let interval = ValidInterval {
                    valid_from: e.hired_on,
                    valid_to: e.terminated_on,
                };
                // A same-day exit has no current version. A self-link records its retirement.
                let empty = interval.valid_to == Some(interval.valid_from);
                repo.conn
                    .execute(
                        "INSERT INTO hr_position_occupancy
                        (org_id,id,employment_id,staffing_slot_id,direction_id,fte_fraction_bps,
                         valid_from,valid_to,recorded_at,superseded_by_id,superseded_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                        params![
                            org,
                            id.as_str(),
                            e.id.as_str(),
                            slot.as_str(),
                            direction,
                            e.fte_fraction_bps,
                            interval.valid_from.to_string(),
                            interval.valid_to.filter(|_| !empty).map(|d| d.to_string()),
                            now_ms,
                            empty.then_some(id.as_str()),
                            empty.then_some(now_ms)
                        ],
                    )
                    .map_err(db_err)?;
            }
            repo.conn
                .execute(
                    INSERT_EVENT,
                    params![
                        f.id.as_str(),
                        org,
                        f.employment_id.as_str(),
                        f.signed_event_id,
                        f.event_code,
                        i64::from(f.gph_trauma_insured),
                        f.event_date.to_string(),
                        f.statutory_deadline_ts,
                        f.status,
                        f.xml_vaulter_ref,
                        now_ms,
                    ],
                )
                .map_err(db_err)?;
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::TerminateEmploymentAndEfs1(eid, term, f) => {
            let changed = repo.conn.execute("UPDATE hr_employment SET terminated_on=?3
                 WHERE org_id=?1 AND id=?2 AND terminated_on IS NULL
                   AND (staffing_slot_id IS NULL OR EXISTS (
                        SELECT 1 FROM hr_staffing_slot s WHERE s.org_id=?1 AND s.id=hr_employment.staffing_slot_id
                          AND (?4='*' OR instr(',' || ?4 || ',', ',' || s.direction_id || ',') > 0)))
                   AND (?4='*' OR instr(',' || ?4 || ',', ',' || direction_id || ',') > 0)",
            params![org, eid.as_str(), term.to_string(), repo.ctx.visible_direction_ids]).map_err(db_err)?;
            if changed != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.hr.employment_not_open",
                    "No authorized open employment matches this order.",
                )
                .with_status(409));
            }
            let successor = PrefixedUlid::generate("occ").map_err(db_err)?;
            // Always retire the old version into a distinct successor. A same-day
            // exit inserts the same already-retired marker as an empty initial hire.
            // No current interval remains and the SDK forbids self-links on UPDATE.
            repo.conn.execute("UPDATE hr_position_occupancy
                 SET superseded_at=?3, superseded_by_id=?4
                 WHERE org_id=?1 AND employment_id=?2 AND valid_to IS NULL AND superseded_by_id IS NULL",
            params![org, eid.as_str(), now_ms, successor.as_str()]).map_err(db_err)?;
            repo.conn
                .execute(
                    "INSERT INTO hr_position_occupancy
                    (org_id,id,employment_id,staffing_slot_id,direction_id,fte_fraction_bps,
                     valid_from,valid_to,recorded_at,superseded_by_id,superseded_at)
                 SELECT org_id,?3,employment_id,staffing_slot_id,direction_id,fte_fraction_bps,
                        valid_from,NULLIF(?4,valid_from),?5,
                        CASE WHEN valid_from=?4 THEN ?3 END,
                        CASE WHEN valid_from=?4 THEN ?5 END FROM hr_position_occupancy
                 WHERE org_id=?1 AND employment_id=?2 AND superseded_by_id=?3",
                    params![
                        org,
                        eid.as_str(),
                        successor.as_str(),
                        term.to_string(),
                        now_ms
                    ],
                )
                .map_err(db_err)?;
            repo.conn
                .execute(
                    INSERT_EVENT,
                    params![
                        f.id.as_str(),
                        org,
                        f.employment_id.as_str(),
                        f.signed_event_id,
                        f.event_code,
                        i64::from(f.gph_trauma_insured),
                        f.event_date.to_string(),
                        f.statutory_deadline_ts,
                        f.status,
                        f.xml_vaulter_ref,
                        now_ms,
                    ],
                )
                .map_err(db_err)?;
            let open: i64 = repo.conn.query_row(
                "SELECT COUNT(*) FROM hr_employment e WHERE e.org_id=?1 AND e.terminated_on IS NULL \
                 AND e.person_id=(SELECT person_id FROM hr_employment WHERE org_id=?1 AND id=?2)",
                params![org, eid.as_str()], |r| r.get(0)).map_err(db_err)?;
            if open == 0 {
                let pack: Option<String> = repo.conn.query_row(
                    "SELECT pack_data_jcs FROM tax_pack_install WHERE tenant_id=?1 AND org_id=?2 \
                     AND status='ACTIVE' AND installed_at_ms<=?3 AND pack_data_jcs LIKE '%payroll_retention%' LIMIT 1",
                    params![repo.ctx.tenant_id.as_str(), org, now_ms], |r| r.get(0)).optional().unwrap_or(None);
                let (state, basis, until) =
                    super::settlement::resolve_termination_retention(pack.as_deref(), term)?;
                if let Some((vid, sid)) = repo.conn.query_row(
                    "SELECT v.id, v.subject_id FROM hr_pii_vault v JOIN hr_person p ON p.org_id=v.org_id AND p.hr_pii_vault_id=v.id \
                     JOIN hr_employment e ON e.org_id=p.org_id AND e.person_id=p.id WHERE e.org_id=?1 AND e.id=?2",
                    params![org, eid.as_str()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().map_err(db_err)? {
                    repo.conn.execute("UPDATE hr_pii_vault SET archive_lock_state=?3, updated_at=?4 WHERE org_id=?1 AND id=?2", params![org, vid, state, now_ms]).map_err(db_err)?;
                    let _ = repo.conn.execute(
                        "UPDATE pii_vault_subject SET vault_status='RESTRICTED_LEGAL_HOLD', max_retention_basis=?3, \
                         effective_retain_until=CASE WHEN effective_retain_until IS NULL OR effective_retain_until<?4 THEN ?4 ELSE effective_retain_until END \
                         WHERE org_id=?1 AND id=?2 AND vault_status<>'CRYPTO_SHREDDED'",
                        params![org, sid, basis.as_sql(), until]);
                }
            }
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::InsertPayRegisterRow(r) => {
            repo.conn
                .execute(
                    "INSERT INTO pay_calc_register (id,org_id,person_id,employment_id,direction_id,\
                     in_period_month,for_period_month,for_start_date,for_end_date,component_class,\
                     component_code,priority_band,pit_income_code,pit_base_group,is_retro_delta,\
                     retro_reason,is_superseded,displaces_entry_id,worked_days_milli,amount_minor,\
                     is_sensitive_entry,source_import_key,source_import_digest,posted_entry_id,created_at) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)",
                    params![
                        r.id.as_str(), org, r.person_id.as_str(), r.employment_id.as_str(),
                        r.direction_id.as_ref().map(PrefixedUlid::as_str),
                        r.in_period_month, r.for_period_month, r.for_start_date.to_string(),
                        r.for_end_date.to_string(), r.component_class, r.component_code,
                        i64::from(r.priority_band), r.pit_income_code, r.pit_base_group,
                        i64::from(r.is_retro_delta), r.retro_reason, i64::from(r.is_superseded),
                        r.displaces_entry_id.as_ref().map(PrefixedUlid::as_str),
                        r.worked_days_milli, r.amount_minor, i64::from(r.is_sensitive_entry),
                        r.source_import_key, r.source_import_digest,
                        r.posted_entry_id.as_ref().map(|e| e.as_str().to_owned()), now_ms,
                    ],
                )
                .map_err(db_err)?;
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::PostSensitiveEntry(p) => post_sensitive_gl(repo, &p, now_ms),
        PayrollRepoMutation::StoreVerifiedNpdReceipt(rec) => {
            let jcs = canonicalize_jcs_string(&rec).map_err(db_err)?;
            let n = repo.conn.execute("INSERT INTO pay_npd_receipt(org_id,id,fns_receipt_uuid,confirmation_jcs) VALUES (?1,?2,lower(?3),?4) ON CONFLICT (org_id, fns_receipt_uuid) DO NOTHING",params![org,rec.id.as_str(),&rec.receipt_uuid,&jcs]).map_err(db_err)?;
            if n != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.npd_receipt_already_confirmed",
                    "NPD receipt UUID already confirmed for this organization",
                )
                .with_status(409));
            }
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::MarkNpdReceiptConsumed(cid, rid) => {
            let n = repo.conn.execute("UPDATE pay_npd_receipt SET consumed_by_register_id=?3 WHERE org_id=?1 AND id=?2 AND consumed_by_register_id IS NULL",params![org,cid.as_str(),rid.as_str()]).map_err(db_err)?;
            if n != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.npd_receipt_already_consumed",
                    "ERR_NPD_RECEIPT_ALREADY_CONSUMED",
                )
                .with_status(409));
            }
            Ok(PayrollRepoReceipt::Ack)
        }
        PayrollRepoMutation::MarkEfs1SignedSent(fid, vref) => {
            let n = repo
                .conn
                .execute(
                    "UPDATE hr_efs1_outbox SET status='SIGNED_SENT', xml_vaulter_ref=?3 \
                     WHERE org_id=?1 AND id=?2 AND status='QUEUED' \
                    AND EXISTS (SELECT 1 FROM hr_efs1_delivery_claim WHERE org_id=?1 AND id=?2 \
                       AND xml_vaulter_ref=?3 AND idempotency_key=?4 AND actor_id=?5 AND delivery_jcs IS NOT NULL)",
                    params![org, fid.as_str(), vref, repo.idempotency, repo.ctx.actor_id.as_str()],
                )
                .map_err(db_err)?;
            if n != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.efs1_not_queued",
                    format!("EFS-1 outbox row `{fid}` missing or not in QUEUED status"),
                )
                .with_status(409));
            }
            Ok(PayrollRepoReceipt::Ack)
        }
    }
}
