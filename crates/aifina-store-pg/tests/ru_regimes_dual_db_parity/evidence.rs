//! Identical persisted projections for each dialect. Generated IDs are checked against
//! receipts and foreign keys before comparing business columns between stores.
use super::{
    OrgId, TestResult, canonicalize_jcs_string, json,
    scenario::{AUSN, Records},
};
use aifina_core::{CommandReceiptId, ProblemDetails};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::regimes::{
    AusnOutboxRelayStore,
    ausn_bank_markup_outbox::{AUSN_MARKUP_OUTBOX_TOPIC, AusnBankMarkupOutboxDispatcher},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(super) const TABLES: [&str; 3] = [
    "ru_tax_loss_pool",
    "ru_ausn_monthly_settlement",
    "ru_patent_registry",
];

// No application status filters. Extra writes from rejected commands or replay fail these checks.
pub(super) const BALANCES: [(&str,&[&str]);4] = [
    ("SELECT concat_ws('/',origin_tax_year,currency_code,original_loss_minor,utilized_loss_minor,remaining_loss_minor,status)
      FROM ru_tax_loss_pool WHERE org_id=$1 ORDER BY origin_tax_year",
     &["2024/RUB/100000/100000/0/EXHAUSTED","2025/RUB/200000/150000/50000/OPEN"]),
    ("SELECT concat_ws('/',period_month,ausn_object,currency_code,local_projected_tax_minor,sfr_injury_minor,bank_markup_deadline_on,payment_due_on,status)
      FROM ru_ausn_monthly_settlement WHERE org_id=$1",
     &["2026-03/INCOME_MINUS_EXP_20/RUB/3000000/24658/2026-04-07/2026-04-25/MARKUP_SUBMITTED"]),
    ("SELECT concat_ws('/',patent_number,oktmo,activity_code,valid_from,valid_to,currency_code,potential_annual_income_minor,
        calculated_patent_tax_minor,pay_1_due_on,pay_1_minor,pay_2_due_on,pay_2_minor,insurance_reduction_1112021_minor,status)
      FROM ru_patent_registry WHERE org_id=$1",
     &["PAT-2026/45000000/47.11/2026-01-01/2026-12-31/RUB/100000000/6000000/2026-03-31/2000000/2026-12-31/4000000/300000/ACTIVE"]),
    // 500,000 revenue less the 50% FIFO cap leaves 250,000. FB = 8%, RB = 17%.
    ("SELECT concat_ws('/',e.description,l.side,a.code,l.currency,l.base_amount_minor)
      FROM fin_journal_entry e JOIN fin_month_close_run r ON (r.org_id,r.id)=(e.org_id,e.close_run_id)
      JOIN fin_entry_seal s ON (s.org_id,s.entry_id)=(e.org_id,e.id)
      JOIN fin_journal_line l ON (l.org_id,l.entry_id)=(e.org_id,e.id)
      JOIN fin_account_version a ON (a.org_id,a.id)=(l.org_id,l.account_version_id)
      WHERE e.org_id=$1 AND e.posting_period='2026-06' AND e.book_code='RSBU'
        AND r.status='SUCCEEDED' AND e.recon_bridge_code='CURRENT_PROFIT_TAX'
      ORDER BY e.description,l.line_no",
     &["Stage 8 OSNO (FB, 2026-06)/debit/99.02.Т/RUB/20000",
       "Stage 8 OSNO (FB, 2026-06)/credit/68.04.1/RUB/20000",
       "Stage 8 OSNO (RB, 2026-06)/debit/99.02.Т/RUB/42500",
       "Stage 8 OSNO (RB, 2026-06)/credit/68.04.1/RUB/42500"]),
];

pub(super) const EVENTS: &str =
    "SELECT event_id,topic,status,payload_jcs,occurred_at_ms FROM sys_outbox
    WHERE org_id=$1 AND topic='ru.ausn.bank_markup.v1_3_3'";
pub(super) type Event = (String, String, String, String, i64);

fn payload(r: &Records) -> TestResult<String> {
    Ok(canonicalize_jcs_string(&json!({
        "aggregateId":r.markup.aggregate,"settlementId":r.markup.aggregate,"filingUnitId":AUSN,
        "periodMonth":"2026-03","ausnObject":"INCOME_MINUS_EXP_20","status":"MARKUP_SUBMITTED",
        "protocolVersion":"1.3.3","bankMarkupDeadlineOn":"2026-04-07","paymentDueOn":"2026-04-25",
        "localProjectedTax":{"currency":"RUB","minor":"3000000"},"sfrInjury":{"currency":"RUB","minor":"24658"},
        "minTaxApplied":true,"confirmedOpsCount":2,"idempotencyKey":"metadata-contract-submit",
        "operations":[
            {"amount":{"currency":"RUB","minor":"100000000"},"classification":"TAXABLE_INC","confirmed":true},
            {"amount":{"currency":"RUB","minor":"95000000"},"classification":"TAXABLE_EXP","confirmed":true}
        ]
    }))?)
}

pub(super) fn check_event(r: &Records, events: Vec<Event>, id: &str, status: &str) -> TestResult {
    CommandReceiptId::parse(id)?;
    assert_eq!(
        events,
        [(
            id.to_owned(),
            AUSN_MARKUP_OUTBOX_TOPIC.to_owned(),
            status.to_owned(),
            payload(r)?,
            r.submitted
        )]
    );
    Ok(())
}

struct Bank {
    org: OrgId,
    id: String,
    body: String,
    calls: AtomicUsize,
}

impl EgressPort for Bank {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(req.org_id, self.org);
            assert_eq!(req.headers["X-Ausn-Protocol"], "1.3.3");
            assert_eq!(req.headers["Idempotency-Key"], self.id);
            assert_eq!(req.body_bytes.as_deref(), Some(self.body.as_bytes()));
            assert_eq!(self.calls.fetch_add(1, Ordering::SeqCst), 0);
            Ok(EgressResponse {
                status_code: 202,
                headers: Default::default(),
                body_bytes: b"{}".to_vec(),
            })
        })
    }
}

pub(super) async fn relay(
    store: &mut impl AusnOutboxRelayStore,
    org: &OrgId,
    r: &Records,
    id: &str,
) -> TestResult {
    let bank = Arc::new(Bank {
        org: org.clone(),
        id: id.to_owned(),
        body: payload(r)?,
        calls: AtomicUsize::new(0),
    });
    let dispatcher = AusnBankMarkupOutboxDispatcher::new(
        bank.clone(),
        "ausn_bank",
        "https://bank.invalid/markup",
        None,
    );
    let sent = dispatcher.relay_pending(store, org).await?;
    assert_eq!(sent, [aifina_core::PrefixedUlid::parse(id)?]);
    assert!(dispatcher.relay_pending(store, org).await?.is_empty());
    assert_eq!(bank.calls.load(Ordering::SeqCst), 1);
    Ok(())
}
