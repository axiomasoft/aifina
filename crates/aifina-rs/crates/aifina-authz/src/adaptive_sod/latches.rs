use super::*;

impl AdaptiveSodEngine {
    /// Checks static SoD over `∪ abilities(user)` (`CONTROLLED_MATRIX` -> `HTTP 409 aifina.auth.sod_conflict`).
    pub fn check_static_role_union(
        mode: SodGovernanceMode,
        user_union_abilities: &[String],
    ) -> Result<Option<String>, ProblemDetails> {
        let set: BTreeSet<&str> = user_union_abilities.iter().map(String::as_str).collect();
        for rule in SOD_RULES {
            if rule.scope == SodScope::BatchExecution {
                continue;
            }
            let has_a = rule.ability_a.iter().any(|a| set.contains(a));
            let has_b = rule.ability_b.iter().any(|b| set.contains(b));
            if has_a && has_b {
                match mode {
                    SodGovernanceMode::ControlledMatrix => {
                        return Err(ProblemDetails::from_code(
                            "aifina.auth.sod_conflict",
                            format!(
                                "static union SoD violation `{}`: conflicting abilities across assigned roles",
                                rule.code
                            ),
                        )
                        .with_status(409)
                        .with_violations(vec![ProblemViolation {
                            field: "roles".to_owned(),
                            code: rule.code.to_owned(),
                            message: rule.rationale.to_owned(),
                        }]));
                    }
                    SodGovernanceMode::SoloFasttrack => {
                        return Ok(Some(format!("advisory_warn:{}", rule.code)));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Latches a newly created or modified counterparty bank account for `SOD-01`.
    pub fn latch_bank_account_change(
        &mut self,
        org_id: &OrgId,
        bank_account_key: &str,
        creator_principal_id: &str,
        now_secs: i64,
    ) {
        self.bank_account_latches.insert(
            (org_id.as_str().to_owned(), bank_account_key.to_owned()),
            BankAccountLatchState::UnverifiedFirstPayment {
                creator_principal_id: creator_principal_id.to_owned(),
                changed_at_secs: now_secs,
            },
        );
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
        let key = (org_id.as_str().to_owned(), bank_account_key.to_owned());
        if let Some(BankAccountLatchState::UnverifiedFirstPayment {
            creator_principal_id,
            ..
        }) = self.bank_account_latches.get(&key)
            && creator_principal_id == approver_principal_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "SOD-01: first successful payment on new/changed bank account must be confirmed by a different principal",
            ));
        }
        self.bank_account_latches.insert(
            key,
            BankAccountLatchState::Verified {
                verified_by_principal_id: approver_principal_id.to_owned(),
                verified_at_secs: now_secs,
            },
        );
        Ok(())
    }

    /// Returns current `SOD-01` latch state for `(org_id, bank_account_key)`.
    #[must_use]
    pub fn bank_account_latch(
        &self,
        org_id: &OrgId,
        bank_account_key: &str,
    ) -> Option<&BankAccountLatchState> {
        self.bank_account_latches
            .get(&(org_id.as_str().to_owned(), bank_account_key.to_owned()))
    }
}
