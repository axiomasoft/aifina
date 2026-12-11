//! L2 planning for one donor document's current sealed posting.
use aifina_core::JournalEntryId;
use aifina_ledger::domain::journal::storno::StornoMode;

/// A version that is currently posted, selected by tenant, organization, donor and document.
pub struct PostedVersion {
    /// SHA-256 of the canonical source version.
    pub version_hash_sha256: [u8; 32],
    /// Sealed entry to reverse when this version is superseded or deleted.
    pub entry: JournalEntryId,
}

/// Ordered actions for a single source document.
#[derive(Debug, Eq, PartialEq)]
pub enum DeltaAction {
    /// Reverse the identified sealed entry.
    Reverse {
        /// Original, immutable ledger entry.
        entry: JournalEntryId,
        /// Accounting reversal mechanism.
        mode: StornoMode,
    },
    /// Post the specified replacement version.
    Post([u8; 32]),
}

/// Plan a creation, edit, deletion or replay. An absent incoming version denotes deletion.
pub fn delta_sync(current: Option<&PostedVersion>, incoming: Option<[u8; 32]>) -> Vec<DeltaAction> {
    if current.map(|p| p.version_hash_sha256) == incoming {
        return Vec::new();
    }
    let mut actions = Vec::new();
    if let Some(old) = current {
        actions.push(DeltaAction::Reverse {
            entry: old.entry.clone(),
            mode: StornoMode::RedNegative,
        });
    }
    actions.extend(incoming.map(DeltaAction::Post));
    actions
}
