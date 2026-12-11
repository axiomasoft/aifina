//! State and effects of authenticated insurance-case messages.
pub mod approval;
pub mod delivery;
use aifina_config_payroll::application::earnings::{EarningsPlan, Event, Snapshot, calculate};
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::ports::payroll::adjustment::CatalogAttributes;
use approval::SignedReply;
type Result<T> = std::result::Result<T, ProblemDetails>;

pub(crate) fn conflict(why: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.sedo_conflict", why).with_status(409)
}
/// Durable case phase. Certificate closure and operator acceptance are distinct.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    /// Medical absence reserved.
    #[default]
    Open,
    /// Certificate closed; the employer expense has been planned.
    Certified,
    /// Waiting for an approved reply.
    Requested,
    /// Reply queued under its immutable effect key.
    Submitted,
    /// Positive protocol receipt.
    Accepted,
    /// Certificate annulled.
    Cancelled,
}
/// Persisted case state plus independent earnings inquiry and original request deadline.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CaseState {
    /// Current protocol phase.
    pub phase: Phase,
    /// Cutoff retained throughout corrections and supplemental requests.
    pub deadline: Option<BusinessDate>,
    /// A 32010 earnings inquiry awaits its 32110 response.
    pub awaiting_earnings: bool,
    /// Whether this certificate has already produced its employer charge.
    pub certified: bool,
}
/// Incoming 10910 status, typed requests, outbound reply and receipt.
pub enum Message<'a> {
    /// Open/update absence, close for calculation, or annul.
    Certificate(Phase),
    /// 10010 or supplemental 32210. Calendar starts on the day after receipt.
    Request(&'a [bool]),
    /// Supplemental 32210 data for the outstanding 10010.
    Prefill,
    /// 32010 when true, 32110 when false.
    Earnings(bool),
    /// Verified 10110 for this exact case.
    Reply(&'a TenantCtx, i64, Option<&'a SignedReply>),
    /// Positive or negative 10510.
    Receipt(bool),
}
/// Materialize the row in the message log only for a newly applied transition.
#[derive(Default)]
pub struct Transition {
    /// State to persist; absent only for a duplicate.
    pub state: Option<CaseState>,
    /// First notification for the third working day.
    pub notify: bool,
    /// Closed certificate requires calculation.
    closed: Option<PrefixedUlid>,
}
impl Transition {
    /// Case whose first certificate closure must post in the transition transaction.
    pub fn closed_case(&self) -> Option<&PrefixedUlid> {
        self.closed.as_ref()
    }

    /// Produce the one employer expense at certificate closure.
    pub fn employer_plan(
        &self,
        s: &Snapshot<'_>,
        catalog: &CatalogAttributes,
        digest: [u8; 32],
    ) -> Result<Option<EarningsPlan>> {
        let Some(id) = &self.closed else {
            return Ok(None);
        };
        if id != s.source.0 || !matches!(s.event, Event::Sickness(_)) {
            return Err(crate::engines::bad_pack(
                "expected closed medical certificate",
            ));
        }
        calculate(s, catalog, digest).map(Some)
    }
}
/// Apply under the case lock. Prior digest belongs to this org and external message ID.
pub fn transition(
    id: &PrefixedUlid,
    prior: Option<CaseState>,
    message: Message<'_>,
    digests: ([u8; 32], Option<[u8; 32]>),
    received: BusinessDate,
) -> Result<Transition> {
    if let Message::Reply(ctx, now, reply) = message {
        reply
            .ok_or_else(crate::engines::tks::approval::forbidden)?
            .check(ctx, id, now)?;
    }
    if let Some(old) = digests.1 {
        return (old == digests.0)
            .then(Transition::default)
            .ok_or_else(|| conflict("message ID digest changed"));
    }
    use Phase::*;
    let mut state = prior.unwrap_or_default();
    let mut effect = Transition::default();
    match (prior.map(|s| s.phase), message) {
        (None | Some(Open), Message::Certificate(Open)) => (),
        (Some(Open | Requested), Message::Certificate(Certified)) if !state.certified => {
            if state.phase == Open {
                state.phase = Certified;
            }
            state.certified = true;
            effect.closed = Some(id.clone());
        }
        (Some(Open | Requested | Certified), Message::Certificate(Cancelled)) => {
            state.phase = Cancelled
        }
        (Some(Open | Certified | Requested), Message::Request(calendar)) => {
            if state.deadline.is_none() {
                let (offset, _) = calendar
                    .iter()
                    .enumerate()
                    .filter(|(_, works)| **works)
                    .nth(2)
                    .ok_or_else(|| crate::engines::bad_pack("missing third working day"))?;
                let days = i32::try_from(offset + 1).map_err(crate::engines::bad_pack)?;
                state.deadline = Some(
                    received
                        .checked_add_days(days)
                        .map_err(crate::engines::bad_pack)?,
                );
                effect.notify = true;
            }
            state.phase = Requested;
        }
        (Some(Open | Certified | Requested), Message::Earnings(request))
            if request != state.awaiting_earnings =>
        {
            state.awaiting_earnings = request
        }
        (Some(Requested), Message::Prefill) => (),
        (Some(Requested), Message::Reply(..)) => state.phase = Submitted,
        (Some(Submitted), Message::Receipt(accepted)) => {
            state.phase = if accepted { Accepted } else { Requested }
        }
        _ => return Err(conflict("invalid insurance case transition")),
    }
    effect.state = Some(state);
    Ok(effect)
}
