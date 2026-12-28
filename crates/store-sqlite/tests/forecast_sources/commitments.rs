use super::*;

impl Fixture {
    fn bank(&self) -> Test {
        let db = self.db()?;
        let org = self.org();
        db.execute("INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','local')",params![org,source("con",1)?])?;
        db.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
            VALUES(?1,?2,?3,'12345678901234567890','123456789','RUB')",
            params![org, BANK, source("con", 1)?],
        )?;
        db.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
            VALUES(?1,?2,?3,?4,'RUB',15000,0,0,15000,15000,0,0,'RECONCILED')",params![org,source("bal",1)?,BANK,JUNE])?;
        db.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
            VALUES(?1,?2,?3,?4,1,?5)",params![org,source("inf",1)?,BANK,JUNE,
            canonicalize_jcs_string(&json!({"art76Frozen":money("500"),"irreducibleMin":money("1500"),"fullDebitStop":false}))?])?;
        Ok(())
    }
}

#[tokio::test]
async fn requests_and_installments_are_counted_once() -> Test {
    let f = Fixture::new(JUNE).await?;
    f.bank()?;
    let db = f.db()?;
    let org = f.org();
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES(?1,?2,1,'LEGAL_ENTITY','supplier','supplier','{}',1,0,'/')",params![org,source("pty",1)?])?;
    db.execute("INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
        VALUES(?1,?2,'RUB',100000,0,0,'SIGNAL')",params![org,source("lim",1)?])?;
    for (n, state, paid, ccy) in [
        (1, "PARTIALLY_PAID", 3000, "RUB"),
        (2, "DRAFT", 0, "RUB"),
        (3, "CANCELLED", 0, "RUB"),
        (4, "BEC_HOLD", 0, "RUB"),
        (5, "PAID", 10000, "RUB"),
        (6, "APPROVED_IN_CALENDAR", 0, "EUR"),
        (7, "APPROVED_IN_CALENDAR", 0, "RUB"),
    ] {
        db.execute("INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
            VALUES(?1,?2,?3,?4,?5,?6,'12345678901234567890',?7,?8,5,0,10000,?9,?10,?10='BEC_HOLD')",
            params![org,source("pay",n)?,source("lim",1)?,BANK,source("pty",1)?,f.ctx.actor_id.as_str(),ccy,MON,paid,state])?;
    }
    for (n, side, linked) in [
        (1, "BORROWER", true),
        (2, "BORROWER", false),
        (3, "LENDER", false),
    ] {
        db.execute("INSERT INTO trs_financial_contract(org_id,id,account_id,contract_kind,side,currency_code,principal_minor,start_day,maturity_day,rate_nano,day_basis,rounding_mode)
            VALUES(?1,?2,?3,'TERM_LOAN',?4,'RUB',10000,?5,'2026-07-01',0,365,'HALF_UP')",params![org,source("ctr",n)?,BANK,side,JUNE])?;
        db.execute("INSERT INTO trs_contract_schedule(org_id,id,contract_id,due_day,currency_code,principal_minor,interest_minor,request_id)
            VALUES(?1,?2,?3,?4,'RUB',?5,100,?6)",params![org,source("sch",n)?,source("ctr",n)?,MON,if linked{9900}else{2000},linked.then_some(source("pay",1)?)])?;
    }
    let s = f.snapshot().await?;
    assert_eq!(s["minBalance"]["p50"], money("-6100"));
    trace(
        &s,
        &[
            (BANK, "art76_freeze", JUNE, "13000"),
            (&source("pay", 1)?, "approved_request", MON, "-7000"),
            (&source("pay", 7)?, "approved_request", MON, "-10000"),
            (&source("sch", 2)?, "contract_installment", MON, "-2100"),
        ],
    )
}

#[tokio::test]
async fn pending_debits_and_unsettled_batches() -> Test {
    let f = Fixture::new(JUNE).await?;
    f.bank()?;
    let db = f.db()?;
    let org = f.org();
    db.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
        VALUES(?1,?2,?3,?4,?5,?6)",params![org,source("imp",1)?,BANK,"a".repeat(64),JUNE,SAT])?;
    for (n, credit, date, ccy, status) in [
        (1, false, JUNE, "RUB", "PENDING_HOLD"),
        (2, true, JUNE, "RUB", "PENDING_HOLD"),
        (3, false, SAT, "RUB", "PENDING_HOLD"),
        (4, false, JUNE, "EUR", "PENDING_HOLD"),
        (5, false, JUNE, "RUB", "EXPIRED_HOLD"),
    ] {
        db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
            VALUES(?1,?2,?3,?4,?5,3000,?6,?7,0,?8,0,?8,?9,'supplier','','transfer')",
            params![org,source("txn",n)?,BANK,source("imp",1)?,date,ccy,credit,format!("{n:064x}"),status])?;
    }
    for (n, ccy, date) in [(1, "RUB", SAT), (2, "EUR", SAT), (3, "RUB", "2026-07-06")] {
        db.execute("INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,status,currency_code,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor)
            VALUES(?1,?2,?3,?4,'REGISTERED',?5,800,750,50,50,0)",params![org,source("acq",n)?,BANK,date,ccy])?;
    }
    f.calendar(SAT, "WORKING")?;
    let s = f.snapshot().await?;
    assert_eq!(s["freeCashB0"], money("10000"));
    assert_eq!(s["dailySeries"][0]["p50"], money("10750"));
    trace(
        &s,
        &[
            (BANK, "art76_freeze", JUNE, "10000"),
            (&source("acq", 1)?, "clearing_57_03", SAT, "750"),
        ],
    )
}

#[tokio::test]
async fn payroll_uses_dated_uncovered_net_only() -> Test {
    let f = Fixture::new(JUNE).await?;
    f.bank_zero(JUNE)?;
    let db = f.db()?;
    let org = f.org();
    db.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
        VALUES(?1,?2,?3,?4,x'01',1)",params![org,source("vlt",1)?,source("sub",1)?,"a".repeat(64)])?;
    db.execute(
        "INSERT INTO hr_person(org_id,id,hr_pii_vault_id,snils_blind_idx,created_at)
        VALUES(?1,?2,?3,?4,1)",
        params![org, source("per", 1)?, source("vlt", 1)?, "a".repeat(64)],
    )?;
    db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
        VALUES(?1,?2,1,'sales','sales',1,'/')",params![org,source("dir",1)?])?;
    db.execute("INSERT INTO hr_employment(org_id,id,person_id,direction_id,employment_kind,hired_on,created_at)
        VALUES(?1,?2,?3,?4,'PRIMARY_TD',?5,1)",params![org,source("emp",1)?,source("per",1)?,source("dir",1)?,JUNE])?;
    for (n, date, end, ccy) in [
        (1, MON, Some("2026-06-10"), "RUB"),
        (2, "2026-06-10", None, "EUR"),
    ] {
        db.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,valid_to,recorded_at,value_json)
            VALUES(?1,?2,?3,?4,?5,1,?6)",params![org,source("inf",n)?,source("emp",1)?,date,end,
            canonicalize_jcs_string(&json!({"uncoveredNetPay":{"minor":"8200","currency":ccy}}))?])?;
    }
    let s = f.snapshot().await?;
    assert_eq!(s["ensUpcomingReserve"], money("0"));
    trace(&s, &[(&source("inf", 1)?, "payroll", MON, "-8200")])
}

#[tokio::test]
async fn aggregate_and_sql_sum_fail_before_snapshot_or_outbox() -> Test {
    for sql_sum in [false, true] {
        let f = Fixture::new(JUNE).await?;
        if sql_sum {
            f.bank()?;
        } else {
            f.bank_zero(JUNE)?;
            f.calendar(MON, "WORKING")?;
        }
        // 9223 whole chunks plus a remainder give 2^63.
        for n in 1..=9224 {
            let amount = if n == 9224 {
                372_036_854_785_031_i64
            } else {
                999_999_999_999_999
            };
            if sql_sum {
                f.db()?.prepare_cached("INSERT INTO bnk_acquiring_receipt(org_id,id,account_id,shift_id,closed_on,currency_code,gross_minor,expected_minor,network_id)
                    VALUES(?1,?2,?3,?4,?5,'RUB',?6,?6,?2)")?.execute(params![f.org(),source("rcp",n)?,BANK,source("sft",n)?,JUNE,amount])?;
            } else {
                f.obligation(n, MON, amount)?;
            }
        }
        if sql_sum {
            f.reject("aifina.tax.storage_error", 500)?;
        } else {
            f.reject("aifina.validation.invalid_payload", 422)?;
        }
    }
    Ok(())
}
