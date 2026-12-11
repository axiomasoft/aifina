//! Shared signed-route and native-writer fixtures.
use aifina_core::{CommandReceiptId, SessionId, TenantCtx};
use rusqlite::Connection;
use serde_json::{Value, json};
/// Organization used by the attendance scenario.
pub const ORG: &str = "org_01J00000000000000000000001";
/// Service account that submits attendance batches.
pub const ACTOR: &str = "usr_01J00000000000000000000008";
/// Error returned by the attendance fixture.
pub type Error = Box<dyn std::error::Error>;
/// Construct a scoped payroll service context.
pub fn context() -> Result<TenantCtx, Error> {
    Ok(serde_json::from_value(
        json!({"tenantId":"ten_01J00000000000000000000001","orgId":ORG,"actorId":ACTOR,"actorKind":"service","sessionId":SessionId::generate(),"activeRoleId":"hr_payroll","policyEpoch":1,"staffEpoch":1,"correlationId":CommandReceiptId::generate(),"readSensitive":true,"visibleDirectionIds":"*"}),
    )?)
}
/// Build the raw April timesheet at the given revision.
pub fn batch(revision: i64) -> Value {
    json!({"batchId":format!("01963a80-7c10-7000-8000-{revision:012}"),"targetSystem":"aifina","periodMonth":"2026-04","halfMonthScope":"FULL_MONTH","revisionNo":revision,"mode":"RAW_TIMESHEET_T13","summaryLines":[],"employeeShifts":[{"employmentExtRef":"employee","workDate":"2026-04-15","code":"Я","hoursScaled2":800}]})
}
/// Insert the shift’s linked employee and direction.
pub fn employment(db: &Connection) -> Result<(), Error> {
    db.execute_batch(&format!("
        INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES('{ORG}','dir_00000000000000000000000006',1,'Sales','sales',1,'/');
        INSERT INTO hr_pii_vault(id,org_id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES('vlt_00000000000000000000000001','{ORG}','per_00000000000000000000000001',hex(zeroblob(32)),X'01',1);
        INSERT INTO hr_person(id,org_id,hr_pii_vault_id,snils_blind_idx,created_at) VALUES('per_00000000000000000000000001','{ORG}','vlt_00000000000000000000000001',hex(zeroblob(32)),1);
        INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,is_executive_secret,hired_on,created_at) VALUES('emp_00000000000000000000000001','{ORG}','per_00000000000000000000000001','dir_00000000000000000000000006','PRIMARY_TD',1,'2026-01-01',1);
        INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id) VALUES('ext_00000000000000000000000008','{ORG}',1,'SIBLING','employee','employment','emp_00000000000000000000000001');"))?;
    Ok(())
}
/// Read one scalar count or amount from the fixture database.
pub fn count(db: &Connection, sql: &str) -> rusqlite::Result<i64> {
    db.query_row(sql, [], |r| r.get(0))
}
