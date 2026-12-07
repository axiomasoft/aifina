//! Deterministic C-order contract advisory lock key ordering (`T08`, `T13`).

use std::collections::BTreeSet;

use aifina_core::{OrgId, PartyId, PrefixedUlid};
use serde::{Deserialize, Serialize};

/// Scoped contract lock coordinate `(org_id, party_id, contract_id)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractLockKey {
    /// Owning organization.
    pub org_id: OrgId,
    /// Counterparty identifier.
    pub party_id: PartyId,
    /// Contract identifier.
    pub contract_id: PrefixedUlid,
}

impl ContractLockKey {
    /// Canonical `COLLATE "C"` advisory lock string `"{org_id}:{party_id}:{contract_id}"`.
    #[must_use]
    pub fn canonical_string(&self) -> String {
        format!("{}:{}:{}", self.org_id, self.party_id, self.contract_id)
    }
}

/// Pure lock-order planner ensuring deadlock-free multi-contract clearing across PG and SQLite.
pub struct ContractAdvisoryLock;

impl ContractAdvisoryLock {
    /// Deduplicates and sorts contract lock keys strictly in ASCII / `COLLATE "C"` byte order.
    #[must_use]
    pub fn ordered_keys(keys: &[ContractLockKey]) -> Vec<String> {
        let unique: BTreeSet<String> = keys.iter().map(ContractLockKey::canonical_string).collect();
        let mut ordered: Vec<String> = unique.into_iter().collect();
        ordered.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        ordered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_and_orders_in_strict_byte_order() -> Result<(), String> {
        let org = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
        let p_a = PartyId::parse("pty_01J0000000000000000000000A").map_err(|e| e.to_string())?;
        let p_b = PartyId::parse("pty_01J0000000000000000000000B").map_err(|e| e.to_string())?;
        let c_1 =
            PrefixedUlid::parse("cnt_01J00000000000000000000001").map_err(|e| e.to_string())?;
        let c_2 =
            PrefixedUlid::parse("cnt_01J00000000000000000000002").map_err(|e| e.to_string())?;

        let k1 = ContractLockKey {
            org_id: org.clone(),
            party_id: p_b.clone(),
            contract_id: c_1.clone(),
        };
        let k2 = ContractLockKey {
            org_id: org.clone(),
            party_id: p_a.clone(),
            contract_id: c_2.clone(),
        };
        let k3 = ContractLockKey {
            org_id: org,
            party_id: p_a,
            contract_id: c_1,
        };

        let ordered = ContractAdvisoryLock::ordered_keys(&[k1.clone(), k2.clone(), k1, k3.clone()]);
        assert_eq!(ordered.len(), 3);
        assert_eq!(ordered[0], k3.canonical_string());
        assert_eq!(ordered[1], k2.canonical_string());
        assert!(ordered[0].as_bytes() < ordered[1].as_bytes());
        assert!(ordered[1].as_bytes() < ordered[2].as_bytes());
        Ok(())
    }
}
