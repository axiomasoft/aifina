//! SQL statements that must fail against a sealed and filed tax period.
/// Forbidden operations against a sealed and filed period, all checked on real rows.
pub const IMMUTABLE: &[&str] = &[
    "UPDATE tax_ledger_entry SET sign=-sign",
    "DELETE FROM tax_ledger_entry",
    "DELETE FROM tax_pack_install",
    "UPDATE tax_period_lock SET lock_status='OPEN'",
    "INSERT INTO tax_ledger_entry SELECT * FROM tax_ledger_entry",
    "UPDATE tax_return_snapshot SET status='READY_FOR_SIGN' WHERE cel_critical_refusal_count>0",
];
