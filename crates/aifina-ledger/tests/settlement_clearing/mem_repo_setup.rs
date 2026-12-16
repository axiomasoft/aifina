//! Account-role seeding and initialization helpers for `MemSettlementRepo`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, SessionId,
    TenantCtx, TenantId, domain::temporal::ValidInterval,
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, ReportingRole,
};
use aifina_ledger::domain::dimensions::{DimCode, HotSlotCode, SubkontoSchema};
use aifina_ledger::domain::settlement::SettlementAccountMap;

use super::MemSettlementRepo;

impl MemSettlementRepo {
    pub(super) fn empty(accounts: &SettlementAccountMap) -> Self {
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::generate(),
            session_id: SessionId::generate(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        Self {
            ctx,
            accounts_by_code: BTreeMap::new(),
            accounts_by_ver: BTreeMap::new(),
            configured_accounts: Some(accounts.clone()),
            dim_sets: BTreeMap::new(),
            dim_by_hash: BTreeMap::new(),
            groups: BTreeMap::new(),
            entry_to_group: BTreeMap::new(),
            line_originals: BTreeMap::new(),
            storno_ceiling: BTreeMap::new(),
            open_items: BTreeMap::new(),
            batches: BTreeMap::new(),
            locked_periods: BTreeMap::new(),
            locked_tax_periods: BTreeMap::new(),
            owned_parties: BTreeSet::new(),
            owned_contracts: BTreeMap::new(),
            last_locked_keys: Vec::new(),
        }
    }

    pub(super) fn seed_default_accounts(&mut self, accounts: &SettlementAccountMap) {
        for (role, book, code) in accounts.as_role_bindings() {
            let (kind, rr, pc) = match role {
                "STATUTORY_CASH" | "MGMT_CASH" | "MGMT_VAT_REC" => {
                    (AccountKind::Active, ReportingRole::None, false)
                }
                "STATUTORY_AR" | "STATUTORY_AP_ADVANCE" | "MGMT_AR" | "MGMT_ADV_OUT" => {
                    (AccountKind::Active, ReportingRole::ReceivableAsset, true)
                }
                "STATUTORY_AR_ADVANCE" | "STATUTORY_AP" | "MGMT_ADV_IN" | "MGMT_AP" => {
                    (AccountKind::Passive, ReportingRole::PayableLiability, true)
                }
                "STATUTORY_REVENUE" | "MGMT_REVENUE" => {
                    (AccountKind::Passive, ReportingRole::PreTaxProfit, false)
                }
                "STATUTORY_EXPENSE" | "MGMT_EXPENSE" => {
                    (AccountKind::Active, ReportingRole::PreTaxProfit, false)
                }
                "STATUTORY_VAT_PAYABLE" => (AccountKind::ActivePassive, ReportingRole::None, false),
                "MGMT_VAT_PAY" => (AccountKind::Passive, ReportingRole::None, false),
                "STATUTORY_AR_ADVANCE_VAT" => {
                    (AccountKind::Active, ReportingRole::PayableVatContra, true)
                }
                "STATUTORY_AP_ADVANCE_VAT" => (
                    AccountKind::Passive,
                    ReportingRole::ReceivableVatContra,
                    true,
                ),
                other => panic!("unexpected role {other}"),
            };
            self.register_account_spec(book, code, kind, rr, pc);
        }
    }

    pub(crate) fn register_account_spec(
        &mut self,
        book: BookScope,
        code: &str,
        kind: AccountKind,
        reporting_role: ReportingRole,
        party_contract: bool,
    ) {
        let ver_id = PrefixedUlid::generate("acv").expect("ulid");
        let acc_id = AccountId::generate();
        let mut required_dims = BTreeSet::new();
        if party_contract {
            required_dims.insert(DimCode::Hot(HotSlotCode::Party));
            required_dims.insert(DimCode::Hot(HotSlotCode::Contract));
        }
        let ver = AccountVersion {
            id: ver_id.clone(),
            account_id: acc_id,
            book_scope: book,
            code: code.to_owned(),
            name_i18n_jcs: format!("{{\"en\":\"{code}\"}}"),
            parent_path: "/".to_owned(),
            account_class: AccountClass::Balance,
            account_kind: kind,
            is_postable: true,
            disallow_negative_balance: false,
            is_tax_tracked: false,
            fx_reval_mode: FxRevalMode::None,
            deferred_tax_category: "NONE".to_owned(),
            subkonto_schema: SubkontoSchema {
                required_dims,
                turnovers_only: false,
            },
            reporting_role,
            valid: ValidInterval {
                valid_from: BusinessDate::parse("2020-01-01").expect("date"),
                valid_to: None,
            },
            recorded_at_ms: 0,
            superseded_at_ms: None,
            superseded_by_id: None,
        };
        self.accounts_by_code
            .insert((book, code.to_owned()), ver.clone());
        self.accounts_by_ver.insert(ver_id, ver);
    }
}
