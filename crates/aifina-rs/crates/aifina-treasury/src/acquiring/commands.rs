//! Typed payloads for the acquiring command boundary.
use aifina_core::{BusinessDate, PrefixedUlid};
use aifina_ports::{AcquiringSlipRegistry, CommandEnvelope};
use serde::{Deserialize, Serialize};

/// Import a registry or reconcile a persisted credit in the caller's organization.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AcquiringCommand {
    /// Record the provider evidence against the receiving account.
    ImportRegistry {
        /// Scoped bank account.
        account_id: PrefixedUlid,
        /// Provider's registry payload.
        registry: AcquiringSlipRegistry,
    },
    /// Compare a settled statement row against available slips and shifts.
    ReconcileSettlement {
        /// Scoped bank account.
        account_id: PrefixedUlid,
        /// Deduplicated statement row.
        settlement_tx_id: PrefixedUlid,
    },
    /// Confirm input tax only against a separately recorded supporting document.
    ConfirmFeeDocument {
        /// Acquiring batch to which the document belongs.
        batch_id: PrefixedUlid,
        /// Registered supporting document.
        document_id: aifina_core::DocumentId,
        /// Document recognition date.
        recognized_on: BusinessDate,
    },
}

impl AcquiringCommand {
    /// Build the existing CommandBus envelope using the caller's stable retry key.
    pub fn envelope(&self, key: &PrefixedUlid) -> Result<CommandEnvelope, serde_json::Error> {
        let command_key = match self {
            Self::ImportRegistry { .. } => "treasury.import_acquiring_registry",
            Self::ReconcileSettlement { .. } => "treasury.reconcile_acquiring_settlement",
            Self::ConfirmFeeDocument { .. } => "treasury.confirm_acquiring_fee_document",
        };
        Ok(CommandEnvelope {
            command_key: command_key.into(),
            idempotency_key: key.to_string(),
            payload: serde_json::to_value(self)?,
        })
    }
}
