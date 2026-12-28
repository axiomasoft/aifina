//! CoA, DimensionSet, Temporal, and JournalRepository trait impls for `MemSettlementRepo`.

use aifina_core::{
    AccountId, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::domain::coa::{AccountVersion, BookScope, CoaProfileRecord, NewAccountIdentity};
use aifina_ledger::domain::dimensions::{
    CanonicalDimensionSet, ExtraDimTypeCode, HotSlotCode, InternedDimensionSet,
};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use aifina_ledger::ports::journal::JournalRepository;
use aifina_ports::ports::temporal::TemporalRepository;

use super::MemSettlementRepo;

impl TemporalRepository<AccountId, AccountVersion> for MemSettlementRepo {
    async fn as_of(
        &mut self,
        _ctx: &TenantCtx,
        _key: &AccountId,
        _slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(None)
    }
    async fn append_version(
        &mut self,
        _ctx: &TenantCtx,
        _key: &AccountId,
        _id: &PrefixedUlid,
        _prev: Option<&PrefixedUlid>,
        _v: ValidInterval,
        _now: i64,
        _val: &AccountVersion,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

impl CoaRepository for MemSettlementRepo {
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn find_profile(
        &mut self,
        _ctx: &TenantCtx,
        _id: &str,
    ) -> Result<Option<CoaProfileRecord>, ProblemDetails> {
        Ok(None)
    }
    async fn upsert_profile(
        &mut self,
        _ctx: &TenantCtx,
        _r: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn find_or_create_account(
        &mut self,
        _ctx: &TenantCtx,
        _id: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails> {
        Ok((AccountId::generate(), true))
    }
    async fn find_account_identity(
        &mut self,
        _ctx: &TenantCtx,
        _id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails> {
        Ok(None)
    }
    async fn resolve_account_by_code(
        &mut self,
        _ctx: &TenantCtx,
        book: BookScope,
        code: &str,
        _slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(self.accounts_by_code.get(&(book, code.to_owned())).cloned())
    }
    async fn resolve_version_by_id(
        &mut self,
        _ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(self.accounts_by_ver.get(id).cloned())
    }
    async fn list_active_versions(
        &mut self,
        _ctx: &TenantCtx,
        book: BookScope,
        _slice: TemporalSlice,
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        Ok(self
            .accounts_by_code
            .iter()
            .filter(|((b, _), _)| *b == book)
            .map(|(_, v)| v.clone())
            .collect())
    }
    async fn verify_hot_slot_target_owned(
        &mut self,
        _ctx: &TenantCtx,
        _slot: HotSlotCode,
        _target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        Ok(true)
    }
}

impl DimensionSetRepository for MemSettlementRepo {
    async fn ensure_dimensions_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn intern_canonical_set(
        &mut self,
        _ctx: &TenantCtx,
        canonical: &CanonicalDimensionSet,
        cand: &PrefixedUlid,
        _now: i64,
    ) -> Result<InternedDimensionSet, ProblemDetails> {
        if let Some(existing_id) = self.dim_by_hash.get(&canonical.canonical_blake3_hex) {
            return Ok(self.dim_sets.get(existing_id).expect("set").clone());
        }
        let set = InternedDimensionSet {
            dimension_set_id: cand.clone(),
            canonical_blake3_hex: canonical.canonical_blake3_hex.clone(),
            dims_jcs: canonical.dims_jcs.clone(),
            dim_count: i64::try_from(canonical.entries.len()).unwrap_or(0),
            entries: canonical.entries.clone(),
            created: true,
        };
        self.dim_by_hash
            .insert(canonical.canonical_blake3_hex.clone(), cand.clone());
        self.dim_sets.insert(cand.clone(), set.clone());
        Ok(set)
    }
    async fn get_dimension_set(
        &mut self,
        _ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        Ok(self.dim_sets.get(id).cloned())
    }
    async fn find_sets_by_target(
        &mut self,
        _ctx: &TenantCtx,
        _t: ExtraDimTypeCode,
        _u: &PrefixedUlid,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn verify_extra_dim_target_owned(
        &mut self,
        _ctx: &TenantCtx,
        _t: ExtraDimTypeCode,
        _u: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        Ok(true)
    }
}

impl JournalRepository for MemSettlementRepo {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        self.accounts_by_ver.get(id).cloned().ok_or_else(|| {
            ProblemDetails::from_code("aifina.ledger.unknown_account", "missing version")
        })
    }
    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        let gid = self.entry_to_group.get(id).unwrap_or(id);
        self.groups
            .get(gid)
            .cloned()
            .ok_or_else(|| ProblemDetails::from_code("aifina.ledger.not_found", "missing group"))
    }
    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        let mut pending_ceiling = Vec::new();
        for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
            if let Some(rev) = &ident.reversal {
                let orig_gid =
                    self.entry_to_group
                        .get(&rev.entry_id)
                        .cloned()
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.ledger.not_found",
                                "missing reversal target",
                            )
                        })?;
                let orig_group = &self.groups[&orig_gid];
                let orig_ident = orig_group
                    .identities
                    .iter()
                    .find(|i| i.id == rev.entry_id)
                    .expect("orig ident");
                for (idx, line) in entry.lines.iter().enumerate() {
                    let orig_line_no = usize::from(rev.line_numbers[idx]) - 1;
                    let orig_line_id = orig_ident.line_ids[orig_line_no].clone();
                    pending_ceiling.push((
                        orig_line_id,
                        line.leg.amount.minor.abs(),
                        line.leg.base_amount.minor.abs(),
                    ));
                }
            } else {
                for (idx, line) in entry.lines.iter().enumerate() {
                    if let Some(Some(lrev)) = ident.line_reversals.get(idx) {
                        pending_ceiling.push((
                            lrev.original_line_id.clone(),
                            line.leg.amount.minor.abs(),
                            line.leg.base_amount.minor.abs(),
                        ));
                    }
                }
            }
        }
        let mut temp_ceil = self.storno_ceiling.clone();
        for (orig_id, da, db) in &pending_ceiling {
            let &(orig_a, orig_b) = self.line_originals.get(orig_id).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.storno_analytic_mismatch",
                    "cannot storno non-positive or unknown line",
                )
            })?;
            let cell = temp_ceil.entry(orig_id.clone()).or_insert((0, 0));
            cell.0 += da;
            cell.1 += db;
            if cell.0 > orig_a || cell.1 > orig_b {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.storno_overflow",
                    "I3_STORNO_OVERFLOW",
                )
                .with_status(409));
            }
        }
        self.storno_ceiling = temp_ceil;
        for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
            self.entry_to_group
                .insert(ident.id.clone(), group.id.clone());
            for (idx, line) in entry.lines.iter().enumerate() {
                let is_rev = ident.reversal.is_some()
                    || ident
                        .line_reversals
                        .get(idx)
                        .and_then(Option::as_ref)
                        .is_some();
                if !is_rev {
                    self.line_originals.insert(
                        ident.line_ids[idx].clone(),
                        (line.leg.amount.minor, line.leg.base_amount.minor),
                    );
                }
            }
        }
        self.groups.insert(group.id.clone(), group.clone());
        Ok(())
    }
}

impl MemSettlementRepo {
    pub(crate) fn account_turnover_and_saldo(
        &self,
        book: BookScope,
        code: &str,
        ccy: aifina_core::CurrencyCode,
    ) -> (i64, i64, i64) {
        self.account_turnover_filtered(book, code, ccy, None, None)
    }

    pub(crate) fn account_turnover_for_contract(
        &self,
        book: BookScope,
        code: &str,
        ccy: aifina_core::CurrencyCode,
        party: &aifina_core::PartyId,
        contract: &PrefixedUlid,
    ) -> (i64, i64, i64) {
        self.account_turnover_filtered(book, code, ccy, Some(party), Some(contract))
    }

    fn account_turnover_filtered(
        &self,
        book: BookScope,
        code: &str,
        ccy: aifina_core::CurrencyCode,
        party: Option<&aifina_core::PartyId>,
        contract: Option<&PrefixedUlid>,
    ) -> (i64, i64, i64) {
        let Some(ver) = self.accounts_by_code.get(&(book, code.to_owned())) else {
            return (0, 0, 0);
        };
        let mut dr = 0_i64;
        let mut cr = 0_i64;
        for group in self.groups.values() {
            for entry in &group.posting.entries {
                if entry.book_code != book {
                    continue;
                }
                for line in &entry.lines {
                    if line.leg.account_version_id != ver.id || line.leg.amount.currency != ccy {
                        continue;
                    }
                    if let Some(p) = party
                        && line.leg.hot_slots.party_id.as_ref() != Some(p)
                    {
                        continue;
                    }
                    if let Some(c) = contract
                        && line.leg.hot_slots.contract_id.as_ref() != Some(c)
                    {
                        continue;
                    }
                    match line.leg.side {
                        aifina_ledger::domain::coa::LegSide::Debit => dr += line.leg.amount.minor,
                        aifina_ledger::domain::coa::LegSide::Credit => cr += line.leg.amount.minor,
                    }
                }
            }
        }
        (dr, cr, dr - cr)
    }
}
