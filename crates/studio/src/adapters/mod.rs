//! Studio CQRS registration and product-specific persona adapters.

pub use erp_sdk_studio::adapters::{dispatch, form_edit, grid_window};

/// Product and SDK form files share one parser and validation pipeline.
pub mod yaml_loader {
    use std::path::Path;

    pub use erp_sdk_studio::adapters::yaml_loader::{LinkDefinition, LoadedForm, load};
    use aifina_core::ProblemDetails;

    /// Both file extensions are restricted to the studio directory.
    pub fn load_file(path: &Path) -> Result<LoadedForm, ProblemDetails> {
        if path.parent().is_some_and(|p| p.ends_with("studio"))
            && path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.ends_with(".aifina.yaml"))
        {
            return load(&std::fs::read_to_string(path).map_err(crate::domain::invalid)?);
        }
        erp_sdk_studio::adapters::yaml_loader::load_file(path)
    }

    #[test]
    fn product_forms_use_the_same_catalog_parser() -> Result<(), Box<dyn std::error::Error>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs/payroll/studio/payroll_zup_statutory_workbench.aifina.yaml");
        assert_eq!(
            load_file(&path)?.jcs,
            load(&std::fs::read_to_string(&path)?)?.jcs
        );
        for bad in ["elsewhere/file.aifina.yaml", "studio/file.yaml"] {
            let error = load_file(Path::new(bad))
                .err()
                .ok_or("unexpected non-studio form")?;
            assert_eq!(error.detail, "Expected studio/*.axioma.yaml");
        }
        Ok(())
    }
}

/// Built-in direct-entry and journal schema used by native and web bootstrap.
pub const ACCOUNT_CARD_SCHEMA: &str = include_str!("account_card.json");

pub mod palette_search;
pub mod pending_recovery;
pub mod persona;
pub mod receipt_profile;
pub(crate) mod ux;
#[cfg(test)]
mod ux_tests;

use crate::domain::{
    catalog_guard::CatalogGuard,
    form_session::{EditReceipt, FormError, FormSession, PasteTsvRange, StateToken},
    grid_window::GridWindowDto,
};
use crate::ports::domain_calculator::DomainCalculator;
use grid_window::{WindowRequest, fetch_window};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{BoxFuture, SemanticQuery, UiSchemaDocument, UiSchemaProvider};
use std::sync::Mutex;

/// Canonical checkpoint for the host's undo and recovery stack.
pub fn form_checkpoint(form: &FormSession) -> Result<StateToken, FormError> {
    form.state_token(zstd::bulk::compress, |bytes| {
        *blake3::hash(bytes).as_bytes()
    })
}

/// Resolve the same validated built-in account card on both transports.
pub struct AccountCard;

impl UiSchemaProvider for AccountCard {
    fn get_ui_schema<'a>(
        &'a self,
        _: &'a TenantCtx,
        key: &'a str,
    ) -> BoxFuture<'a, Result<UiSchemaDocument, ProblemDetails>> {
        Box::pin(async move {
            if key != "ledger.manual_memo" {
                return Err(
                    ProblemDetails::from_code("aifina.studio.unknown_schema", key).with_status(404),
                );
            }
            let invalid = |e: String| {
                ProblemDetails::from_code("aifina.studio.invalid_schema", e).with_status(500)
            };
            let schema_json =
                serde_json::from_str(ACCOUNT_CARD_SCHEMA).map_err(|e| invalid(e.to_string()))?;
            let document = UiSchemaDocument {
                form_key: key.to_owned(),
                version: 1,
                schema_sha256: jcs_sha256_hex(&schema_json).map_err(|e| invalid(e.to_string()))?,
                schema_json,
            };
            CatalogGuard::from_schema()
                .map_err(|e| invalid(format!("{e:?}")))?
                .validate_renderer_document(&document)?;
            Ok(document)
        })
    }
}

/// Normalize spreadsheet grouping only in the integral part of well-formed triads.
/// The SDK owns the decimal parser, rounding, rectangle and atomic commit.
pub fn paste_spreadsheet(
    form: &mut FormSession,
    op: PrefixedUlid,
    range: PasteTsvRange<'_>,
    calculator: &impl DomainCalculator,
) -> Result<EditReceipt, FormError> {
    let spaces = [' ', '\u{a0}', '\u{2009}', '\u{202f}'];
    let mut normalized = String::with_capacity(range.tsv.len());
    for cell in range.tsv.split_inclusive(['\t', '\n']) {
        let value = cell.trim();
        let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
        let (whole, fraction) = unsigned.split_once([',', '.']).unwrap_or((unsigned, ""));
        if fraction.contains(spaces) {
            return Err(FormError::InvalidDecimal);
        }
        if whole.contains(spaces) {
            for (index, group) in whole.split(spaces).enumerate() {
                if !(if index == 0 { 1..=3 } else { 3..=3 }).contains(&group.len())
                    || !group.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(FormError::InvalidDecimal);
                }
            }
        }
        normalized.extend(cell.chars().filter(|ch| !spaces.contains(ch)));
    }
    form.apply_t0_atomic(
        op,
        PasteTsvRange {
            tsv: &normalized,
            ..range
        },
        calculator,
    )
}

#[derive(Default)]
struct Draft {
    form: Option<form_edit::DraftForm>,
    latest: Option<PrefixedUlid>,
    acknowledged: std::collections::BTreeSet<PrefixedUlid>,
    grid: Option<(aifina_core::CurrencyCode, FormSession)>,
}

/// A single transient draft and its last accepted operation, shared by both transports.
#[derive(Default)]
pub struct DraftState(Mutex<Draft>);

impl DraftState {
    /// Check the operation before decoding the amount. Failed previews remain retryable.
    pub fn edit<'de>(
        &self,
        payload: impl serde::Deserializer<'de>,
    ) -> Result<EditReceipt, ProblemDetails> {
        use serde::Deserialize;
        let invalid = |e: String| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e).with_status(422)
        };
        let input = serde_json::Value::deserialize(payload).map_err(|e| invalid(e.to_string()))?;
        let id = input["clientOpId"]
            .as_str()
            .ok_or_else(|| invalid("missing operation".into()))?;
        let op = PrefixedUlid::parse(id).map_err(|e| invalid(e.to_string()))?;
        let mut state = self.0.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "form lock poisoned")
                .with_status(500)
        })?;
        if state
            .latest
            .as_ref()
            .is_some_and(|last| last.prefix() != op.prefix() || last >= &op)
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.stale_edit",
                "operation already superseded",
            )
            .with_status(409));
        }
        if input["kind"] == "AckDirective" {
            let directive = PrefixedUlid::parse(input["directiveId"].as_str().unwrap_or_default())
                .map_err(|e| invalid(e.to_string()))?;
            state.acknowledged.insert(directive);
            if state.acknowledged.len() > 256 {
                state.acknowledged.pop_first();
            }
            state.latest = Some(op.clone());
            return Ok(EditReceipt {
                ack_client_op_id: op,
                sequence: state.grid.as_ref().map_or(0, |(_, grid)| grid.sequence()),
                cascade_gen: state
                    .grid
                    .as_ref()
                    .map_or(0, |(_, grid)| grid.cascade_gen()),
                patch: vec![],
            });
        }
        if input["kind"] == "PasteTsvRange" {
            let receipt = spreadsheet::apply(&mut state, op.clone(), input)?;
            state.latest = Some(op);
            return Ok(receipt);
        }
        let edit = serde_json::from_value(input).map_err(|e| invalid(e.to_string()))?;
        let receipt = form_edit::DraftForm::edit(&mut state.form, edit)?;
        state.latest = Some(op);
        Ok(receipt)
    }
}

struct ActiveWindow {
    epoch: u32,
    filters_hash: String,
    pin: Option<i64>,
}

/// Session fence shared by the opaque native handle and authenticated HTTP grid.
/// Only the selection and horizon survive a read, never rows or authorization.
#[derive(Default)]
pub struct WindowSession(Mutex<Option<ActiveWindow>>);

impl WindowSession {
    /// Pin the first successful result and discard late completions after filter changes.
    pub async fn fetch(
        &self,
        port: &dyn SemanticQuery,
        ctx: &TenantCtx,
        mut request: WindowRequest,
    ) -> Result<GridWindowDto, ProblemDetails> {
        let invalid = |msg: &str| {
            ProblemDetails::from_code("aifina.studio.invalid_session", msg).with_status(422)
        };
        let lock = || self.0.lock().map_err(|_| invalid("grid lock poisoned"));
        if !(80..=200).contains(&request.limit) {
            // Preserve the SDK's HTTP validation code without advancing the epoch.
            return fetch_window(port, ctx, &request).await;
        }
        let filters_hash =
            jcs_sha256_hex(&request.filters).map_err(|_| invalid("invalid filters"))?;
        {
            let mut slot = lock()?;
            if slot.as_ref().is_none_or(|a| request.query_epoch > a.epoch) {
                if request.cursor.is_some() {
                    return Err(invalid("new epoch requires first page"));
                }
                *slot = Some(ActiveWindow {
                    epoch: request.query_epoch,
                    filters_hash: filters_hash.clone(),
                    pin: None,
                });
            }
            let active = slot
                .as_ref()
                .filter(|a| a.epoch == request.query_epoch && a.filters_hash == filters_hash)
                .ok_or_else(|| invalid("stale epoch or changed filters"))?;
            if let Some(pin) = active.pin {
                let pin = pin.to_string();
                if request.pinned_watermark.as_ref().is_some_and(|p| p != &pin)
                    || request
                        .cursor
                        .as_ref()
                        .is_some_and(|c| c.sort_key.split('/').next() != Some(&pin))
                {
                    return Err(invalid("snapshot mismatch"));
                }
                request.pinned_watermark = Some(pin);
            } else if request.cursor.is_some() {
                return Err(invalid("first page pending"));
            }
        }
        let window = fetch_window(port, ctx, &request).await?;
        let mut slot = lock()?;
        let active = slot
            .as_mut()
            .filter(|a| a.epoch == request.query_epoch)
            .ok_or_else(|| invalid("superseded grid read"))?;
        let pin = window.snapshot.pinned_watermark;
        if active.pin.is_some_and(|p| p != pin)
            || request
                .pinned_watermark
                .is_some_and(|p| p != pin.to_string())
        {
            return Err(invalid("snapshot changed"));
        }
        active.pin = Some(pin);
        Ok(window)
    }
}

/// Editable field change tracked by [`OrderedEditQueue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderedEditChange {
    /// Primary-document quantity at scale `10^11`.
    Quantity(aifina_core::QtyScaled11),
    /// Unit price in the row's document currency.
    Price(aifina_core::Money),
}

/// Outbound edit envelope with separated attempt key, expected working revision, and recalc generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedDispatch {
    /// Idempotency key of this single attempt (distinct from revision and generation).
    pub attempt_key: PrefixedUlid,
    /// Working document revision this edit is based on.
    pub expected_revision: u32,
    /// Monotonic generation fencing delayed recalculation responses.
    pub recalc_gen: u32,
    /// Requested field change.
    pub change: OrderedEditChange,
}

/// Result of submitting a user edit to [`OrderedEditQueue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitStatus {
    /// Dispatched immediately as the sole in-flight operation.
    Dispatched(OrderedDispatch),
    /// Held in FIFO order until the in-flight operation is confirmed or reconciled.
    Queued {
        /// 1-based position in the pending queue.
        position: usize,
        /// In-flight attempt that must settle first.
        waiting_for: PrefixedUlid,
    },
    /// Identical attempt key and payload already in flight, queued, or committed; no extra send created.
    Deduplicated {
        /// Existing attempt key recognized without re-enqueueing.
        attempt_key: PrefixedUlid,
    },
}

/// Authoritative acknowledgement for an applied ordered edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedEditAck {
    /// Originating attempt key.
    pub attempt_key: PrefixedUlid,
    /// Working revision expected before applying this edit.
    pub base_revision: u32,
    /// Working revision published after applying this edit.
    pub applied_revision: u32,
    /// Recalculation generation owned by this edit.
    pub recalc_gen: u32,
    /// Applied field change.
    pub change: OrderedEditChange,
}

/// Foreign concurrent price change detected before sending a queued edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditConflictSnapshot {
    /// Document owning the conflict.
    pub document_id: PrefixedUlid,
    /// Row owning the conflict.
    pub row_id: PrefixedUlid,
    /// Local price known before the remote update.
    pub local_price: aifina_core::Money,
    /// Remote price observed on the server.
    pub remote_price: aifina_core::Money,
    /// Remote working revision carrying the foreign edit.
    pub remote_revision: u32,
    /// Queued user edit value, retained for explicit review.
    pub queued_change: Option<OrderedEditChange>,
    /// Confirms that any prior approval/consent on the old sum has been revoked.
    pub prior_consent_cleared: bool,
}

/// Single-line snapshot read back independently from [`OrderedEditQueue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedRowSnapshot {
    /// Owning document identifier.
    pub document_id: PrefixedUlid,
    /// Owning row identifier.
    pub row_id: PrefixedUlid,
    /// Last persisted storage revision (distinct from working draft revision).
    pub saved_revision: u32,
    /// Current working draft revision.
    pub working_revision: u32,
    /// Latest accepted recalculation generation.
    pub recalc_gen: u32,
    /// Current line quantity (`10^11`).
    pub qty: aifina_core::QtyScaled11,
    /// Current unit price.
    pub price: aifina_core::Money,
    /// Exact line total (`qty * price`, HalfUp).
    pub line_total: aifina_core::Money,
    /// Approved sum, cleared whenever a foreign conflict invalidates it.
    pub consent_amount: Option<aifina_core::Money>,
    /// Whether an in-flight edit currently has an unknown outcome.
    pub unknown_outcome_pending: bool,
}

#[derive(Clone, Debug)]
struct InFlightEdit {
    dispatch: OrderedDispatch,
    unknown_outcome: bool,
}

/// Per-document ordered edit queue separating attempt keys, working/saved revisions,
/// and recalculation generations. Enforces one in-flight edit and blocks queued edits
/// on unknown outcomes or unresolved foreign conflicts.
pub struct OrderedEditQueue {
    document_id: PrefixedUlid,
    row_id: PrefixedUlid,
    currency: aifina_core::CurrencyCode,
    saved_revision: u32,
    working_revision: u32,
    recalc_gen: u32,
    qty: aifina_core::QtyScaled11,
    price: aifina_core::Money,
    line_total: aifina_core::Money,
    consent_amount: Option<aifina_core::Money>,
    in_flight: Option<InFlightEdit>,
    queued: std::collections::VecDeque<(PrefixedUlid, OrderedEditChange)>,
    committed: std::collections::BTreeMap<PrefixedUlid, OrderedEditAck>,
    conflict: Option<EditConflictSnapshot>,
}

impl OrderedEditQueue {
    /// Create a queue bound to one document and row at explicit saved and working revisions.
    pub fn new(
        document_id: PrefixedUlid,
        row_id: PrefixedUlid,
        saved_revision: u32,
        working_revision: u32,
        qty: aifina_core::QtyScaled11,
        price: aifina_core::Money,
    ) -> Result<Self, ProblemDetails> {
        let line_total = compute_line_total(qty, price)?;
        Ok(Self {
            document_id,
            row_id,
            currency: price.currency,
            saved_revision,
            working_revision,
            recalc_gen: 0,
            qty,
            price,
            line_total,
            consent_amount: None,
            in_flight: None,
            queued: std::collections::VecDeque::new(),
            committed: std::collections::BTreeMap::new(),
            conflict: None,
        })
    }

    /// Record explicit user approval of the current computed sum.
    pub fn approve_current_sum(&mut self) {
        self.consent_amount = Some(self.line_total);
    }

    /// Read current authoritative row state.
    pub fn snapshot(&self) -> OrderedRowSnapshot {
        OrderedRowSnapshot {
            document_id: self.document_id.clone(),
            row_id: self.row_id.clone(),
            saved_revision: self.saved_revision,
            working_revision: self.working_revision,
            recalc_gen: self.recalc_gen,
            qty: self.qty,
            price: self.price,
            line_total: self.line_total,
            consent_amount: self.consent_amount,
            unknown_outcome_pending: self.in_flight.as_ref().is_some_and(|p| p.unknown_outcome),
        }
    }

    /// Pending foreign conflict snapshot, if any.
    pub fn conflict(&self) -> Option<&EditConflictSnapshot> {
        self.conflict.as_ref()
    }

    /// Submit an edit; deduplicates identical keys across in-flight, queued, and committed
    /// entries, rejects conflicting key reuse, and queues unique edits behind an active send.
    pub fn submit(
        &mut self,
        attempt_key: PrefixedUlid,
        change: OrderedEditChange,
    ) -> Result<SubmitStatus, ProblemDetails> {
        if let OrderedEditChange::Price(p) = change
            && p.currency != self.currency
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.currency_mismatch",
                "edit currency does not match document currency",
            )
            .with_status(422));
        }
        // Check duplicate attempt key BEFORE queueing or checking conflict (T06-02).
        if let Some(prev) = self.committed.get(&attempt_key) {
            return if prev.change == change {
                Ok(SubmitStatus::Deduplicated { attempt_key })
            } else {
                Err(ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "attempt key already committed with different change",
                )
                .with_status(409))
            };
        }
        if let Some(active) = &self.in_flight
            && active.dispatch.attempt_key == attempt_key
        {
            return if active.dispatch.change == change {
                Ok(SubmitStatus::Deduplicated { attempt_key })
            } else {
                Err(ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "attempt key already in flight with different change",
                )
                .with_status(409))
            };
        }
        if let Some((_, existing_change)) = self.queued.iter().find(|(k, _)| k == &attempt_key) {
            return if existing_change == &change {
                Ok(SubmitStatus::Deduplicated { attempt_key })
            } else {
                Err(ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "attempt key already queued with different change",
                )
                .with_status(409))
            };
        }
        if self.conflict.is_some() {
            return Err(ProblemDetails::from_code(
                "aifina.studio.edit_conflict",
                "resolve foreign change before submitting another edit",
            )
            .with_status(409));
        }
        if let Some(active) = &self.in_flight {
            self.queued.push_back((attempt_key, change));
            return Ok(SubmitStatus::Queued {
                position: self.queued.len(),
                waiting_for: active.dispatch.attempt_key.clone(),
            });
        }
        Ok(SubmitStatus::Dispatched(
            self.dispatch(attempt_key, change)?,
        ))
    }

    /// Mark the in-flight operation as having lost its response; blocks subsequent dispatch.
    pub fn mark_unknown_outcome(
        &mut self,
        attempt_key: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        let active = self.in_flight.as_mut().ok_or_else(|| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "no in-flight edit")
                .with_status(409)
        })?;
        if active.dispatch.attempt_key != *attempt_key {
            return Err(ProblemDetails::from_code(
                "aifina.studio.stale_edit",
                "attempt key does not match in-flight edit",
            )
            .with_status(409));
        }
        active.unknown_outcome = true;
        Ok(())
    }

    /// Confirm or reconcile the in-flight operation. Replays of an already-committed
    /// `attempt_key` are idempotent no-ops and never advance the working revision twice.
    /// Verifies exact payload match, currency, and checked revision increment (T06-01, T06-03).
    pub fn confirm_in_flight(
        &mut self,
        ack: OrderedEditAck,
    ) -> Result<Option<OrderedDispatch>, ProblemDetails> {
        if let OrderedEditChange::Price(p) = ack.change
            && p.currency != self.currency
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.currency_mismatch",
                "acknowledgement currency does not match document currency",
            )
            .with_status(422));
        }
        if let Some(prev) = self.committed.get(&ack.attempt_key) {
            return if prev == &ack {
                Ok(None)
            } else {
                Err(ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "attempt key already committed with different acknowledgement",
                )
                .with_status(409))
            };
        }
        let active = self.in_flight.as_ref().ok_or_else(|| {
            ProblemDetails::from_code("aifina.studio.stale_edit", "no matching in-flight edit")
                .with_status(409)
        })?;
        let next_revision = ack.base_revision.checked_add(1).ok_or_else(|| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "working revision overflow")
                .with_status(409)
        })?;
        if active.dispatch.attempt_key != ack.attempt_key
            || active.dispatch.expected_revision != ack.base_revision
            || active.dispatch.recalc_gen != ack.recalc_gen
            || active.dispatch.change != ack.change
            || ack.applied_revision != next_revision
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.stale_edit",
                "acknowledgement does not match in-flight payload, revision, or generation",
            )
            .with_status(409));
        }
        let (next_qty, next_price) = match ack.change {
            OrderedEditChange::Quantity(q) => (q, self.price),
            OrderedEditChange::Price(p) => (self.qty, p),
        };
        let next_total = compute_line_total(next_qty, next_price)?;
        self.qty = next_qty;
        self.price = next_price;
        self.line_total = next_total;
        self.working_revision = ack.applied_revision;
        self.recalc_gen = ack.recalc_gen;
        self.committed.insert(ack.attempt_key.clone(), ack);
        self.in_flight = None;
        self.try_dispatch_next()
    }

    /// Reconcile the in-flight operation directly from a real `/api/v1/ui/form-preview` JSON receipt
    /// (`documentId`, `ackClientOpId`, `revision`/`sequence`, `cascadeGen`, `patch`, `total`) (T06-04).
    pub fn confirm_from_owner_receipt(
        &mut self,
        receipt: &serde_json::Value,
    ) -> Result<Option<OrderedDispatch>, ProblemDetails> {
        let invalid =
            |msg: &str| ProblemDetails::from_code("aifina.studio.stale_edit", msg).with_status(409);
        let doc_id = receipt["documentId"]
            .as_str()
            .ok_or_else(|| invalid("receipt missing documentId"))?;
        if doc_id != self.document_id.as_str() {
            return Err(invalid("receipt documentId does not match queue owner"));
        }
        let op_str = receipt["ackClientOpId"]
            .as_str()
            .ok_or_else(|| invalid("receipt missing ackClientOpId"))?;
        let attempt_key = PrefixedUlid::parse(op_str)
            .map_err(|e| invalid(&format!("invalid ackClientOpId: {e}")))?;
        let applied_revision = receipt["revision"]
            .as_u64()
            .or_else(|| receipt["sequence"].as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| invalid("receipt missing valid revision/sequence"))?;
        let recalc_gen = receipt["cascadeGen"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| invalid("receipt missing valid cascadeGen"))?;
        let expected_field = match self.in_flight.as_ref() {
            Some(active) => match active.dispatch.change {
                OrderedEditChange::Price(_) => "price",
                OrderedEditChange::Quantity(_) => "qty",
            },
            None => match self.committed.get(&attempt_key) {
                Some(prev) => match prev.change {
                    OrderedEditChange::Price(_) => "price",
                    OrderedEditChange::Quantity(_) => "qty",
                },
                None => return Err(invalid("no matching in-flight or committed edit")),
            },
        };
        let expected_path = format!("/rows/{}/{expected_field}", self.row_id);
        let patch_entry = receipt["patch"]
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p["path"].as_str() == Some(&expected_path))
            })
            .ok_or_else(|| invalid("receipt patch missing addressed row/field entry"))?;
        let change = if expected_field == "price" {
            let money: aifina_core::Money = serde_json::from_value(patch_entry["value"].clone())
                .map_err(|e| invalid(&format!("invalid receipt price: {e}")))?;
            OrderedEditChange::Price(money)
        } else {
            let raw = patch_entry["value"]
                .as_str()
                .ok_or_else(|| invalid("invalid receipt qty"))?;
            let qty = raw
                .parse::<i128>()
                .map(aifina_core::QtyScaled11)
                .map_err(|e| invalid(&format!("invalid receipt qty: {e}")))?;
            OrderedEditChange::Quantity(qty)
        };
        let base_revision = if let Some(prev) = self.committed.get(&attempt_key) {
            prev.base_revision
        } else {
            applied_revision
                .checked_sub(1)
                .ok_or_else(|| invalid("receipt applied_revision cannot be 0"))?
        };
        self.confirm_in_flight(OrderedEditAck {
            attempt_key,
            base_revision,
            applied_revision,
            recalc_gen,
            change,
        })
    }

    /// Record a foreign price change before a queued edit dispatches. Clears prior consent
    /// and holds back automatic advancement to the next revision.
    pub fn record_foreign_price_change(
        &mut self,
        remote_revision: u32,
        remote_price: aifina_core::Money,
    ) -> Result<EditConflictSnapshot, ProblemDetails> {
        if remote_price.currency != self.currency {
            return Err(ProblemDetails::from_code(
                "aifina.studio.currency_mismatch",
                "remote currency mismatch",
            )
            .with_status(422));
        }
        self.consent_amount = None;
        let snapshot = EditConflictSnapshot {
            document_id: self.document_id.clone(),
            row_id: self.row_id.clone(),
            local_price: self.price,
            remote_price,
            remote_revision,
            queued_change: self.queued.front().map(|(_, change)| change.clone()),
            prior_consent_cleared: true,
        };
        self.conflict = Some(snapshot.clone());
        Ok(snapshot)
    }

    /// Attempt to dispatch the head of the queue, refusing on unknown outcome or conflict.
    pub fn try_dispatch_next(&mut self) -> Result<Option<OrderedDispatch>, ProblemDetails> {
        if let Some(active) = &self.in_flight {
            return if active.unknown_outcome {
                Err(ProblemDetails::from_code(
                    "aifina.studio.unknown_outcome_pending",
                    "reconcile unknown first operation before sending the next edit",
                )
                .with_status(409))
            } else {
                Ok(None)
            };
        }
        if self.conflict.is_some() {
            return Err(ProblemDetails::from_code(
                "aifina.studio.edit_conflict",
                "foreign change detected; automatic next revision is halted",
            )
            .with_status(409));
        }
        let Some((attempt_key, change)) = self.queued.pop_front() else {
            return Ok(None);
        };
        Ok(Some(self.dispatch(attempt_key, change)?))
    }

    /// Reject any recalculation whose generation or revision does not exactly match
    /// the current accepted state (rejects both stale past and unknown future generations, T06-03).
    pub fn apply_delayed_recalc(
        &mut self,
        recalc_gen: u32,
        base_revision: u32,
        computed_total: aifina_core::Money,
    ) -> Result<(), ProblemDetails> {
        if recalc_gen != self.recalc_gen || base_revision != self.working_revision {
            return Err(ProblemDetails::from_code(
                "aifina.studio.stale_recalc",
                "recalculation generation or revision does not match current document state",
            )
            .with_status(409));
        }
        if computed_total.currency != self.currency {
            return Err(ProblemDetails::from_code(
                "aifina.studio.currency_mismatch",
                "recalculated currency mismatch",
            )
            .with_status(422));
        }
        self.line_total = computed_total;
        Ok(())
    }

    fn dispatch(
        &mut self,
        attempt_key: PrefixedUlid,
        change: OrderedEditChange,
    ) -> Result<OrderedDispatch, ProblemDetails> {
        let next_gen = self.recalc_gen.checked_add(1).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.studio.invalid_session",
                "recalc generation overflow",
            )
            .with_status(500)
        })?;
        let dispatch = OrderedDispatch {
            attempt_key,
            expected_revision: self.working_revision,
            recalc_gen: next_gen,
            change,
        };
        self.in_flight = Some(InFlightEdit {
            dispatch: dispatch.clone(),
            unknown_outcome: false,
        });
        Ok(dispatch)
    }
}

fn compute_line_total(
    qty: aifina_core::QtyScaled11,
    price: aifina_core::Money,
) -> Result<aifina_core::Money, ProblemDetails> {
    let raw = aifina_core::div_rounded(
        qty.0.checked_mul(i128::from(price.minor)).ok_or_else(|| {
            ProblemDetails::from_code("aifina.studio.invalid_edit", "line total overflow")
                .with_status(422)
        })?,
        aifina_core::QtyScaled11::SCALE,
        aifina_core::RoundingMode::HalfUp,
    )
    .map_err(|e| {
        ProblemDetails::from_code("aifina.studio.invalid_edit", e.to_string()).with_status(422)
    })?;
    let minor = i64::try_from(raw).map_err(|_| {
        ProblemDetails::from_code("aifina.studio.invalid_edit", "line total overflow")
            .with_status(422)
    })?;
    aifina_core::Money::new(minor, price.currency).map_err(|e| {
        ProblemDetails::from_code("aifina.studio.invalid_edit", e.to_string()).with_status(422)
    })
}

pub mod spreadsheet;

#[cfg(test)]
mod ordered_edit_tests {
    use super::*;
    use aifina_core::{CurrencyCode, Money, QtyScaled11};

    fn ulid(prefix: &str, n: u64) -> Result<PrefixedUlid, String> {
        PrefixedUlid::from_parts(prefix, 0, 0, n).map_err(|e| e.to_string())
    }

    fn rub(minor: i64) -> Result<Money, String> {
        Money::new(minor, CurrencyCode::RUB).map_err(|e| e.to_string())
    }

    #[test]
    fn o9_queues_second_edit_on_rev_8_and_rejects_late_first_recalc() -> Result<(), String> {
        let doc_a = ulid("doc", 1)?;
        let doc_b = ulid("doc", 2)?;
        let row_a = ulid("row", 11)?;
        let row_b = ulid("row", 21)?;
        let mut queue_a = OrderedEditQueue::new(
            doc_a,
            row_a.clone(),
            4,
            7,
            QtyScaled11(100_000_000_000),
            rub(10_000)?,
        )
        .map_err(|e| e.detail)?;
        let queue_b = OrderedEditQueue::new(
            doc_b,
            row_b.clone(),
            2,
            3,
            QtyScaled11(200_000_000_000),
            rub(500)?,
        )
        .map_err(|e| e.detail)?;

        let op1 = ulid("cmd", 1)?;
        let op2 = ulid("cmd", 2)?;
        let qty = QtyScaled11(1_250_000_000_000); // 12,5
        let price = rub(50_000)?; // 500,00 RUB

        let d1 = match queue_a
            .submit(op1.clone(), OrderedEditChange::Quantity(qty))
            .map_err(|e| e.detail)?
        {
            SubmitStatus::Dispatched(d) => d,
            other => return Err(format!("expected dispatched, got {other:?}")),
        };
        assert_eq!((d1.expected_revision, d1.recalc_gen), (7, 1));

        // Second edit arrives before first response — must be queued.
        let s2 = queue_a
            .submit(op2.clone(), OrderedEditChange::Price(price))
            .map_err(|e| e.detail)?;
        assert_eq!(
            s2,
            SubmitStatus::Queued {
                position: 1,
                waiting_for: op1.clone(),
            }
        );

        // Confirm op1 on rev 7 -> 8; op2 must dispatch based on rev 8, recalc_gen 2.
        let d2 = queue_a
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op1,
                base_revision: 7,
                applied_revision: 8,
                recalc_gen: 1,
                change: OrderedEditChange::Quantity(qty),
            })
            .map_err(|e| e.detail)?
            .ok_or("queued second edit did not dispatch")?;
        assert_eq!(d2.attempt_key, op2);
        assert_eq!((d2.expected_revision, d2.recalc_gen), (8, 2));

        // Confirm op2 on rev 8 -> 9; line total must be 12,5 * 500,00 = 6250,00 RUB.
        let none = queue_a
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op2,
                base_revision: 8,
                applied_revision: 9,
                recalc_gen: 2,
                change: OrderedEditChange::Price(price),
            })
            .map_err(|e| e.detail)?;
        assert!(none.is_none());
        let snap_a = queue_a.snapshot();
        assert_eq!(
            (
                snap_a.row_id,
                snap_a.saved_revision,
                snap_a.working_revision,
                snap_a.recalc_gen,
                snap_a.price,
                snap_a.line_total,
            ),
            (row_a, 4, 9, 2, price, rub(625_000)?)
        );

        // Delayed result from first calculation (gen 1, rev 8) must be rejected without overwriting price.
        let stale = queue_a
            .apply_delayed_recalc(1, 8, rub(125_000)?)
            .err()
            .ok_or("late recalc was accepted")?;
        assert_eq!(stale.code, "aifina.studio.stale_recalc");
        assert_eq!(stale.status, 409);
        // T06-03: Unknown future generation (gen 3, rev 9) must also be rejected!
        let future = queue_a
            .apply_delayed_recalc(3, 9, rub(999_999)?)
            .err()
            .ok_or("future recalc generation was accepted")?;
        assert_eq!(future.code, "aifina.studio.stale_recalc");
        assert_eq!(future.status, 409);
        assert_eq!(queue_a.snapshot().price, price);
        assert_eq!(queue_a.snapshot().line_total, rub(625_000)?);

        // Document B remains completely untouched.
        let snap_b = queue_b.snapshot();
        assert_eq!(
            (snap_b.row_id, snap_b.working_revision, snap_b.line_total),
            (row_b, 3, rub(1_000)?)
        );
        Ok(())
    }

    #[test]
    fn t06_rejects_mismatched_ack_duplicate_keys_and_revision_overflow() -> Result<(), String> {
        let doc_a = ulid("doc", 1)?;
        let row_a = ulid("row", 11)?;
        let qty = QtyScaled11(1_250_000_000_000);
        let op1 = ulid("cmd", 1)?;
        let op2 = ulid("cmd", 2)?;
        let op3 = ulid("cmd", 3)?;
        let mut queue = OrderedEditQueue::new(
            doc_a.clone(),
            row_a.clone(),
            4,
            7,
            QtyScaled11(100_000_000_000),
            rub(10_000)?,
        )
        .map_err(|e| e.detail)?;

        queue
            .submit(op1.clone(), OrderedEditChange::Quantity(qty))
            .map_err(|e| e.detail)?;

        // T06-02: Duplicate identical submit while in flight deduplicates without queueing.
        assert_eq!(
            queue
                .submit(op1.clone(), OrderedEditChange::Quantity(qty))
                .map_err(|e| e.detail)?,
            SubmitStatus::Deduplicated {
                attempt_key: op1.clone(),
            }
        );
        // T06-02: Duplicate conflicting submit returns 409 without jamming queue.
        let dup_conflict = queue
            .submit(op1.clone(), OrderedEditChange::Price(rub(50_000)?))
            .err()
            .ok_or("conflicting duplicate in-flight key accepted")?;
        assert_eq!(dup_conflict.status, 409);

        // Queue op2 cleanly and deduplicate op2 while queued.
        assert_eq!(
            queue
                .submit(op2.clone(), OrderedEditChange::Price(rub(50_000)?))
                .map_err(|e| e.detail)?,
            SubmitStatus::Queued {
                position: 1,
                waiting_for: op1.clone(),
            }
        );
        assert_eq!(
            queue
                .submit(op2.clone(), OrderedEditChange::Price(rub(50_000)?))
                .map_err(|e| e.detail)?,
            SubmitStatus::Deduplicated {
                attempt_key: op2.clone(),
            }
        );
        let dup_queued_conflict = queue
            .submit(op2.clone(), OrderedEditChange::Price(rub(99_000)?))
            .err()
            .ok_or("conflicting duplicate queued key accepted")?;
        assert_eq!(dup_queued_conflict.status, 409);

        // T06-01: Ack substituting Price (or foreign currency) for Quantity must be rejected.
        let usd = Money::new(50_000, CurrencyCode::USD).map_err(|e| e.to_string())?;
        let wrong_currency = queue
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op1.clone(),
                base_revision: 7,
                applied_revision: 8,
                recalc_gen: 1,
                change: OrderedEditChange::Price(usd),
            })
            .err()
            .ok_or("wrong currency ack accepted")?;
        assert_eq!(wrong_currency.status, 422);
        let wrong_payload = queue
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op1.clone(),
                base_revision: 7,
                applied_revision: 8,
                recalc_gen: 1,
                change: OrderedEditChange::Price(rub(50_000)?),
            })
            .err()
            .ok_or("mismatched payload ack accepted")?;
        assert_eq!(wrong_payload.status, 409);
        assert_eq!(queue.snapshot().working_revision, 7);
        assert_eq!(queue.snapshot().price, rub(10_000)?);

        // Real ack for op1 succeeds and dispatches op2; op3 continues cleanly after op2.
        let d2 = queue
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op1.clone(),
                base_revision: 7,
                applied_revision: 8,
                recalc_gen: 1,
                change: OrderedEditChange::Quantity(qty),
            })
            .map_err(|e| e.detail)?
            .ok_or("op2 did not dispatch")?;
        assert_eq!((d2.attempt_key, d2.expected_revision), (op2.clone(), 8));
        // Duplicate submit of already-committed op1 deduplicates without re-enqueueing.
        assert_eq!(
            queue
                .submit(op1, OrderedEditChange::Quantity(qty))
                .map_err(|e| e.detail)?,
            SubmitStatus::Deduplicated {
                attempt_key: ulid("cmd", 1)?,
            }
        );
        queue
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op2,
                base_revision: 8,
                applied_revision: 9,
                recalc_gen: 2,
                change: OrderedEditChange::Price(rub(50_000)?),
            })
            .map_err(|e| e.detail)?;
        let d3 = match queue
            .submit(op3, OrderedEditChange::Price(rub(60_000)?))
            .map_err(|e| e.detail)?
        {
            SubmitStatus::Dispatched(d) => d,
            other => return Err(format!("expected op3 dispatched, got {other:?}")),
        };
        assert_eq!((d3.expected_revision, d3.recalc_gen), (9, 3));

        // T06-03: u32::MAX -> u32::MAX confirmation must fail without wraparound/saturating accept.
        let mut max_queue = OrderedEditQueue::new(doc_a, row_a, 1, u32::MAX, qty, rub(10_000)?)
            .map_err(|e| e.detail)?;
        let max_op = ulid("cmd", 99)?;
        max_queue
            .submit(max_op.clone(), OrderedEditChange::Price(rub(20_000)?))
            .map_err(|e| e.detail)?;
        let overflow = max_queue
            .confirm_in_flight(OrderedEditAck {
                attempt_key: max_op,
                base_revision: u32::MAX,
                applied_revision: u32::MAX,
                recalc_gen: 1,
                change: OrderedEditChange::Price(rub(20_000)?),
            })
            .err()
            .ok_or("u32::MAX -> u32::MAX revision ack accepted")?;
        assert_eq!(overflow.status, 409);
        Ok(())
    }

    #[test]
    fn t06_reconciles_from_real_owner_receipt_and_matches_legacy_draft_parity() -> Result<(), String>
    {
        let doc_a = ulid("doc", 1)?;
        let row_a = ulid("row", 11)?;
        let op1 = ulid("cmd", 1)?;
        let mut queue = OrderedEditQueue::new(
            doc_a.clone(),
            row_a.clone(),
            1,
            7,
            QtyScaled11(100_000_000_000),
            rub(10_000)?,
        )
        .map_err(|e| e.detail)?;
        queue
            .submit(op1.clone(), OrderedEditChange::Price(rub(24_050)?))
            .map_err(|e| e.detail)?;
        queue.mark_unknown_outcome(&op1).map_err(|e| e.detail)?;

        // Real `/api/v1/ui/form-preview` HTTP receipt JSON shape.
        let receipt = serde_json::json!({
            "ackClientOpId": op1.to_string(),
            "documentId": doc_a.to_string(),
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "sequence": 8,
            "revision": 8,
            "cascadeGen": 1,
            "patch": [
                { "op": "replace", "path": format!("/rows/{row_a}/amount"), "value": { "minor": "999", "currency": "RUB" } },
                { "op": "replace", "path": format!("/rows/{row_a}/price"), "value": { "minor": "24050", "currency": "RUB" } }
            ],
            "total": { "minor": "24050", "currency": "RUB" }
        });
        let mut wrong_doc = receipt.clone();
        wrong_doc["documentId"] = serde_json::json!("doc_01J00000000000000000000099");
        assert!(queue.confirm_from_owner_receipt(&wrong_doc).is_err());

        queue
            .confirm_from_owner_receipt(&receipt)
            .map_err(|e| e.detail)?;
        assert_eq!(queue.snapshot().working_revision, 8);
        assert_eq!(queue.snapshot().price, rub(24_050)?);
        assert!(!queue.snapshot().unknown_outcome_pending);
        // Replay of the same owner receipt is an idempotent no-op.
        assert!(
            queue
                .confirm_from_owner_receipt(&receipt)
                .map_err(|e| e.detail)?
                .is_none()
        );
        assert_eq!(queue.snapshot().working_revision, 8);

        // Parity check: legacy DraftState::edit vs OrderedEditQueue on the exact same input.
        let draft = DraftState::default();
        let legacy_receipt = draft
            .edit(serde_json::json!({
                "rowId": row_a.to_string(),
                "field": "price",
                "value": { "currency": "RUB", "minor": "24050" },
                "clientOpId": op1.to_string(),
            }))
            .map_err(|e| e.detail)?;
        assert_eq!(legacy_receipt.ack_client_op_id, op1);
        let patch_json =
            serde_json::to_value(&legacy_receipt.patch[0]).map_err(|e| e.to_string())?;
        assert_eq!(
            patch_json["value"],
            serde_json::json!({"currency": "RUB", "minor": "24050"})
        );
        assert_eq!(queue.snapshot().price, rub(24_050)?);
        Ok(())
    }

    #[test]
    fn o10_recovers_unknown_outcome_once_and_blocks_foreign_price_conflict() -> Result<(), String> {
        let doc_a = ulid("doc", 1)?;
        let row_a = ulid("row", 11)?;
        let mut queue = OrderedEditQueue::new(
            doc_a.clone(),
            row_a.clone(),
            4,
            7,
            QtyScaled11(100_000_000_000),
            rub(10_000)?,
        )
        .map_err(|e| e.detail)?;
        queue.approve_current_sum();

        // 10a: Lost response on op1 blocks op2 until reconciled; replay advances 7 -> 8 once.
        let op1 = ulid("cmd", 1)?;
        let op2 = ulid("cmd", 2)?;
        let qty = QtyScaled11(1_250_000_000_000);
        let ack1 = OrderedEditAck {
            attempt_key: op1.clone(),
            base_revision: 7,
            applied_revision: 8,
            recalc_gen: 1,
            change: OrderedEditChange::Quantity(qty),
        };
        queue
            .submit(op1.clone(), OrderedEditChange::Quantity(qty))
            .map_err(|e| e.detail)?;
        queue
            .submit(op2.clone(), OrderedEditChange::Price(rub(50_000)?))
            .map_err(|e| e.detail)?;
        queue.mark_unknown_outcome(&op1).map_err(|e| e.detail)?;
        let blocked = queue
            .try_dispatch_next()
            .err()
            .ok_or("unknown outcome did not block next edit")?;
        assert_eq!(blocked.code, "aifina.studio.unknown_outcome_pending");
        assert_eq!(blocked.status, 409);

        let d2 = queue
            .confirm_in_flight(ack1.clone())
            .map_err(|e| e.detail)?
            .ok_or("op2 did not dispatch after reconciling op1")?;
        assert_eq!((d2.attempt_key, d2.expected_revision), (op2, 8));
        // Duplicate confirmation of op1 is an idempotent no-op.
        assert!(
            queue
                .confirm_in_flight(ack1)
                .map_err(|e| e.detail)?
                .is_none()
        );
        assert_eq!(queue.snapshot().working_revision, 8);

        // 10b: Foreign price change before sending op4 halts automatic rev 9 and revokes consent.
        let mut queue_c =
            OrderedEditQueue::new(doc_a, row_a, 4, 7, qty, rub(10_000)?).map_err(|e| e.detail)?;
        queue_c.approve_current_sum();
        assert!(queue_c.snapshot().consent_amount.is_some());
        let op3 = ulid("cmd", 3)?;
        let op4 = ulid("cmd", 4)?;
        queue_c
            .submit(op3.clone(), OrderedEditChange::Quantity(qty))
            .map_err(|e| e.detail)?;
        queue_c
            .submit(op4, OrderedEditChange::Price(rub(50_000)?))
            .map_err(|e| e.detail)?;
        let conflict = queue_c
            .record_foreign_price_change(8, rub(60_000)?)
            .map_err(|e| e.detail)?;
        assert_eq!(conflict.local_price, rub(10_000)?);
        assert_eq!(conflict.remote_price, rub(60_000)?);
        assert!(conflict.prior_consent_cleared);
        assert!(queue_c.snapshot().consent_amount.is_none());
        let err = queue_c
            .confirm_in_flight(OrderedEditAck {
                attempt_key: op3,
                base_revision: 7,
                applied_revision: 8,
                recalc_gen: 1,
                change: OrderedEditChange::Quantity(qty),
            })
            .err()
            .ok_or("conflict did not halt automatic advancement")?;
        assert_eq!(err.code, "aifina.studio.edit_conflict");
        assert_eq!(err.status, 409);
        assert_eq!(queue_c.snapshot().working_revision, 8);
        assert!(queue_c.snapshot().consent_amount.is_none());
        assert!(queue_c.conflict().is_some());
        Ok(())
    }

    #[test]
    fn rollback_keeps_legacy_draft_state_compatible() -> Result<(), String> {
        let draft = DraftState::default();
        let row = ulid("row", 1)?;
        let op = ulid("cmd", 1)?;
        let receipt = draft
            .edit(serde_json::json!({
                "rowId": row.to_string(),
                "field": "amount",
                "value": { "currency": "RUB", "minor": "10000" },
                "clientOpId": op.to_string(),
            }))
            .map_err(|e| e.detail)?;
        assert_eq!(receipt.sequence, 1);
        assert_eq!(receipt.ack_client_op_id, op);
        let stale = draft
            .edit(serde_json::json!({
                "rowId": row.to_string(),
                "field": "amount",
                "value": { "currency": "RUB", "minor": "10000" },
                "clientOpId": op.to_string(),
            }))
            .err()
            .ok_or("legacy DraftState accepted duplicate op")?;
        assert_eq!(stale.status, 409);
        Ok(())
    }
}
