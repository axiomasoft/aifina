//! Draft editing, posting, Chart of Accounts loading, and dimension interning within the caller's transaction.
pub mod coa_profile_loader;
pub mod fx_conversion;
pub mod fx_posting;
pub mod fx_revaluation;
pub mod fx_settlement;
pub mod intern_dimension_set;
use crate::domain::posting::{DocumentPostingContributor, RegisterMovementContributor};
use crate::{
    domain::{
        balance::{aggregate, invalid},
        documents::{PatchDocumentLinesDiffCommand, Post},
    },
    ports::DocumentRepository,
};
use aifina_core::{CurrencyCode, Money, ProblemDetails};
use std::num::NonZeroUsize;

/// Operational draft editing limit and writer subseries.
pub struct DocumentConfig {
    limit: NonZeroUsize,
    node: String,
    contributors: &'static [&'static dyn DocumentPostingContributor],
}
impl DocumentConfig {
    /// Bind limits and series to the host configuration.
    pub fn new(limit: usize, node: &str) -> Result<Self, ProblemDetails> {
        let limit = NonZeroUsize::new(limit).ok_or_else(|| invalid("empty patch limit"))?;
        if node.is_empty() || !node.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err(invalid("invalid writer subseries"));
        }
        Ok(Self {
            limit,
            node: node.to_owned(),
            contributors: &[
                &RegisterMovementContributor,
                &crate::domain::posting::JournalDocumentContributor,
            ],
        })
    }
}
/// Ordered workflows for editing and posting.
pub struct DocumentLifecycleService<'a, R> {
    repo: &'a mut R,
    config: &'a DocumentConfig,
}
impl<'a, R: DocumentRepository> DocumentLifecycleService<'a, R> {
    /// Bind repository already enlisted in the receipt transaction.
    pub fn new(repo: &'a mut R, config: &'a DocumentConfig) -> Self {
        Self { repo, config }
    }
    /// Patch only named identities and recalculate totals from all final rows.
    pub async fn patch(
        &mut self,
        patch: PatchDocumentLinesDiffCommand,
    ) -> Result<(), ProblemDetails> {
        let id = &patch.doc_id;
        let (kind, _, currency) = self
            .repo
            .lock_draft(id, patch.expected_draft_revision)
            .await?;
        if kind == "PRIMARY_DOCUMENT" {
            return Err(invalid("primary document owns its lines"));
        }
        patch.validate(currency, self.config.limit.get())?;
        for line in &patch.added_lines {
            self.repo.insert_line(id, line).await?
        }
        for line in &patch.updated_lines {
            self.repo.update_line(id, line).await?
        }
        for line in &patch.removed_line_ids {
            self.repo.remove_line(id, line).await?
        }
        let (total, tax) = totals(currency, self.repo.amounts(id).await?)?;
        self.repo
            .finish_patch(id, patch.expected_draft_revision, total, tax)
            .await
    }
    /// Run period admission, contributor validation, guard, late allocation and sealing.
    pub async fn post_document(
        &mut self,
        post: Post,
        idempotency: &str,
    ) -> Result<(), ProblemDetails> {
        let id = &post.doc_id;
        let (kind, date, currency) = self
            .repo
            .lock_draft(id, post.expected_draft_revision)
            .await?;
        self.repo.check_period(date).await?;
        let contributor = self
            .config
            .contributors
            .iter()
            .find(|c| c.document_type() == kind)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.missing_contributor",
                    "Required posting contributor is unavailable",
                )
                .with_status(409)
            })?;
        let emissions =
            contributor.prepare_emissions(self.repo.posting_lines(id).await?, post.journal)?;
        let moves = emissions.movements;
        if let Some(group) = &emissions.journal
            && (group.document_id.as_ref() != Some(id)
                || group.economic_date != date
                || group.functional_currency != currency)
        {
            return Err(invalid("document journal identity mismatch"));
        }
        self.repo
            .post_with_hooks(id, date, currency, emissions.journal, idempotency)
            .await?;
        for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
            self.repo.adjust(&resource, delta, idempotency).await?;
        }
        let number = self
            .repo
            .next_number(&kind, date.inner().year(), &self.config.node)
            .await?;
        for movement in &moves {
            self.repo.record(id, date, movement).await?
        }
        self.repo
            .seal(id, &number, post.expected_draft_revision)
            .await
    }
}
/// Sum in checked wide intermediates before enforcing the monetary ceiling.
pub fn totals(
    currency: CurrencyCode,
    rows: Vec<(i64, i64)>,
) -> Result<(Money, Money), ProblemDetails> {
    let (mut amount, mut tax) = (0_i128, 0_i128);
    for (a, t) in rows {
        amount = amount
            .checked_add(i128::from(a))
            .ok_or_else(|| invalid("amount overflow"))?;
        tax = tax
            .checked_add(i128::from(t))
            .ok_or_else(|| invalid("tax overflow"))?;
    }
    let money = |v| {
        Money::new(
            i64::try_from(v).map_err(|_| invalid("total exceeds i64"))?,
            currency,
        )
        .map_err(|e| invalid(&e.to_string()))
    };
    Ok((money(amount)?, money(tax)?))
}
pub mod journal_recovery;
pub mod month_close_admission;
pub mod month_close_dag;
mod month_close_post;
pub mod posting_pipeline;
pub mod profit_reconciliation_bridge_metric;
pub mod red_storno_once;
pub mod red_storno_service;
pub mod rollup_projection_builder;
pub mod settlement_account_roles;
pub mod settlement_allocation_engine;
pub mod settlement_commands;
pub mod settlement_gl;
pub mod settlement_lifecycle;
pub mod settlement_netting;
pub mod settlement_payment;
pub mod settlement_payment_clearing;
pub mod settlement_payment_gl;
pub mod settlement_reclass_exec;
pub mod settlement_reclass_gl;
mod settlement_replay;
pub mod settlement_rewind;
pub mod settlement_unalloc_gl;

pub mod periods;
