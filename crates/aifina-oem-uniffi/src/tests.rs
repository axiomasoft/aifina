//! Fast `--lib` smoke tests for `aifina-oem-uniffi` (`6b.1` and `6b.2`).

use std::collections::BTreeMap;
use std::time::Duration;

use aifina_core::{
    AccountId, BusinessDate, CurrencyCode as CoreCurrency, DocumentId, Money, OrgId, PartyId,
    PrefixedUlid as CoreUlid, QtyMicro, RoundingMode, StockId, TaxId, TenantId, UnitOfWork,
    domain::temporal::ValidInterval,
};
use aifina_ledger::domain::{
    coa::{
        AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, LegInput, LegSide,
        ReportingRole,
    },
    dimensions::{HotDimensionSlots, SubkontoSchema},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use aifina_org::tenancy_hierarchy::{CoreOrganization, OrgKind, WriteFenceState};
use aifina_parties::domain::Party;
use aifina_stock::{Balance, Custody, LockedItem, Method, Pool, Position, Posting, Receipt};
use aifina_tax::domain::{
    entry_kind::EntryKind,
    quote::{Basis, Rule},
};

use crate::{
    ActorScope, AifinaFfiError, CurrencyCode, EngineConfig, EngineHandle, EntrySideWire,
    JournalLegWire, LocalHeadlessEngine, LocalOperationInput, MoneyWire, PrefixedUlid,
    RationalRateWire, RoundingModeWire,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn acc(code: &str, kind: AccountKind, d: BusinessDate) -> Res<(CoreUlid, AccountVersion)> {
    let id = CoreUlid::generate("acv")?;
    let valid = ValidInterval {
        valid_from: d,
        valid_to: None,
    };
    let av = AccountVersion {
        id: id.clone(),
        account_id: AccountId::generate(),
        book_scope: BookScope::Shared,
        code: code.into(),
        name_i18n_jcs: r#"{"en":"A"}"#.into(),
        parent_path: "/".into(),
        account_class: AccountClass::Balance,
        account_kind: kind,
        is_postable: true,
        disallow_negative_balance: false,
        is_tax_tracked: false,
        fx_reval_mode: FxRevalMode::None,
        deferred_tax_category: "none".into(),
        subkonto_schema: SubkontoSchema::default(),
        reporting_role: ReportingRole::None,
        valid,
        recorded_at_ms: 1_700_000_000_000,
        superseded_at_ms: None,
        superseded_by_id: None,
    };
    Ok((id, av))
}

fn build_input(dr: i64, cr: i64) -> Res<LocalOperationInput> {
    let (ccy, date) = (CoreCurrency::USD, BusinessDate::parse("2026-06-15")?);
    let (org_id, party_id, item_id) = (
        OrgId::generate(),
        PartyId::generate(),
        CoreUlid::generate("itm")?,
    );
    let ((dr_id, dr_av), (cr_id, cr_av)) = (
        acc("1010", AccountKind::Active, date)?,
        acc("2010", AccountKind::Passive, date)?,
    );
    let (dr_m, cr_m, z) = (Money::new(dr, ccy)?, Money::new(cr, ccy)?, Money::zero(ccy));
    let mk = |av, side, m| JournalLine {
        leg: LegInput {
            account_version_id: av,
            side,
            amount: m,
            base_amount: m,
            hot_slots: HotDimensionSlots::default(),
            extra_dims: BTreeMap::new(),
        },
        nu_amount: z,
        qty_micro: QtyMicro(0),
        dimension_set_id: None,
        pbu18_origin: None,
        tax_diff_code: None,
        tax_calculation_id: None,
    };
    let entry = |book_code| JournalEntry {
        book_code,
        occurred_on: None,
        lines: vec![
            mk(dr_id.clone(), LegSide::Debit, dr_m),
            mk(cr_id.clone(), LegSide::Credit, cr_m),
        ],
        pairs: vec![JournalPair {
            debit_line_no: 1,
            credit_line_no: 2,
            base_amount: dr_m,
            nu_amount: z,
        }],
    };
    let pos = Position {
        org: org_id.clone(),
        item: item_id.clone(),
        variant: CoreUlid::generate("var")?,
        warehouse: CoreUlid::generate("whs")?,
        custody: Custody::Own,
    };
    let posting = Posting {
        id: CoreUlid::generate("mov")?,
        basis: DocumentId::generate().as_prefixed().clone(),
    };
    let rule = Rule {
        rule_code: "VAT_10".into(),
        valid_from: BusinessDate::parse("2026-01-01")?,
        valid_to: None,
        rate_num: 10,
        rate_den: 100,
        rounding_mode: RoundingMode::HalfUp,
        condition_cel: "true".into(),
        minimum: None,
        maximum: None,
        repartition: BTreeMap::from([("OUT".into(), 100)]),
        gl_role: "tax.output".into(),
        entry_kind: EntryKind::TaxOutput,
        legal_source_ref: "LAW-1".into(),
    };
    Ok(LocalOperationInput {
        org: CoreOrganization {
            id: org_id.clone(),
            tenant_account_id: Some(TenantId::generate()),
            org_kind: OrgKind::LegalEntity,
            name: "Acme Headless".into(),
            country_jurisdiction_id: "XX".into(),
            functional_currency: "USD".into(),
            self_party_id: Some(party_id.clone()),
            tax_registration_id: Some("TAX-1".into()),
            placement_epoch: 1,
            write_fence_state: WriteFenceState::Active,
            settings_jcs: "{}".into(),
            period_locked_until: None,
            created_at_utc_ms: 1_700_000_000_000,
            deleted_at_utc_ms: None,
        },
        party: Party {
            id: party_id,
            kind: "org".into(),
            parent_id: None,
            dedup_fingerprint: None,
            name: "Supplier".into(),
            pii_subject_id: None,
        },
        stock_pool: Pool {
            position: pos,
            account: AccountId::generate(),
            currency: ccy,
        },
        locked_item: LockedItem {
            org: org_id,
            item: item_id,
            last_lot_seq: 0,
            lots: Vec::new(),
        },
        stock_method: Method::Fifo,
        stock_receipt: Receipt {
            lot: StockId::generate(),
            posting,
            date,
            trace: None,
            opening_lot: None,
            balance: Balance {
                qty: QtyMicro(10_000_000),
                cost: dr_m,
                reserve: z,
            },
        },
        tax_basis: Basis {
            amount: dr_m,
            reporting_amount: dr_m,
            exponent: 2,
            reporting_exponent: 2,
        },
        tax_date: date,
        tax_rules: BTreeMap::from([(TaxId::generate(), rule)]),
        posting_group: PostingGroup {
            document_id: Some(DocumentId::generate()),
            economic_date: date,
            doc_signed_on: date,
            edo_received_on: None,
            occurred_on: date,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: ccy,
            recon_bridge_code: ReconBridgeCode::Identical,
            entries: vec![entry(BookScope::Rsbu), entry(BookScope::Mgmt)],
        },
        accounts: BTreeMap::from([(dr_id, dr_av), (cr_id, cr_av)]),
        known_at_ms: 1_750_000_000_000,
    })
}

fn leg(code: &str, side: EntrySideWire, minor: &str, currency: CurrencyCode) -> JournalLegWire {
    let amount = MoneyWire {
        minor: minor.into(),
        currency,
    };
    JournalLegWire {
        account_code: code.into(),
        side,
        amount,
        memo: None,
    }
}

#[test]
fn local_api_six_crates_shared_uow_and_journal_balance() -> Res {
    let engine = LocalHeadlessEngine::default();
    let (res, uow) = engine.execute_in_uow(build_input(100_000, 100_000)?)?;
    assert_eq!(res.stock_plan.created.len(), 1);
    assert_eq!(res.tax_quote.legs[0].tax.minor, 10_000);
    assert!(res.journal_id.as_str().starts_with("jrn_") && uow.journal_id == res.journal_id);
    uow.commit()?;
    assert_eq!(engine.counts(), (1, 0));
    let err = engine
        .execute_in_uow(build_input(100_000, 99_999)?)
        .err()
        .ok_or("unbal")?;
    assert_eq!((err.status, engine.counts().0), (422, 1));
    Ok(())
}

#[test]
fn uniffi_facade_money_boundaries_rounding_and_ttl_drop_rollback() -> Res {
    let bad = EngineConfig {
        database_url: " ".into(),
        worker_threads: 2,
        uow_ttl_seconds: 30,
    };
    let e0 = EngineHandle::open(bad).err().ok_or("dsn")?;
    assert!(
        matches!(e0, AifinaFfiError::Problem { status: 400, ref code, ref hint, .. } if code == "aifina.oem.empty_dsn" && !hint.is_empty())
    );
    let cfg = EngineConfig {
        database_url: ":memory:".into(),
        worker_threads: 2,
        uow_ttl_seconds: 30,
    };
    let (engine, fast) = (
        EngineHandle::open(cfg.clone())?,
        EngineHandle::open_with_ttl_ms(cfg, 25)?,
    );
    let scope = ActorScope {
        tenant_id: PrefixedUlid::parse(CoreUlid::generate("ten")?.as_str())?,
        org_id: PrefixedUlid::parse(CoreUlid::generate("org")?.as_str())?,
        actor_id: PrefixedUlid::parse(CoreUlid::generate("usr")?.as_str())?,
    };
    let usd = CurrencyCode::parse("USD")?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let uow = engine.begin_unit_of_work(scope.clone()).await?;
        for s in [
            "",
            "0",
            "-1",
            "0100",
            "+100",
            "12.34",
            "99999999999999999999",
        ] {
            let r = uow
                .stage_journal_legs(vec![leg("1010", EntrySideWire::Debit, s, usd)])
                .await;
            assert!(matches!(
                r,
                Err(AifinaFfiError::Problem { status: 422, .. })
            ));
        }
        let m = MoneyWire {
            minor: "10005".into(),
            currency: usd,
        };
        let r10 = RationalRateWire { num: 1, den: 10 };
        assert_eq!(
            uow.quote_tax_amount(m.clone(), r10, RoundingModeWire::HalfUp)
                .await?
                .minor,
            "1001"
        );
        assert_eq!(
            uow.quote_tax_amount(m.clone(), r10, RoundingModeWire::HalfEven)
                .await?
                .minor,
            "1000"
        );
        let r_bad = uow
            .quote_tax_amount(
                m,
                RationalRateWire { num: 5, den: 0 },
                RoundingModeWire::Floor,
            )
            .await;
        assert!(matches!(
            r_bad,
            Err(AifinaFfiError::Problem { status: 422, .. })
        ));

        for c in ["999999999999999", "9007199254740993"] {
            let tx = engine.begin_unit_of_work(scope.clone()).await?;
            let bad_legs = vec![
                leg("1010", EntrySideWire::Debit, c, usd),
                leg("2010", EntrySideWire::Credit, "1", usd),
            ];
            tx.stage_journal_legs(bad_legs).await?;
            assert!(matches!(
                tx.commit("k-bad".into()).await,
                Err(AifinaFfiError::Problem { status: 422, .. })
            ));
            tx.rollback().await?;

            let ok = engine.begin_unit_of_work(scope.clone()).await?;
            let ok_legs = vec![
                leg("1010", EntrySideWire::Debit, c, usd),
                leg("2010", EntrySideWire::Credit, c, usd),
            ];
            ok.stage_journal_legs(ok_legs).await?;
            let posted = ok.commit(format!("k-{c}")).await?;
            assert!(
                posted.journal_id.as_str().starts_with("jrn_") && posted.debit_total.minor == c
            );
            assert!(matches!(
                ok.commit("k-dup".into()).await,
                Err(AifinaFfiError::TransactionClosed)
            ));
        }
        let before = engine.rollback_count();
        drop(uow);
        assert_eq!(engine.rollback_count(), before + 1);

        let exp = fast.begin_unit_of_work(scope).await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(fast.rollback_count(), 1);
        assert!(matches!(
            exp.commit("k-exp".into()).await,
            Err(AifinaFfiError::TransactionClosed)
        ));
        Res::Ok(())
    })
}
