use super::{
    CatalogAttrs, evaluate_garnishment_snapshot,
    retention::{resolve_retention, tax_hold_elapsed},
    summary::plan_summary_legs,
};
use crate::release_candidate::prepare_release;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PrefixedUlid,
    SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_pack_ru_wasm::dispatch_procedure;
use aifina_ports::ports::payroll::FiscalYearPayrollRow;
use aifina_tax::ports::CountryTaxPackRunner;
use serde_json::{Value, json};

struct NativeRuPackRunner;
impl CountryTaxPackRunner for NativeRuPackRunner {
    fn run_period_procedure(
        &mut self,
        code: &str,
        batch: &str,
    ) -> Result<String, aifina_core::ProblemDetails> {
        let ds = dispatch_procedure(code, batch).map_err(|e| {
            aifina_core::ProblemDetails::from_code(&e.code, e.detail).with_status(422)
        })?;
        let wire: Vec<Value> = ds
            .into_iter()
            .map(|d| json!({"entryKind":d.entry_kind,"account":d.gl_account_code,"taxMinor":d.tax_minor.to_string(),"metadata":d.metadata_json}))
            .collect();
        serde_json::to_string(&wire).map_err(|e| {
            aifina_core::ProblemDetails::from_code("aifina.tax.invalid_context", e.to_string())
                .with_status(422)
        })
    }
    fn compile_return(
        &mut self,
        _: &str,
        _: &str,
        _: &str,
        _: &[(String, i64)],
        _: &str,
    ) -> Result<Vec<u8>, aifina_core::ProblemDetails> {
        Ok(Vec::new())
    }
}

fn catalog() -> Result<CatalogAttrs, Box<dyn std::error::Error>> {
    Ok(prepare_release("2026.11.0", vec![])?
        .parse()?
        .1
        .catalog_attrs)
}
fn rub(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).expect("RUB")
}
fn ulid(p: &str, n: u8) -> PrefixedUlid {
    PrefixedUlid::parse(&format!("{p}_01J000000000000000000000{n:02}")).expect("ulid")
}
fn dt(s: &str) -> BusinessDate {
    BusinessDate::parse(s).expect("date")
}
fn wm(v: i64) -> Value {
    json!({"currency":"RUB","minor":v.to_string()})
}

#[test]
fn archive_and_summary_policy() -> Result<(), Box<dyn std::error::Error>> {
    let attrs = catalog()?;
    let (pre, post) = (
        resolve_retention(&attrs, dt("2002-12-31"))?,
        resolve_retention(&attrs, dt("2003-01-01"))?,
    );
    assert_eq!((pre.retention_years, post.retention_years), (75, 50));
    assert_eq!(pre.archive_lock_state, "ARCHIVED_LOCKED_125FZ_75Y");
    assert_eq!(post.archive_lock_state, "ARCHIVED_LOCKED_125FZ_50Y");
    assert!(!tax_hold_elapsed(
        &attrs,
        dt("2022-01-15"),
        dt("2026-12-31")
    )?);
    assert!(tax_hold_elapsed(
        &attrs,
        dt("2021-01-15"),
        dt("2026-01-15")
    )?);

    let org = OrgId::from_parts(1, 0, 1);
    let ctx = TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: org.clone(),
        actor_id: ActorId::from_parts(1, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "hr_payroll".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 1),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    let (da, db) = (ulid("dir", 1), ulid("dir", 2));
    let p: [PrefixedUlid; 6] = core::array::from_fn(|i| ulid("pty", (i + 1) as u8));
    let seed = [
        ("2026-01", &da, 0, 4_000_000),
        ("2026-01", &da, 1, 4_000_000),
        ("2026-02", &da, 0, 4_000_000),
        ("2026-02", &da, 1, 4_000_000),
        ("2026-02", &da, 2, 4_000_000),
        ("2026-02", &db, 3, 5_000_000),
        ("2026-02", &db, 4, 2_500_000),
        ("2026-02", &db, 5, 2_500_000),
    ];
    let rows: Vec<_> = seed
        .into_iter()
        .enumerate()
        .map(|(i, (m, d, wi, g))| {
            let r = FiscalYearPayrollRow {
                org_id: org.clone(),
                in_period_month: m.into(),
                direction_id: Some(d.as_str().into()),
                cost_account: "20.01".into(),
                person_id: p[wi].as_str().into(),
                gross_minor: g,
                is_executive_secret: false,
            };
            (ulid("pcr", (i + 1) as u8), r, false)
        })
        .collect();
    let run = |pr, m, sl| plan_summary_legs(&ctx, &attrs, pr, m, CurrencyCode::RUB, sl);
    let plan = run("default", "2026-02", &rows)?;
    let kept = plan
        .legs
        .iter()
        .find(|l| l.direction_id == Some(db.clone()))
        .unwrap();
    let roll = plan.legs.iter().find(|l| l.direction_id.is_none()).unwrap();
    assert_eq!(plan.legs.len(), 2);
    assert!(!kept.rolled_up && kept.debit_account == "20.01" && kept.amount == rub(10_000_000));
    assert!(roll.rolled_up && roll.debit_account == "26" && roll.amount == rub(12_000_000));
    assert!(kept.credit_account == "70" && roll.credit_account == "70" && kept.is_sensitive);
    let wire = canonicalize_jcs_string(&plan.legs)?;
    assert!(p.iter().all(|u| !wire.contains(u.as_str())));

    let trade = run("trade", "2026-02", &rows)?;
    assert!(
        trade
            .legs
            .iter()
            .any(|l| l.rolled_up && l.debit_account == "44")
    );
    assert_eq!(
        run("default", "2026-01", &rows[..2])
            .expect_err("pool")
            .status,
        403
    );
    Ok(())
}

#[test]
fn garnishment_preserves_subsistence() -> Result<(), Box<dyn std::error::Error>> {
    let attrs = catalog()?;
    let o1 = json!({"order_id":"grn_01J00000000000000000000001","claim_kind":"ALIMONY_CHILDREN",
        "priority_queue":1,"preserve_subsistence_pm":false,"share_bps":5000,"remaining_debt":wm(1_450_000)});
    let o2 = json!({"order_id":"grn_01J00000000000000000000002","claim_kind":"GENERAL_DEBT",
        "priority_queue":4,"preserve_subsistence_pm":true,"share_bps":5000,"remaining_debt":wm(5_000_000)});
    let mut facts = json!({"currency":"RUB","payout_date":"2026-03-15","income_code":"1",
        "net_event":wm(4_350_000),"net_mtd":wm(4_350_000),"prior_withheld_mtd":wm(0),
        "subsistence":{"federal_pm":wm(2_064_400),"regional_pm":wm(2_894_000)},"orders":[o1,o2]});

    let mut direct = facts.clone();
    direct["catalog_attrs"] = json!(&attrs);
    for d in
        dispatch_procedure("RU_PAYROLL_GARNISHMENT", &canonicalize_jcs_string(&direct)?).unwrap()
    {
        let v: Value = serde_json::from_str(&d.metadata_json)?;
        assert_eq!(canonicalize_jcs_string(&v)?, d.metadata_json);
    }

    let mut runner = NativeRuPackRunner;
    let p = evaluate_garnishment_snapshot(&mut runner, &attrs, facts.clone(), CurrencyCode::RUB)?;
    assert_eq!((p.gl_account.as_str(), p.orders.len()), ("76.41", 2));
    assert_eq!(
        (p.orders[0].withheld, p.orders[1].withheld),
        (rub(1_450_000), rub(6_000))
    );
    assert!(p.orders[0].completed && p.orders[1].remaining_debt_after == Some(rub(4_994_000)));
    assert_eq!(
        (p.summary.total_withheld, p.summary.payable),
        (rub(1_456_000), rub(2_894_000))
    );
    assert_eq!(p.summary.field_20, "1");
    assert_eq!(p.summary.field_24.as_deref(), Some("//ВЗС//14560-00//"));

    facts["income_code"] = json!("2");
    let ex = evaluate_garnishment_snapshot(&mut runner, &attrs, facts, CurrencyCode::RUB)?;
    assert_eq!(
        (ex.summary.total_withheld, ex.summary.payable),
        (rub(0), rub(4_350_000))
    );
    assert_eq!(
        (ex.summary.field_20.as_str(), ex.summary.field_24),
        ("2", None)
    );
    assert!(ex.orders.iter().all(|o| o.withheld == rub(0)));
    Ok(())
}
