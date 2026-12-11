//! Fast in-memory SQLite `STRICT` smoke test (`§6b.2`) for `HLD-VGO-014`, RSBU immutability,
//! idempotent snapshot re-run (`prior_snapshot_reversal_id`), and DB CHECK/UNIQUE/FK barriers.

use aifina_core::{BusinessDate, CurrencyCode, OrgId, PrefixedUlid};
use aifina_ledger::domain::coa::{BookScope, LegSide};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use rusqlite::{Connection, params};

use super::{
    holding::{
        ERR_RSBU_WRITE_FORBIDDEN, EliminationLedgerLeg, EliminationPostInput, IcmrPairRow,
        MirrorDraftInput, PerimeterRow, create_mirror_draft, insert_icmr_pair,
        post_elimination_snapshot, query_consolidated_balances, rsbu_digest_blake3,
        upsert_perimeter,
    },
    schema_upgrade,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn id(p: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(p, 26, 0, n)?)
}
fn org(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn seed_acc(c: &Connection, o: &OrgId, n: u64, code: &str) -> Res<PrefixedUlid> {
    let (acc, ver) = (id("acc", n)?, id("acc", 100 + n)?);
    c.execute("INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) VALUES(?1,?2,1,?3,'active_passive','RUB','2026-01-01','SHARED')", params![acc.as_str(), o.as_str(), code])?;
    c.execute("INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) VALUES(?1,?2,1,?3,?4,'balance','active_passive',1,'{}','/','2026-01-01',1,0)", params![ver.as_str(), o.as_str(), acc.as_str(), code])?;
    Ok(ver)
}

fn seed_entry(
    c: &Connection,
    o: &OrgId,
    eid: &PrefixedUlid,
    book: &str,
    lines: &[(PrefixedUlid, &str, i64)],
) -> Res {
    c.execute("INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code) VALUES(?1,?2,1,?1,?3,'2026-03-31','2026-03',1,'seed','regular',0,'usr_01','RUB','IDENTICAL')", params![eid.as_str(), o.as_str(), book])?;
    for (i, (v, side, amt)) in lines.iter().enumerate() {
        let lid = PrefixedUlid::generate("jrn")?;
        c.execute("INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) VALUES(?1,?2,1,?3,?4,?5,?6,?7,?8,'RUB',?8,0,0,0,0,'IDENTICAL')", params![lid.as_str(), o.as_str(), eid.as_str(), book, i64::try_from(i + 1)?, side, v.as_str(), amt])?;
    }
    c.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,1,'usr_01')",
        params![o.as_str(), eid.as_str()],
    )?;
    Ok(())
}

#[test]
fn sqlite_hld_vgo_014_rsbu_guard_and_idempotency() -> Res {
    let mut db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    for spec in baseline_table_specs() {
        tx.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    schema_upgrade::migration_ingest(&tx)?;

    let (virt, seller, buyer) = (org(1), org(2), org(3));
    for (o, k, nm) in [
        (&virt, "VIRTUAL_ELIMINATION", "Group"),
        (&seller, "LEGAL_ENTITY", "Seller"),
        (&buyer, "LEGAL_ENTITY", "Buyer"),
    ] {
        tx.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,?2,'jur_01','RUB',?3,1,'ACTIVE','{}')", params![o.as_str(), nm, k])?;
    }
    let (jur, pkg, fu_root, fu_buyer, ten) = (
        id("tax", 1)?,
        id("reg", 1)?,
        id("tax", 10)?,
        id("tax", 11)?,
        id("ten", 1)?,
    );
    let sha64 = "0".repeat(64);
    tx.execute("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'XX','COUNTRY','Jurisdiction 1','RUB','2026-01-01')", [jur.as_str()])?;
    tx.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,1,'1.0','stable','tax',1,'{}',?2,'tax')", params![pkg.as_str(), &sha64])?;
    for (idx, (o, fu)) in [(&seller, &fu_root), (&buyer, &fu_buyer)]
        .into_iter()
        .enumerate()
    {
        let (inst, reg) = (id("tax", 20 + idx as u64)?, id("tax", 30 + idx as u64)?);
        tx.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES(?1,?2,?3,'PACK',?4,'1.0.0',?5,'sig','ACTIVE',1,?6,'{}','{}',X'00','{}')", params![inst.as_str(), ten.as_str(), o.as_str(), jur.as_str(), &sha64, pkg.as_str()])?;
        tx.execute("INSERT INTO tax_regime(id,created_at,code,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES(?1,1,'STD','{}','[]','[]',?2,?3,?4,'Std','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2026-01-01',1,'{}')", params![reg.as_str(), o.as_str(), inst.as_str(), jur.as_str()])?;
        tx.execute("INSERT INTO tax_filing_unit(id,tenant_id,org_id,parent_filing_unit_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES(?1,?2,?3,NULL,?4,?5,'RUB',2,'2026-01-01',1,'prof_default')", params![fu.as_str(), ten.as_str(), o.as_str(), jur.as_str(), reg.as_str()])?;
    }
    let eff = BusinessDate::new(2026, 1, 1)?;
    for (n, mem, par, el) in [
        (1, &virt, None, true),
        (2, &seller, None, false),
        (3, &buyer, Some(fu_root.clone()), false),
    ] {
        upsert_perimeter(
            &tx,
            &PerimeterRow {
                ids: (id("grp", n)?, virt.clone(), mem.clone(), fu_root.clone()),
                parent_filing_unit_id: par,
                meta: (CurrencyCode::RUB, el, eff),
            },
        )?;
    }

    let (s_rev, s_cogs, s_vat, s_bal) = (
        seed_acc(&tx, &seller, 1, "90.01")?,
        seed_acc(&tx, &seller, 2, "90.02")?,
        seed_acc(&tx, &seller, 3, "68.02")?,
        seed_acc(&tx, &seller, 4, "62.01")?,
    );
    let (b_inv, b_cogs, b_bal) = (
        seed_acc(&tx, &buyer, 11, "45.01")?,
        seed_acc(&tx, &buyer, 12, "90.02")?,
        seed_acc(&tx, &buyer, 13, "60.01")?,
    );
    let (v_rev, v_cogs, v_vat, v_inv) = (
        seed_acc(&tx, &virt, 21, "90.01")?,
        seed_acc(&tx, &virt, 22, "90.02")?,
        seed_acc(&tx, &virt, 23, "91.02.VGO_VAT")?,
        seed_acc(&tx, &virt, 24, "45.01")?,
    );
    for (book, seq) in [("RSBU", 1_u64), ("MGMT", 2_u64)] {
        seed_entry(
            &tx,
            &seller,
            &id("jrn", seq)?,
            book,
            &[
                (s_bal.clone(), "debit", 12_200_000),
                (s_rev.clone(), "credit", 10_000_000),
                (s_vat.clone(), "credit", 2_200_000),
                (s_cogs.clone(), "debit", 6_000_000),
                (s_bal.clone(), "credit", 6_000_000),
            ],
        )?;
        seed_entry(
            &tx,
            &buyer,
            &id("jrn", 10 + seq)?,
            book,
            &[
                (b_inv.clone(), "debit", 6_100_000),
                (b_cogs.clone(), "debit", 6_100_000),
                (b_bal.clone(), "credit", 12_200_000),
            ],
        )?;
    }
    let rsbu_before = rsbu_digest_blake3(&tx, &[&seller, &buyer])?;

    let (ic_link, mir_id, draft_id) = (id("grp", 40)?, id("grp", 41)?, id("doc", 42)?);
    create_mirror_draft(
        &tx,
        &MirrorDraftInput {
            ids: (mir_id.clone(), virt.clone(), ic_link.clone()),
            parties: (
                (seller.clone(), id("doc", 40)?),
                (buyer.clone(), draft_id.clone()),
            ),
            payload: ("IC-2026-014".into(), r#"{"net":"10000000"}"#.into(), 10),
        },
    )?;
    let st: String = tx.query_row(
        "SELECT status FROM doc_draft_entry WHERE org_id=?1 AND id=?2",
        params![buyer.as_str(), draft_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(st, "MIRROR_PENDING_ACCEPT");

    let pair_id = id("grp", 50)?;
    let pair = IcmrPairRow {
        ids: (pair_id.clone(), virt.clone(), ic_link, Some(mir_id)),
        keys: (
            "2026-03".into(),
            "TURNOVER_AND_TAX".into(),
            "MATCHED_ASYMMETRIC_NON_RECOVERABLE_TAX".into(),
        ),
        orgs: ((seller.clone(), buyer.clone()), (fu_root, fu_buyer)),
        currency: CurrencyCode::RUB,
        amounts: [10_000_000, 2_200_000, 10_000_000, 0, 2_200_000, 0, 0],
    };
    insert_icmr_pair(&tx, &pair)?;
    let mut dup = pair;
    dup.ids.0 = id("grp", 51)?;
    assert!(insert_icmr_pair(&tx, &dup).is_err());

    let legs = vec![
        EliminationLedgerLeg {
            account_version_id: v_rev,
            side: LegSide::Debit,
            amount_minor: 10_000_000,
        },
        EliminationLedgerLeg {
            account_version_id: v_vat,
            side: LegSide::Debit,
            amount_minor: 2_200_000,
        },
        EliminationLedgerLeg {
            account_version_id: v_inv,
            side: LegSide::Credit,
            amount_minor: 3_100_000,
        },
        EliminationLedgerLeg {
            account_version_id: v_cogs,
            side: LegSide::Credit,
            amount_minor: 9_100_000,
        },
    ];
    let mk = |n, book| -> Res<EliminationPostInput> {
        Ok(EliminationPostInput {
            org_id: virt.clone(),
            book_scope: book,
            refs: (id("grp", n)?, pair_id.clone()),
            labels: ("2026-03".into(), "TURNOVER_AND_TAX".into(), "usr_01".into()),
            meta: (
                BusinessDate::new(2026, 3, 31)?,
                None,
                CurrencyCode::RUB,
                100 + i64::try_from(n)?,
            ),
            legs: legs.clone(),
        })
    };
    let rsbu_err = post_elimination_snapshot(&tx, &mk(60, BookScope::Rsbu)?)
        .err()
        .ok_or("RSBU")?;
    assert_eq!(
        (rsbu_err.status, rsbu_err.code.as_str()),
        (403, ERR_RSBU_WRITE_FORBIDDEN)
    );
    let (r1, r2) = (
        post_elimination_snapshot(&tx, &mk(61, BookScope::MgmtElim)?)?,
        post_elimination_snapshot(&tx, &mk(62, BookScope::MgmtElim)?)?,
    );
    assert_eq!(
        (
            r1.prior_snapshot_reversal_id,
            r2.prior_snapshot_reversal_id,
            r1.payload_sha256_hex == r2.payload_sha256_hex
        ),
        (None, Some(r1.snapshot_id.clone()), true)
    );

    let consol = query_consolidated_balances(&tx, &virt, "2026-03", CurrencyCode::RUB)?;
    let net = |c: &str| {
        consol
            .iter()
            .find(|r| r.account_code == c)
            .map(|r| r.consolidated_net_minor)
    };
    assert_eq!(
        (
            net("90.01"),
            net("45.01"),
            net("90.02"),
            net("91.02.VGO_VAT")
        ),
        (Some(0), Some(3_000_000), Some(3_000_000), Some(2_200_000))
    );
    assert_eq!(
        consol.iter().map(|r| r.consolidated_net_minor).sum::<i64>(),
        0
    );

    assert!(tx.execute("INSERT INTO grp_vgo_elimination(id,org_id,snapshot_id,ic_pair_id,posting_period,vgo_class,book_code,eliminated_entry_id,payload_sha256_hex,created_at_ms) VALUES(?1,?2,?3,?4,'2026-03','TURNOVER_AND_TAX','RSBU',?5,?6,200)", params![id("grp", 70)?.as_str(), virt.as_str(), id("grp", 71)?.as_str(), pair_id.as_str(), id("jrn", 1)?.as_str(), &r1.payload_sha256_hex]).is_err());
    let (mov, lot) = (id("stk", 80)?, id("stk", 81)?);
    for k in 1..=3_u64 {
        tx.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES(?1,?2,0,'stk','{}',1,1)", params![buyer.as_str(), id("stk", k)?.as_str()])?;
    }
    tx.execute("INSERT INTO inv_stock_movement(id,org_id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro) VALUES(?1,?2,?3,?4,?5,'IN_TRANSIT_AGENT',?6,50000000)", params![mov.as_str(), buyer.as_str(), id("stk", 1)?.as_str(), id("stk", 2)?.as_str(), id("stk", 3)?.as_str(), id("doc", 40)?.as_str()])?;
    tx.execute("INSERT INTO inv_cost_lot_state(id,org_id,item_id,item_variant_id,warehouse_id,custody,account_id,currency,method,movement_id,root_lot_id,lot_seq,orig_acquisition_date,orig_qty_micro,orig_cost_minor,orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor) VALUES(?1,?2,?3,?4,?5,'IN_TRANSIT_AGENT',?6,'RUB','FIFO',?7,?1,1,'2026-03-01',50000000,6100000,0,50000000,6100000,0)", params![lot.as_str(), buyer.as_str(), id("stk", 1)?.as_str(), id("stk", 2)?.as_str(), id("stk", 3)?.as_str(), id("acc", 11)?.as_str(), mov.as_str()])?;
    assert!(tx.execute("INSERT INTO grp_lot_group_cost(org_id,member_org_id,cost_lot_id,currency,remaining_qty_micro,lot_remaining_cost_minor,c_ext_rem_minor,vat_cap_rem_minor,urp_rem_minor) VALUES(?1,?2,?3,'RUB',50000000,6100000,3000000,1100000,1999999)", params![virt.as_str(), buyer.as_str(), lot.as_str()]).is_err());
    assert_eq!(rsbu_before, rsbu_digest_blake3(&tx, &[&seller, &buyer])?);
    tx.commit()?;
    Ok(())
}
