//! Studio CQRS registration and product-specific persona adapters.

pub use axioma_studio::adapters::{dispatch, form_edit, grid_window};

/// Product and SDK form files share one parser and validation pipeline.
pub mod yaml_loader {
    use std::path::Path;

    use aifina_core::ProblemDetails;
    pub use axioma_studio::adapters::yaml_loader::{LinkDefinition, LoadedForm, load};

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
        axioma_studio::adapters::yaml_loader::load_file(path)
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
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{BoxFuture, SemanticQuery, UiSchemaDocument, UiSchemaProvider};
use grid_window::{WindowRequest, fetch_window};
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

mod spreadsheet;
