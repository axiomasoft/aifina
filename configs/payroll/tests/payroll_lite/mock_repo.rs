//! In-memory `PayrollRepo` and `EgressPort` test doubles for fast `M1 HR Lite` unit tests.

use aifina_ports::ports::payroll::{
    Efs1DeliveryClaim, Efs1DeliveryClaims, Efs1DeliveryConfirmation,
};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use aifina_config_payroll::ports::{
    HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord, HrPiiVaultRecord,
    PayCalcRegisterRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, SensitivePayrollPosting, VerifiedNpdReceiptRecord,
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId, Money, OrgId,
    OrgTimeZone, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::ports::payroll::org_time_zone_or_default;
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use serde_json::Value;

#[derive(Default)]
pub(super) struct MemRepo {
    pub(super) vaults: Vec<HrPiiVaultRecord>,
    pub(super) persons: Vec<HrPersonRecord>,
    pub(super) emps: Vec<HrEmploymentRecord>,
    pub(super) efs1: Vec<HrEfs1OutboxRecord>,
    pub(super) reg: Vec<PayCalcRegisterRecord>,
    pub(super) posts: Vec<SensitivePayrollPosting>,
    pub(super) imports: BTreeMap<String, String>,
    pub(super) npd_receipts: BTreeMap<PrefixedUlid, VerifiedNpdReceiptRecord>,
    pub(super) nw: Vec<BusinessDate>,
    /// Organisation zone; `None` answers the `Europe/Moscow` default like the stores.
    pub(super) tz: Option<OrgTimeZone>,
}

impl PayrollRepo for MemRepo {
    async fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails> {
        Ok(match q {
            PayrollRepoQuery::FindPersonByBlindIdx { snils, inn } => PayrollRepoAnswer::Person(
                self.persons
                    .iter()
                    .find(|p| {
                        p.snils_blind_idx == snils || (inn.is_some() && p.inn_blind_idx == inn)
                    })
                    .cloned(),
            ),
            PayrollRepoQuery::LoadPerson(pid) => {
                PayrollRepoAnswer::Person(self.persons.iter().find(|p| p.id == pid).cloned())
            }
            PayrollRepoQuery::LoadPersonEmployments(pid) => PayrollRepoAnswer::Employments(
                self.emps
                    .iter()
                    .filter(|e| e.person_id == pid)
                    .cloned()
                    .collect(),
            ),
            PayrollRepoQuery::LoadEmployment(id) => {
                PayrollRepoAnswer::Employment(self.emps.iter().find(|e| e.id == id).cloned())
            }
            PayrollRepoQuery::LoadEfs1Event(id) => {
                PayrollRepoAnswer::Efs1Event(self.efs1.iter().find(|e| e.id == id).cloned())
            }
            PayrollRepoQuery::LoadVerifiedNpdReceipt(id) => {
                PayrollRepoAnswer::VerifiedNpdReceipt(self.npd_receipts.get(&id).cloned())
            }
            PayrollRepoQuery::LoadNonWorkingDates(from, to) => {
                assert_eq!(from, to);
                let closed =
                    from.inner().weekday().to_monday_one_offset() >= 6 || self.nw.contains(&from);
                PayrollRepoAnswer::Dates(closed.then_some(from).into_iter().collect())
            }
            PayrollRepoQuery::LoadEngineMode => PayrollRepoAnswer::EngineMode("M1_LITE".into()),
            PayrollRepoQuery::LoadOrgTimeZone => PayrollRepoAnswer::TimeZone(match &self.tz {
                Some(tz) => tz.clone(),
                None => org_time_zone_or_default(None)?,
            }),
            PayrollRepoQuery::HasReflectionConflict {
                person_id,
                month,
                is_zup,
            } => PayrollRepoAnswer::Bool(self.reg.iter().any(|r| {
                r.person_id == person_id
                    && r.in_period_month == month
                    && (r.source_import_key.is_some() != is_zup)
            })),
            PayrollRepoQuery::FindImportDigest(k) => {
                PayrollRepoAnswer::OptString(self.imports.get(&k).cloned())
            }
        })
    }

    async fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        _: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails> {
        match m {
            PayrollRepoMutation::InsertVaultAndPerson(v, p) => {
                self.vaults.push(v);
                self.persons.push(p);
            }
            PayrollRepoMutation::InsertStaffingSlot(_) => {}
            PayrollRepoMutation::InsertEmploymentAndEfs1(e, f) => {
                self.emps.push(e);
                self.efs1.push(f);
            }
            PayrollRepoMutation::TerminateEmploymentAndEfs1(id, d, f) => {
                if let Some(e) = self.emps.iter_mut().find(|e| e.id == id) {
                    e.terminated_on = Some(d);
                }
                self.efs1.push(f);
            }
            PayrollRepoMutation::InsertPayRegisterRow(r) => {
                if let (Some(k), Some(d)) = (&r.source_import_key, &r.source_import_digest) {
                    self.imports.insert(k.clone(), d.clone());
                }
                self.reg.push(r);
            }
            PayrollRepoMutation::PostSensitiveEntry(p) => {
                self.posts.push(p);
                return Ok(PayrollRepoReceipt::Entry(JournalEntryId::generate()));
            }
            PayrollRepoMutation::StoreVerifiedNpdReceipt(r) => {
                self.npd_receipts.insert(r.id.clone(), r);
            }
            PayrollRepoMutation::MarkNpdReceiptConsumed(cid, rid) => {
                if let Some(r) = self.npd_receipts.get_mut(&cid) {
                    r.consumed_by_register_id = Some(rid);
                }
            }
            PayrollRepoMutation::MarkEfs1SignedSent(id, r) => {
                let ev = self
                    .efs1
                    .iter_mut()
                    .find(|e| e.id == id && e.status == "QUEUED")
                    .ok_or_else(|| {
                        ProblemDetails::from_code("aifina.payroll.efs1_not_queued", "not queued")
                            .with_status(409)
                    })?;
                ev.status = "SIGNED_SENT".into();
                ev.xml_vaulter_ref = Some(r);
            }
        }
        Ok(PayrollRepoReceipt::Ack)
    }
}

pub(super) struct MockEgress {
    pub(super) count: AtomicUsize,
    pub(super) status: u16,
    pub(super) body: Value,
}

impl MockEgress {
    pub(super) fn calls(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

impl EgressPort for MockEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        self.count.fetch_add(1, Ordering::SeqCst);
        let (st, bytes) = (
            self.status,
            serde_json::to_vec(&self.body).unwrap_or_default(),
        );
        Box::pin(async move {
            Ok(EgressResponse {
                status_code: st,
                headers: BTreeMap::new(),
                body_bytes: bytes,
            })
        })
    }
}

pub(super) struct UnansweredSubmission;

impl EgressPort for UnansweredSubmission {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(std::future::pending())
    }
}

pub(super) fn bd(s: &str) -> BusinessDate {
    BusinessDate::parse(s).unwrap_or_else(|_| unreachable!())
}

pub(super) fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).unwrap_or_else(|_| unreachable!())
}

pub(super) fn test_ctx() -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "builtin.payroll_specialist".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

pub(super) struct Claims {
    event: PrefixedUlid,
    state: Mutex<Option<Efs1DeliveryClaim>>,
}

impl Claims {
    pub(super) fn new(event: PrefixedUlid) -> Self {
        Self {
            event,
            state: Mutex::default(),
        }
    }
}

impl Efs1DeliveryClaims for Claims {
    fn claim<'a>(
        &'a self,
        event: &'a PrefixedUlid,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Efs1DeliveryClaim, ProblemDetails>> {
        Box::pin(async move {
            if *event != self.event {
                return Err(Efs1DeliveryClaim::conflict());
            }
            let mut s = self
                .state
                .lock()
                .map_err(|_| Efs1DeliveryClaim::conflict())?;
            match s.as_ref() {
                None => {
                    *s = Some(Efs1DeliveryClaim::Acquired);
                    Ok(Efs1DeliveryClaim::Acquired)
                }
                Some(Efs1DeliveryClaim::Confirmed(a)) => {
                    Ok(Efs1DeliveryClaim::Confirmed(a.clone()))
                }
                Some(_) => Ok(Efs1DeliveryClaim::AwaitingAcknowledgement),
            }
        })
    }

    fn acknowledge<'a>(
        &'a self,
        _: &'a PrefixedUlid,
        _: &'a str,
        ack: &'a Efs1DeliveryConfirmation,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            *self
                .state
                .lock()
                .map_err(|_| Efs1DeliveryClaim::conflict())? =
                Some(Efs1DeliveryClaim::Confirmed(ack.clone()));
            Ok(())
        })
    }
}
