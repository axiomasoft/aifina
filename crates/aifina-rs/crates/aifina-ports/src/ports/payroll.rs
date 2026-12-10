//! Dependency-inverted payroll & HR port contracts (`0` runtime/DB/config dependencies).
//!
//! `aifina-store-pg` and `aifina-store-sqlite` implement [`DynAsyncPayrollRepo`] /
//! [`DynSyncPayrollRepo`], while `configs/payroll` implements [`PayrollCommandHandler`].

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, OrgId, OrgTimeZone, PartyId, PrefixedUlid,
    ProblemDetails, TenantCtx,
};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

mod abilities;
pub use abilities::{command_ability, query_ability};

/// Transaction-local inputs and effects for payroll calculations.
pub mod adjustment;
mod delivery;
mod repository;
pub use delivery::{Efs1DeliveryClaim, Efs1DeliveryClaims, Efs1DeliveryConfirmation};
pub use repository::{AsyncRepoAdapter, PayrollRepo, SyncRepoAdapter};

/// HR commands whose verification or delivery uses an external provider.
#[must_use]
pub fn uses_controlled_egress(key: &str) -> bool {
    matches!(key, "payroll.npd.confirm_receipt" | "hr.efs1.submit_signed")
}

/// Stored server-verified FNS NPD receipt confirmation (`EgressPort` verified before write TX).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedNpdReceiptRecord {
    /// Confirmation ULID (`npc_...`).
    pub id: PrefixedUlid,
    /// Target natural person ULID (`pty_...`).
    pub person_id: PrefixedUlid,
    /// FNS receipt UUID.
    pub receipt_uuid: String,
    /// Payee INN blind index derived from FNS response (never caller-claimed).
    pub payee_inn_blind_idx: String,
    /// Receipt issue date confirmed by FNS.
    pub issued_on: BusinessDate,
    /// Verified receipt amount in minor units.
    pub amount_minor: i64,
    /// Verified receipt currency.
    pub currency: CurrencyCode,
    /// Confirmed receipt status (`"VALID"`).
    pub status: String,
    /// SHA-256 hex digest of verified FNS response payload.
    pub proof_sha256: String,
    /// Host HMAC-SHA256 attestation over the verified confirmation envelope.
    pub attestation_hmac: String,
    /// Verification timestamp in UTC ms.
    pub verified_at_ms: i64,
    /// Register row ID that consumed this receipt (prevents reuse across payouts).
    #[serde(default)]
    pub consumed_by_register_id: Option<PrefixedUlid>,
}

/// Fiscal-year payroll register projection row for `StickyPayrollRouter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearPayrollRow {
    /// Owning organization ID.
    pub org_id: OrgId,
    /// Posting period (`YYYY-MM`).
    pub in_period_month: String,
    /// Optional department / CFD ID.
    pub direction_id: Option<String>,
    /// Cost account code (`20`/`25`/`26`/`44`).
    pub cost_account: String,
    /// Canonical person ID.
    pub person_id: String,
    /// Gross minor units.
    pub gross_minor: i64,
    /// Executive secret flag.
    pub is_executive_secret: bool,
}

/// Dual-slot encrypted HR PII vault row (`hr_pii_vault`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HrPiiVaultRecord {
    /// Vault row ULID (`hpv_...`).
    pub id: PrefixedUlid,
    /// Subject ULID (`sub_...`).
    pub subject_id: PrefixedUlid,
    /// 64-hex tenant-keyed SNILS blind index.
    pub snils_hmac_sha256_hex: String,
    /// Optional 64-hex tenant-keyed INN blind index.
    pub inn_hmac_sha256_hex: Option<String>,
    /// Operational PII AEAD ciphertext.
    pub operational_pii_ciphertext: Option<Vec<u8>>,
    /// Statutory 125-FZ archive PII AEAD ciphertext.
    pub statutory_archive_ciphertext: Vec<u8>,
    /// Archive lock state (`ACTIVE_HR`, ...).
    pub archive_lock_state: String,
}

/// Canonical deduplicated natural person (`hr_person`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HrPersonRecord {
    /// Person ULID (`pty_...`).
    pub id: PrefixedUlid,
    /// Vault row ULID.
    pub hr_pii_vault_id: PrefixedUlid,
    /// SNILS blind index.
    pub snils_blind_idx: String,
    /// Optional INN blind index.
    pub inn_blind_idx: Option<String>,
    /// Tax residency kind.
    pub tax_residency_kind: String,
    /// Sole executive body director flag.
    pub is_eio_director: bool,
    /// Canonical JCS children deduction spec.
    pub children_deduction_spec_jcs: String,
}

/// Staffing slot (`hr_staffing_slot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HrStaffingSlotRecord {
    /// Slot ULID (`hsl_...`).
    pub id: PrefixedUlid,
    /// Department / CFD ULID.
    pub direction_id: PrefixedUlid,
    /// Position title.
    pub position_title: String,
    /// 5-char OKZ code.
    pub okz_code_5: String,
    /// SOUT hazard class.
    pub sout_hazard_class: String,
    /// FTE capacity (`10000 = 1.00 FTE`).
    pub fte_limit_bps: i64,
    /// Monthly base salary in minor units.
    pub base_salary_minor: i64,
    /// Active flag.
    pub is_active: bool,
}

/// Individual employment or civil contract (`hr_employment`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HrEmploymentRecord {
    /// Employment ULID (`emp_...`).
    pub id: PrefixedUlid,
    /// Owning `hr_person.id`.
    pub person_id: PrefixedUlid,
    /// Optional staffing slot.
    pub staffing_slot_id: Option<PrefixedUlid>,
    /// Department / CFD.
    pub direction_id: PrefixedUlid,
    /// Employment kind (`PRIMARY_TD`, `INTERNAL_CONCURRENT`, `GPH_SERVICE`, ...).
    pub employment_kind: String,
    /// FTE fraction (`0..=10000`).
    pub fte_fraction_bps: i64,
    /// Regional coefficient bps (`10000 = 1.00`).
    pub rk_statutory_bps: i64,
    /// Northern allowance bps.
    pub sn_statutory_bps: i64,
    /// Executive secret flag.
    pub is_executive_secret: bool,
    /// Hire date.
    pub hired_on: BusinessDate,
    /// Optional termination date.
    pub terminated_on: Option<BusinessDate>,
}

/// Atomic EFS-1 outbox record (`hr_efs1_outbox`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HrEfs1OutboxRecord {
    /// Outbox ULID (`efs_...`).
    pub id: PrefixedUlid,
    /// Employment ULID.
    pub employment_id: PrefixedUlid,
    /// Signed order ID.
    pub signed_event_id: String,
    /// Event code (`HIRE`, `TERMINATION`, `GPH_START`, `GPH_END`, ...).
    pub event_code: String,
    /// GPH trauma insurance flag.
    pub gph_trauma_insured: bool,
    /// Event date.
    pub event_date: BusinessDate,
    /// Statutory deadline epoch ms.
    pub statutory_deadline_ts: i64,
    /// Lifecycle status (`QUEUED`, `SIGNED_SENT`, ...).
    pub status: String,
    /// Optional custody XML reference.
    pub xml_vaulter_ref: Option<String>,
}

/// Append-only payroll register record (`pay_calc_register`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayCalcRegisterRecord {
    /// Register ULID (`pcr_...`).
    pub id: PrefixedUlid,
    /// Person ULID.
    pub person_id: PrefixedUlid,
    /// Employment ULID.
    pub employment_id: PrefixedUlid,
    /// Optional department / CFD.
    pub direction_id: Option<PrefixedUlid>,
    /// Accounting posting period (`YYYY-MM`).
    pub in_period_month: String,
    /// Economic period (`YYYY-MM`).
    pub for_period_month: String,
    /// Inclusive start date.
    pub for_start_date: BusinessDate,
    /// Inclusive end date.
    pub for_end_date: BusinessDate,
    /// Component class (`TIME_BASED`, `LUMP_SUM`, ...).
    pub component_class: String,
    /// Component code.
    pub component_code: String,
    /// Priority band.
    pub priority_band: i32,
    /// PIT income code (`2000`, ...).
    pub pit_income_code: String,
    /// PIT base group (`RES_MAIN_5STEP`, `EXEMPT`, ...).
    pub pit_base_group: String,
    /// Retro delta flag (must be `false` in M1 Lite).
    pub is_retro_delta: bool,
    /// Optional retro reason.
    pub retro_reason: Option<String>,
    /// Superseded flag.
    pub is_superseded: bool,
    /// Optional displaced entry ID.
    pub displaces_entry_id: Option<PrefixedUlid>,
    /// Worked units in thousandths.
    pub worked_days_milli: i64,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// Mandatory sensitive flag (`true`).
    pub is_sensitive_entry: bool,
    /// External ZUP import key if imported.
    pub source_import_key: Option<String>,
    /// External ZUP import JCS SHA-256 digest.
    pub source_import_digest: Option<String>,
    /// Linked journal entry ID.
    pub posted_entry_id: Option<JournalEntryId>,
}

/// Sensitive payroll GL posting payload (`is_sensitive_entry = true` on both legs & pairs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitivePayrollPosting {
    /// Posting date.
    pub occurred_on: BusinessDate,
    /// Functional currency.
    pub currency: CurrencyCode,
    /// Debit account code.
    pub debit_account_code: String,
    /// Credit account code.
    pub credit_account_code: String,
    /// Positive amount in minor units.
    pub amount_minor: i64,
    /// Optional department / CFD (`None` for executive secret rollups).
    pub direction_id: Option<PrefixedUlid>,
    /// Optional article hot slot.
    pub article_id: Option<PrefixedUlid>,
    /// Optional counterparty hot slot (required when posting to `76.09` for NPD/GPH).
    pub party_id: Option<PartyId>,
    /// Optional contract hot slot (required when posting to `76.09` for NPD/GPH).
    pub contract_id: Option<PrefixedUlid>,
    /// Audit description (zero raw PII).
    pub description: String,
}

/// Typed read query sent from `configs/payroll` to Dual-DB store repositories.
#[derive(Debug, Clone)]
pub enum PayrollRepoQuery {
    /// Deduplicates `hr_person` by SNILS or INN blind index.
    FindPersonByBlindIdx {
        /// SNILS blind index.
        snils: String,
        /// Optional INN blind index.
        inn: Option<String>,
    },
    /// Loads all employments belonging to `person_id`.
    LoadPersonEmployments(PrefixedUlid),
    /// Loads a single employment by ID.
    LoadEmployment(PrefixedUlid),
    /// Loads non-working calendar dates in `[from, to]`.
    LoadNonWorkingDates(BusinessDate, BusinessDate),
    /// Reads active `payroll.engine_mode` (`M1_LITE` | `ZUP_FULL`).
    LoadEngineMode,
    /// Reads the organisation's IANA time zone (`org_setting` key `org.time_zone`, value
    /// `{"iana":"Europe/Moscow"}`). Answers `Europe/Moscow` when the setting is absent.
    LoadOrgTimeZone,
    /// Checks whether opposing reflection source already posted for `(person_id, month)`.
    HasReflectionConflict {
        /// Person ULID.
        person_id: PrefixedUlid,
        /// Posting month (`YYYY-MM`).
        month: String,
        /// `true` if caller is ZUP import, `false` if local M1 Lite.
        is_zup: bool,
    },
    /// Looks up a single person by `person_id`.
    LoadPerson(PrefixedUlid),
    /// Loads a single EFS-1 outbox row by ID.
    LoadEfs1Event(PrefixedUlid),
    /// Loads a stored `EgressPort`-verified NPD receipt confirmation by ID.
    LoadVerifiedNpdReceipt(PrefixedUlid),
    /// Looks up prior ZUP import digest by `import_key`.
    FindImportDigest(String),
}

/// Typed read answer returned by Dual-DB store repositories.
#[derive(Debug, Clone)]
pub enum PayrollRepoAnswer {
    /// Result of `FindPersonByBlindIdx` or `LoadPerson`.
    Person(Option<HrPersonRecord>),
    /// Result of `LoadPersonEmployments`.
    Employments(Vec<HrEmploymentRecord>),
    /// Result of `LoadEmployment`.
    Employment(Option<HrEmploymentRecord>),
    /// Result of `LoadEfs1Event`.
    Efs1Event(Option<HrEfs1OutboxRecord>),
    /// Result of `LoadVerifiedNpdReceipt`.
    VerifiedNpdReceipt(Option<VerifiedNpdReceiptRecord>),
    /// Result of `LoadNonWorkingDates`.
    Dates(Vec<BusinessDate>),
    /// Result of `LoadEngineMode`.
    EngineMode(String),
    /// Result of `LoadOrgTimeZone`.
    TimeZone(OrgTimeZone),
    /// Result of `HasReflectionConflict`.
    Bool(bool),
    /// Result of `FindImportDigest`.
    OptString(Option<String>),
}

/// Typed transactional mutation sent from `configs/payroll` to Dual-DB store repositories.
#[derive(Debug, Clone)]
pub enum PayrollRepoMutation {
    /// Atomically inserts `hr_pii_vault` and `hr_person`.
    InsertVaultAndPerson(HrPiiVaultRecord, HrPersonRecord),
    /// Inserts `hr_staffing_slot`.
    InsertStaffingSlot(HrStaffingSlotRecord),
    /// Atomically inserts `hr_employment` and `hr_efs1_outbox`.
    InsertEmploymentAndEfs1(HrEmploymentRecord, HrEfs1OutboxRecord),
    /// Terminates employment and queues `hr_efs1_outbox`.
    TerminateEmploymentAndEfs1(PrefixedUlid, BusinessDate, HrEfs1OutboxRecord),
    /// Inserts one WORM `pay_calc_register` row.
    InsertPayRegisterRow(PayCalcRegisterRecord),
    /// Posts one sealed sensitive GL entry (`is_sensitive_entry = true`).
    PostSensitiveEntry(SensitivePayrollPosting),
    /// Persists an `EgressPort`-verified NPD receipt confirmation.
    StoreVerifiedNpdReceipt(VerifiedNpdReceiptRecord),
    /// Marks a verified NPD receipt confirmation consumed by a posted register row.
    MarkNpdReceiptConsumed(PrefixedUlid, PrefixedUlid),
    /// Marks a `QUEUED` EFS-1 outbox row `SIGNED_SENT` (fails with 409 if not `QUEUED`).
    MarkEfs1SignedSent(PrefixedUlid, String),
}

/// Typed mutation receipt returned by Dual-DB store repositories.
#[derive(Debug, Clone)]
pub enum PayrollRepoReceipt {
    /// Void acknowledgement.
    Ack,
    /// Sealed sensitive journal entry ID.
    Entry(JournalEntryId),
}

/// Async (`Send`) store repository for PG TX2 execution.
pub trait DynAsyncPayrollRepo: Send {
    /// Executes one typed read query inside the open PG TX.
    fn query<'a>(
        &'a mut self,
        q: PayrollRepoQuery,
    ) -> BoxFuture<'a, Result<PayrollRepoAnswer, ProblemDetails>>;
    /// Executes one typed write mutation inside the open PG TX.
    fn mutate<'a>(
        &'a mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<PayrollRepoReceipt, ProblemDetails>>;
}

/// Sync store repository for SQLite `BEGIN IMMEDIATE` execution.
pub trait DynSyncPayrollRepo {
    /// Executes one typed read query inside the open SQLite TX.
    fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails>;
    /// Executes one typed write mutation inside the open SQLite TX.
    fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails>;
}

/// Host-injected payroll command dispatcher implemented by `configs/payroll`.
pub trait PayrollCommandHandler: Send + Sync {
    /// Plans an adjustment after the writer admits the command and loads its verified snapshot.
    fn plan_adjustment(
        &self,
        snapshot: &adjustment::AdjustmentSnapshot<'_>,
    ) -> Result<adjustment::AdjustmentPlan, ProblemDetails>;
    /// Returns the required RBAC ability for `key`, or `None` if not a payroll/HR command.
    fn ability(&self, key: &str) -> Option<&'static str>;
    /// Checks the current role on every call, including lookups of previously completed egress commands.
    fn authorize_egress(&self, ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails>;
    /// Optional 32-byte host-derived secret used to key outbox/receipt PII redaction HMAC digests.
    fn redaction_key_material(&self) -> Option<[u8; 32]> {
        None
    }
    /// Optional pre-transaction network/egress verification step executed strictly BEFORE opening
    /// the business write transaction (e.g. FNS NPD receipt confirmation, SFR EFS-1 container delivery).
    /// Returns `Ok(Some(prepared_json))` to substitute into TX dispatch, or `Ok(None)` when none needed.
    fn pre_tx_prepare<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _key: &'a str,
        _raw_json: &'a str,
        _now_ms: i64,
        _claims: &'a dyn Efs1DeliveryClaims,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async { Ok(None) })
    }
    /// Dispatches a payroll/HR command inside an async PG TX2.
    fn dispatch_async<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        repo: &'a mut dyn DynAsyncPayrollRepo,
        key: &'a str,
        raw_json: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>>;
    /// Dispatches a payroll/HR command inside a sync SQLite TX.
    fn dispatch_sync(
        &self,
        ctx: &TenantCtx,
        repo: &mut dyn DynSyncPayrollRepo,
        key: &str,
        raw_json: &str,
        now_ms: i64,
    ) -> Result<Option<String>, ProblemDetails>;
}

/// Default organisation time zone applied when `org.time_zone` is not configured.
pub const DEFAULT_ORG_TIME_ZONE: &str = "Europe/Moscow";

/// Resolves a stored `org.time_zone` value, falling back to [`DEFAULT_ORG_TIME_ZONE`] when
/// unset. A stored value that is not a valid IANA zone is an error, never silently replaced.
pub fn org_time_zone_or_default(stored: Option<String>) -> Result<OrgTimeZone, ProblemDetails> {
    OrgTimeZone::parse(stored.as_deref().unwrap_or(DEFAULT_ORG_TIME_ZONE)).map_err(|e| {
        ProblemDetails::from_code("aifina.payroll.invalid_org_time_zone", e.to_string())
            .with_status(500)
    })
}
