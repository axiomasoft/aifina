//! Shared persona contract, exact-money projections, visibility and screen budgets.
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx, TenantId, WireMoney, canonicalize_jcs_bytes,
    jcs_sha256_hex,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, HumanActorProof};
use aifina_studio::{
    axf_compiler::{AxfCompiler, CompiledShell, ShellMutation, ShellPersona},
    chief_workbench_schema,
    domain::catalog_guard::CatalogGuard,
    owner_cockpit_schema,
    personas::{
        AxfBinding,
        owner_cockpit_schema::{
            AxIntent, AxfSignalData, CashOutlook, OwnerActionCenter, OwnerAnalytics, OwnerMeasures,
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
    assert_eq!(
        signal(&normal, "free_cash")?.value,
        WireMoney::new(1_150_000, RUB)
    );
    let reserve = signal(&normal, "tax_reserve")?;
    assert_eq!(reserve.value, WireMoney::new(80_000, RUB));
    assert_eq!(reserve.comparison.minor, 70_000);
    assert_eq!(reserve.scheduled_days, Some([5, 25, 28]));
    for id in [
        "free_cash",
        "tax_reserve",
        "profit_mtd",
        "forecast_minimum",
        "overdue_receivables",
    ] {
        assert_eq!(signal(&normal, id)?.intent, AxIntent::Neutral);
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

// A ready bus lets this synchronous contract test observe the actual command and receipt.
struct ReceiptBus;
impl CommandBus for ReceiptBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        command: CommandEnvelope,
    ) -> BoxFuture<'a, std::result::Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(std::future::ready(Ok(CommandReceipt {
            cmd_receipt_id: ctx.correlation_id.clone(),
            status_code: 202,
            data: json!({"key":command.command_key,"orderId":command.payload["orderId"]}),
            idempotency_replayed: false,
        })))
    }
}

fn ready<F: Future>(f: F) -> Result<F::Output> {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match std::pin::pin!(f).poll(&mut cx) {
        std::task::Poll::Ready(value) => Ok(value),
        std::task::Poll::Pending => Err("expected synchronous test bus".into()),
    }
}

#[test]
fn payment_draft_requires_fresh_session_bound_human_confirmation() -> Result {
    let mut ctx = TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, 2),
        actor_id: ActorId::from_parts(1, 0, 3),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 5),
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let order = PaymentId::from_parts(1, 0, 7);
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "test-confirmation".into(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: 600,
    };
    let draft = |ctx: &TenantCtx, now| {
        OwnerActionCenter::confirmed_draft(ctx, &order, &proof, now, "owner-confirm-payment".into())
    };
    let owner = compiler(ShellPersona::Owner);
    let snapshot = Snapshot::new()?;
    let screen = snapshot.owner(&owner)?;
    let confirm = || ShellMutation::ConfirmDraft {
        order: &order,
        proof: &proof,
        now: 101,
        idempotency_key: "owner-confirm-payment".into(),
    };
    let receipt = ready(screen.dispatch(&ReceiptBus, &ctx, "confirm_draft", confirm()))??;
    assert_eq!(
        receipt.data,
        json!({"key":"bank.push_payment_order_draft","orderId":order})
    );
    let private = AxfCompiler {
        pdp: &|id| id != "confirm_draft",
        ..owner
    };
    let hidden = snapshot.owner(&private)?;
    assert!(!hidden.dialogs.contains("confirm_draft"));
    assert!(ready(hidden.dispatch(&ReceiptBus, &ctx, "confirm_draft", confirm()))?.is_err());
    let chief = chief_workbench_schema(&compiler(ShellPersona::ChiefAccountant))?;
    assert!(ready(chief.dispatch(&ReceiptBus, &ctx, "post_primary", confirm()))?.is_err());
    let post = CommandEnvelope {
        command_key: "docs.post_primary".into(),
        idempotency_key: "primary-post-once".into(),
        payload: json!({}),
    };
    assert_eq!(
        ready(chief.dispatch(
            &ReceiptBus,
            &ctx,
            "post_primary",
            ShellMutation::PostPrimary(post)
        ))??
        .data["key"],
        "docs.post_primary"
    );
    let command = draft(&ctx, 400)?;
    assert_eq!(
        command.payload,
        json!({"orderId":order,"humanProofToken":"test-confirmation"})
    );
    assert_eq!(command.command_key, "bank.push_payment_order_draft");
    assert!(draft(&ctx, 401).is_err());
    ctx.actor_kind = ActorKind::Ai;
    assert!(draft(&ctx, 101).is_err());
    ctx.actor_kind = ActorKind::Human;
    ctx.session_id = SessionId::from_parts(1, 0, 9);
    assert!(draft(&ctx, 101).is_err());
    Ok(())
}
