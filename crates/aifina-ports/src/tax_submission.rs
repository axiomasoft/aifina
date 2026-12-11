//! Port 2: TKS tax reporting submission and ENS reconciliation port (`TaxSubmissionPort`).

use aifina_core::{BusinessDate, OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::{BoxFuture, HumanActorProof};

/// Supported statutory tax/reporting agencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxAgency {
    /// Federal Tax Service (ФНС).
    Fns,
    /// Social Fund of Russia (СФР).
    Sfr,
    /// Federal State Statistics Service (Росстат).
    Rosstat,
}

/// MChD attachment accompanying a TKS submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MchdAttachment {
    /// MChD UUID/GUID.
    pub mchd_guid: String,
    /// Format version (`FNS_5_03`, `EMCHD_1_003`, `SFR_2_0`).
    pub format_version: String,
    /// Raw MChD XML bytes.
    pub xml_bytes: Vec<u8>,
    /// Detached signature bytes.
    pub signature_bytes: Vec<u8>,
}

/// Prepared TKS v7.3 transport container and digest for client-side QES signing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedTksSubmission {
    /// Submission identifier (`tax_...`).
    pub submission_id: PrefixedUlid,
    /// Transport container bytes (TKS v7.3).
    pub transport_container_bytes: Vec<u8>,
    /// Exact payload/digest bytes to be signed by the client's QES key.
    pub digest_to_sign_bytes: Vec<u8>,
    /// GOST R 34.11-2012 digest OID.
    pub digest_algorithm_oid: String,
}

/// Receipt from operator after submitting a signed TKS container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TksPdoReceipt {
    /// Submission identifier.
    pub submission_id: PrefixedUlid,
    /// Operator name (`Astral.Platform` or `Kontur.Extern`).
    pub operator_name: String,
    /// Assigned TKS docflow identifier.
    pub docflow_id: String,
    /// Acceptance timestamp in Unix epoch seconds.
    pub accepted_at_epoch_seconds: i64,
}

/// State of `tks_docflow` state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TksDocflowState {
    /// Queued locally.
    Queued,
    /// Sent to TKS operator.
    Sent,
    /// Delivered by operator.
    DeliveredOperator,
    /// Received by agency.
    ReceivedFns,
    /// Accepted.
    Accepted,
    /// Rejected.
    Rejected,
    /// Clarification requested.
    ClarificationRequested,
}

/// Single docflow or incoming demand update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TksDocflowItem {
    /// Docflow identifier.
    pub docflow_id: String,
    /// Current docflow state.
    pub state: TksDocflowState,
    /// `true` for incoming demand КНД 1165050.
    pub is_demand_knd_1165050: bool,
    /// Statutory deadline in business days (6, 5, or 10).
    pub response_deadline_business_days: u32,
    /// `true` when 6-business-day receipt timer triggers `ART76_BLOCK_RISK`.
    pub art76_block_risk: bool,
    /// Update timestamp in Unix epoch seconds.
    pub updated_at_epoch_seconds: i64,
}

/// Delta returned by [`TaxSubmissionPort::poll_docflow_and_demands`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TksDocflowDelta {
    /// Updated docflow and demand items.
    pub items: Vec<TksDocflowItem>,
    /// Next cursor token.
    pub next_cursor_token: String,
}

/// Response XML from ENS ION reconciliation (КНД 1166101 -> 1160082 / 1120502).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsIonResponseXml {
    /// Reconciliation date.
    pub as_of_date: BusinessDate,
    /// XML Справка о сальдо ЕНС (КНД 1160082).
    pub balance_certificate_1160082_xml: Vec<u8>,
    /// XML Справка о принадлежности ЕНП (КНД 1120502).
    pub payment_allocation_1120502_xml: Vec<u8>,
}

/// Port 2: TKS reporting submission and ENS reconciliation port (0 auto-signing).
pub trait TaxSubmissionPort: Send + Sync {
    /// Prepares TKS v7.3 transport container and digest for client-side QES.
    fn prepare_transport_container<'a>(
        &'a self,
        org_id: &'a OrgId,
        agency: TaxAgency,
        form_knd: &'a str,
        validated_xml_win1251: &'a [u8],
        mchd: Option<&'a MchdAttachment>,
    ) -> BoxFuture<'a, Result<PreparedTksSubmission, ProblemDetails>>;

    /// Submits a client-signed container (`ai_forbidden = true`, requires [`HumanActorProof`]).
    fn submit_signed_container<'a>(
        &'a self,
        org_id: &'a OrgId,
        submission_id: &'a PrefixedUlid,
        human_proof: &'a HumanActorProof,
        client_detached_cades_bes: &'a [u8],
    ) -> BoxFuture<'a, Result<TksPdoReceipt, ProblemDetails>>;

    /// Polls `tks_docflow` state machine and incoming КНД 1165050 demands.
    fn poll_docflow_and_demands<'a>(
        &'a self,
        org_id: &'a OrgId,
        cursor_token: &'a str,
    ) -> BoxFuture<'a, Result<TksDocflowDelta, ProblemDetails>>;

    /// Requests ENS ION reconciliation (КНД 1166101 v5.07).
    fn request_ens_ion_reconciliation<'a>(
        &'a self,
        org_id: &'a OrgId,
        as_of_date: BusinessDate,
        signed_ion_request_xml: &'a [u8],
    ) -> BoxFuture<'a, Result<EnsIonResponseXml, ProblemDetails>>;
}
