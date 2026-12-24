//! Shared persona contract, exact-money projections, visibility and screen budgets.
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid,
    SessionId, WireMoney, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::HumanActorProof;
use aifina_studio::{
    axf_compiler::{AxfCompiler, CompiledShell, ShellMutation, ShellPersona},
    chief_workbench_schema,
    domain::catalog_guard::CatalogGuard,
    owner_cockpit_schema,
    personas::{
        AxfBinding,
        owner_cockpit_schema::{
            AxIntent, AxfSignalData, CashOutlook, OwnerAnalytics, OwnerMeasures,
        },
    },
};
use aifina_treasury::{
    forecast::{
        CashGapForecastQuery, ForecastInputs, OwnerLiquidity,
        free_cash_b0::CashPosition,
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    },
    payment_calendar::AccountRestriction,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const RUB: CurrencyCode = CurrencyCode::RUB;

fn compiler(persona: ShellPersona) -> AxfCompiler<'static> {
    AxfCompiler {
        persona,
        eligible: &|_| true,
        pdp: &|_| true,
        in_budget: &|_| true,
    }
}

struct Snapshot {
    query: CashGapForecastQuery,
    inputs: ForecastInputs,
    analytics: OwnerAnalytics,
}

impl Snapshot {
    fn new() -> Result<Self> {
        let as_of_day = BusinessDate::new(2026, 5, 4)?;
        let org_id = OrgId::from_parts(1, 0, 7);
        let mut accounts = Vec::new();
        for (index, (code, is_earmarked_igk, minor)) in [
            ("51", false, 1_250_050),
            ("55.ИГК", true, 5_000_000),
            ("51.01", true, 9_000_000),
        ]
        .into_iter()
        .enumerate()
        {
            accounts.push(CashPosition {
                account_id: PrefixedUlid::from_parts("acc", 1, 0, index.try_into()?)?,
                ledger_code: code.into(),
                fin_cash_scope: true,
                restriction: if is_earmarked_igk {
                    AccountRestriction::Earmarked(PrefixedUlid::from_parts("ctr", 1, 0, 8)?)
                } else {
                    AccountRestriction::Operating
                },
                balance: Money::new(minor, RUB)?,
                frozen: Money::new(50, RUB)?,
            });
        }
        let mut outflows = Vec::new();
        for day in [5, 25, 28] {
            outflows.push(ScheduledOutflow {
                source_id: PrefixedUlid::from_parts("tax", 1, 0, day)?,
                kind: OutflowKind::EnsTax,
                due_day: BusinessDate::new(2026, 5, day.try_into()?)?,
                outstanding: Money::new(30_000, RUB)?,
            });
        }
        outflows.push(ScheduledOutflow {
            source_id: PrefixedUlid::from_parts("pay", 1, 0, 1)?,
            kind: OutflowKind::Payroll,
            due_day: as_of_day.checked_add_days(2)?,
            outstanding: Money::new(20_000, RUB)?,
        });
        let wire = |n| WireMoney::new(n, RUB);
        Ok(Self {
            query: CashGapForecastQuery {
                as_of_day,
                horizon_days: 30,
                currency: RUB,
            },
            inputs: ForecastInputs {
                org_id: org_id.clone(),
                as_of_day,
                accounts,
                ens_credit: Money::new(10_000, RUB)?,
                outflows,
                receivables: vec![],
                acquiring: Default::default(),
                calendar: Default::default(),
                cover_options: vec![],
            },
            analytics: OwnerAnalytics {
                org_id,
                as_of_day,
                profit_mtd: wire(25_000),
                overdue_receivables: wire(0),
                accounting_red: false,
                comparison: OwnerMeasures {
                    free_cash: wire(999_000),
                    tax_reserve: wire(70_000),
                    profit_mtd: wire(24_000),
                    forecast_minimum: wire(980_000),
                    overdue_receivables: wire(1_000),
                },
            },
        })
    }

    fn owner(&self, compiler: &AxfCompiler<'_>) -> Result<CompiledShell> {
        let OwnerLiquidity {
            as_of_day,
            currency,
            free_cash,
            tax_reserve,
            tax_reserve_short,
            forecast_minimum,
            narrative_ru,
        } = aifina_treasury::forecast::owner_liquidity(
            &self.inputs.org_id,
            &self.query,
            &self.inputs,
        )?;
        let outlook = CashOutlook {
            as_of_day,
            currency,
            free_cash,
            tax_reserve,
            tax_reserve_short,
            forecast_minimum,
            narrative_ru,
        };
        Ok(owner_cockpit_schema(
            compiler,
            &self.inputs.org_id,
            &outlook,
            &self.analytics,
        )?)
    }
}

fn signal<'a>(page: &'a CompiledShell, id: &str) -> Result<&'a AxfSignalData> {
    match page.bindings.get(id) {
        Some(AxfBinding::AxfSignalData(signal)) => Ok(signal),
        _ => Err(format!("missing signal {id}").into()),
    }
}

#[test]
fn free_cash_excludes_earmarked_igk_and_enp_neutral_intent() -> Result {
    let owner = compiler(ShellPersona::Owner);
    let mut snapshot = Snapshot::new()?;
    let normal = snapshot.owner(&owner)?;
    let reserve = signal(&normal, "tax_reserve")?;
    assert_eq!(reserve.scheduled_days, Some([5, 25, 28]));
    let expect = [
        ("free_cash", 1_150_000, 999_000),
        ("tax_reserve", 80_000, 70_000),
        ("profit_mtd", 25_000, 24_000),
        ("forecast_minimum", 1_150_000, 980_000),
        ("overdue_receivables", 0, 1_000),
    ];
    for (id, current, previous) in expect {
        let card = signal(&normal, id)?;
        assert_eq!(card.value, WireMoney::new(current, RUB), "{id}");
        assert_eq!(card.comparison, Some(WireMoney::new(previous, RUB)), "{id}");
        assert_eq!(card.intent, AxIntent::Neutral);
    }
    snapshot.analytics.profit_mtd.minor = -1;
    let loss = snapshot.owner(&owner)?;
    assert_eq!(signal(&loss, "profit_mtd")?.intent, AxIntent::Danger);
    assert_eq!(signal(&loss, "forecast_minimum")?.intent, AxIntent::Neutral);
    snapshot.analytics.profit_mtd.minor = 0;
    snapshot.analytics.overdue_receivables.minor = 1;
    let overdue = snapshot.owner(&owner)?;
    assert_eq!(
        signal(&overdue, "overdue_receivables")?.intent,
        AxIntent::Danger
    );
    assert_eq!(signal(&overdue, "profit_mtd")?.intent, AxIntent::Neutral);
    snapshot.analytics.overdue_receivables.minor = 0;
    snapshot.analytics.accounting_red = true;
    let red = snapshot.owner(&owner)?;
    assert!(
        matches!(red.bindings.get("narrative"),Some(AxfBinding::AxfNarrativeData(n)) if n.intent == AxIntent::Danger)
    );
    snapshot.analytics.accounting_red = false;
    snapshot.inputs.accounts[0].balance = Money::new(20_050, RUB)?;
    snapshot.inputs.outflows[0].due_day = snapshot.query.as_of_day.checked_add_days(3)?;
    let danger = snapshot.owner(&owner)?;
    assert_eq!(
        signal(&danger, "forecast_minimum")?.intent,
        AxIntent::Danger
    );
    assert_eq!(signal(&danger, "tax_reserve")?.intent, AxIntent::Danger);
    snapshot.inputs.outflows[0].due_day = snapshot.query.as_of_day.checked_add_days(4)?;
    assert_eq!(
        signal(&snapshot.owner(&owner)?, "tax_reserve")?.intent,
        AxIntent::Neutral
    );
    // Monday snapshot. Payroll leaves 20 units, with the last debit outside the warning window.
    snapshot.inputs.accounts[0].balance = Money::new(80, RUB)?;
    for (row, (offset, amount)) in
        snapshot
            .inputs
            .outflows
            .iter_mut()
            .zip([(1, 30), (3, 30), (4, 15), (3, 10)])
    {
        row.due_day = snapshot.query.as_of_day.checked_add_days(offset)?;
        row.outstanding = Money::new(amount, RUB)?;
    }
    use AxIntent::{Danger, Neutral};
    for (credit, reserve, free, tax_intent, cash_intent) in [
        (39, 36, -16, Danger, Danger),
        (40, 35, -15, Neutral, Danger),
        (55, 20, 0, Neutral, Neutral),
        (60, 15, 5, Neutral, Neutral),
        (76, 0, 20, Neutral, Neutral),
    ] {
        snapshot.inputs.ens_credit = Money::new(credit, RUB)?;
        let screen = snapshot.owner(&owner)?;
        let tax = signal(&screen, "tax_reserve")?;
        assert_eq!(tax.value, WireMoney::new(reserve, RUB));
        assert_eq!(tax.intent, tax_intent);
        for id in ["free_cash", "forecast_minimum"] {
            let card = signal(&screen, id)?;
            assert_eq!(card.value, WireMoney::new(free, RUB));
            assert_eq!(card.intent, cash_intent);
        }
    }
    snapshot.analytics.comparison.tax_reserve.currency = CurrencyCode::EUR;
    assert!(snapshot.owner(&owner).is_err());
    Ok(())
}

#[test]
fn axf_compiler_2d_budget_and_no_modal_stack() -> Result {
    let chief = compiler(ShellPersona::ChiefAccountant);
    let screen = chief_workbench_schema(&chief)?;
    let restricted = AxfCompiler {
        eligible: &|id| id != "source_pane",
        pdp: &|id| id != "mgmt_preview",
        in_budget: &|id| id != "post_primary",
        ..chief
    };
    let filtered = chief_workbench_schema(&restricted)?;
    let bytes = String::from_utf8(canonicalize_jcs_bytes(&filtered)?)?;
    for hidden in [
        "source_pane",
        "ocr_bbox_json",
        "mgmt_preview",
        "posting_toolbar",
        "Ctrl+Enter",
    ] {
        assert!(!bytes.contains(hidden), "leaked {hidden}");
    }
    assert!(bytes.contains("rsbu_preview"));
    assert!(chief_workbench_schema(&compiler(ShellPersona::Owner)).is_err());

    let resolve = |children: Vec<Value>, modal: &[&str]| {
        let mut doc = screen.document.clone();
        doc.schema_json["root"]["children"] = Value::Array(children);
        chief.compile(
            doc,
            BTreeMap::new(),
            modal.iter().map(|s| (*s).into()).collect(),
        )
    };
    let kpi = |i| json!({"component":"AfKpi","id":format!("kpi_{i}"),"label":"Metric","metricKey":"test.metric"});
    for (count, accepted) in [(25, true), (26, false)] {
        assert_eq!(
            resolve((0..count).map(kpi).collect(), &[]).is_ok(),
            accepted
        );
    }
    for (count, accepted) in [(9, true), (10, false)] {
        assert_eq!(resolve((0..count).map(|i|json!({"component":"AfSection","id":format!("section_{i}"),"title":"Section","children":[kpi(i)]})).collect(),&[]).is_ok(),accepted);
    }
    let card = json!({"component":"AfCard","id":"card","title":"Metric","children":[kpi(1)]});
    let section =
        json!({"component":"AfSection","id":"section","title":"Metrics","children":[card]});
    assert!(resolve(vec![section.clone()], &["card"]).is_ok());
    assert!(resolve(vec![section.clone()], &["section", "card"]).is_err());
    assert!(
        resolve(
            vec![json!({"component":"AfTabs","id":"tabs","children":[section]})],
            &[]
        )
        .is_err()
    );

    let action = json!({"actionId":"post","command":"docs.post_primary","label":"Post","emphasis":"primary"});
    let toolbar =
        |actions: Vec<Value>| json!({"component":"AfToolbar","id":"toolbar","actions":actions});
    let mut second = action.clone();
    second["actionId"] = json!("post_next");
    assert!(resolve(vec![toolbar(vec![action.clone(), second])], &[]).is_err());
    let mut http = action.clone();
    http["endpoint"] = json!("/post");
    assert!(resolve(vec![toolbar(vec![http])], &[]).is_err());
    let mut unknown = action;
    unknown["command"] = json!("sql.execute");
    assert!(resolve(vec![toolbar(vec![unknown])], &[]).is_err());
    let snapshot = Snapshot::new()?;
    let owner = compiler(ShellPersona::Owner);
    let mut doc = snapshot.owner(&owner)?.document;
    let actions = &mut doc.schema_json["root"]["children"][2]["actions"];
    actions[0]["requiresHumanProof"] = json!(false);
    assert!(
        owner
            .compile(doc, BTreeMap::new(), BTreeSet::new())
            .is_err()
    );
    let private = AxfCompiler {
        pdp: &|id| id != "tax_reserve",
        ..owner
    };
    let hidden = snapshot.owner(&private)?;
    assert!(
        !hidden.bindings.contains_key("tax_reserve") && !hidden.bindings.contains_key("narrative")
    );
    Ok(())
}

#[test]
fn dual_persona_canonical_jcs_fixture_parity() -> Result {
    let owner = Snapshot::new()?.owner(&compiler(ShellPersona::Owner))?;
    let chief = chief_workbench_schema(&compiler(ShellPersona::ChiefAccountant))?;
    let catalog = CatalogGuard::from_schema().map_err(|e| format!("{e:?}"))?;
    for shell in [&owner, &chief] {
        catalog
            .validate_document(&shell.document)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(
            shell.document.schema_sha256,
            jcs_sha256_hex(&shell.document.schema_json)?
        );
    }
    let wire = canonicalize_jcs_bytes(&json!({"owner":owner,"chiefAccountant":chief}))?;
    assert_eq!(
        wire.as_slice(),
        include_bytes!("fixtures/dual_persona.json")
    );
    Ok(())
}

#[path = "support/persona.rs"]
mod persona;
use persona::ReceiptBus;

#[tokio::test]
async fn payment_draft_requires_fresh_session_bound_human_confirmation() -> Result {
    let owner = compiler(ShellPersona::Owner);
    let snapshot = Snapshot::new()?;
    let screen = snapshot.owner(&owner)?;
    let ctx = persona::context("owner");
    let order = PaymentId::from_parts(1, 0, 7);
    let bus = ReceiptBus::default();
    let confirm = async |shell: &CompiledShell,
                         actor: &aifina_core::TenantCtx,
                         action: &str,
                         proof: &HumanActorProof,
                         now| {
        shell
            .dispatch(
                &bus,
                actor,
                action,
                ShellMutation::ConfirmDraft {
                    order: &order,
                    proof,
                    now,
                    idempotency_key: "owner-confirm-payment".into(),
                },
            )
            .await
    };
    let evidence = |user, session, token: &str, age| HumanActorProof {
        actor_user_id: ActorId::from_parts(1, 0, user),
        session_id: SessionId::from_parts(1, 0, session),
        proof_token: token.into(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: age,
    };
    for (user, session, kind, token, age, now) in [
        (3, 4, ActorKind::Human, "", 300, 100),
        (3, 4, ActorKind::Human, " \t", 300, 100),
        (3, 4, ActorKind::Human, "future", 300, 99),
        (3, 4, ActorKind::Human, "zero", 0, 100),
        (3, 4, ActorKind::Human, "negative", -1, 100),
        (3, 4, ActorKind::Human, "expired", 1, 102),
        (3, 4, ActorKind::Human, "capped", 600, 401),
        (6, 4, ActorKind::Human, "wrong-user", 300, 101),
        (3, 9, ActorKind::Human, "wrong-session", 300, 101),
        (3, 4, ActorKind::Ai, "automated", 300, 101),
    ] {
        let mut actor = persona::context("owner");
        actor.actor_kind = kind;
        let proof = evidence(user, session, token, age);
        let error = confirm(&screen, &actor, "confirm_draft", &proof, now)
            .await
            .err()
            .ok_or("dispatch unexpectedly succeeded")?;
        assert_eq!(error.code, "aifina.auth.ai_execution_forbidden", "{token}");
    }
    let proof = evidence(3, 4, "test-confirmation", 600);
    for denied in ["confirm_draft", "owner_action_center"] {
        let hidden = snapshot.owner(&AxfCompiler {
            pdp: &|id| id != denied,
            ..owner
        })?;
        assert!(hidden.dialogs.is_empty());
        assert_eq!(
            confirm(&hidden, &ctx, "confirm_draft", &proof, 101)
                .await
                .err()
                .ok_or("dispatch unexpectedly succeeded")?
                .code,
            "aifina.auth.permission_denied"
        );
    }
    let chief = chief_workbench_schema(&compiler(ShellPersona::ChiefAccountant))?;
    assert_eq!(
        confirm(&chief, &ctx, "post_primary", &proof, 101)
            .await
            .err()
            .ok_or("dispatch unexpectedly succeeded")?
            .code,
        "aifina.auth.permission_denied"
    );
    assert!(bus.0.lock().map_err(|_| "bus poisoned")?.is_empty());
    assert_eq!(
        confirm(&screen, &ctx, "confirm_draft", &proof, 400)
            .await?
            .status_code,
        202
    );
    let commands = bus.0.into_inner().map_err(|_| "bus poisoned")?;
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].command_key, "bank.push_payment_order_draft");
    assert_eq!(commands[0].idempotency_key, "owner-confirm-payment");
    assert_eq!(
        commands[0].payload,
        json!({"orderId":"pay_00000000010000000000000007","humanProofToken":"test-confirmation"})
    );
    Ok(())
}
