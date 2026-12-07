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
        for ident in &group.identities {
            self.entry_to_group
                .insert(ident.id.clone(), group.id.clone());
        }
        self.groups.insert(group.id.clone(), group.clone());
        Ok(())
    }
}
