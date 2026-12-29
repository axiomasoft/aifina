use super::*;

impl AdaptiveSodEngine {
    /// Checks static SoD over `∪ abilities(user)` (`CONTROLLED_MATRIX` -> `HTTP 409 aifina.auth.sod_conflict`).
    pub fn check_static_role_union(
        mode: SodGovernanceMode,
        user_union_abilities: &[String],
    ) -> Result<Option<String>, ProblemDetails> {
        GenericAdaptiveSodEngine::check_static_role_union(
            &AifinaSodRuleCatalog,
            mode,
            user_union_abilities,
        )
        .map_err(remap_problem)
    }

    /// Latches a newly created or modified counterparty bank account for `SOD-01`.
    pub fn latch_bank_account_change(
        &mut self,
        org_id: &OrgId,
        bank_account_key: &str,
        creator_principal_id: &str,
        now_secs: i64,
    ) {
        self.inner
            .latch_resource_change(org_id, bank_account_key, creator_principal_id, now_secs);
    }

    /// Confirms the first successful payment on a latched bank account by a distinct principal,
    /// lifting the `SOD-01` block.
    pub fn confirm_first_successful_payment(
        &mut self,
        org_id: &OrgId,
        bank_account_key: &str,
        approver_principal_id: &str,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        self.inner
            .confirm_first_operation(org_id, bank_account_key, approver_principal_id, now_secs)
            .map_err(remap_problem)
    }

    /// Returns current `SOD-01` latch state for `(org_id, bank_account_key)`.
    #[must_use]
    pub fn bank_account_latch(
        &self,
        org_id: &OrgId,
        bank_account_key: &str,
    ) -> Option<&BankAccountLatchState> {
        self.inner.resource_latch(org_id, bank_account_key)
    }
}
