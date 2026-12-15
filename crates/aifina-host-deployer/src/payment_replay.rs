//! SQLite-only admission checks before any host dependencies are called.
use super::*;

#[test]
fn payment_replay_is_bound_to_the_original_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.sqlite");
    let mut journal = Journal::open(&path)?;
    let mut cmd: protocol::HostDeployCommandV1 = serde_json::from_value(serde_json::json!({
        "action":"RESERVE_INSTANCE","operation_id":"op_01J00000000000000000000001",
        "order":{"tenant_id":"ten_01J00000000000000000000001","org_id":"org_01J00000000000000000000001",
        "origin_order_line_id":"pord_01J00000000000000000000001","instance_id":"inst_01J00000000000000000000001",
        "slug":"demo","release":{"product_code":"demo","image_ref":"demo","env_prefix":"DEMO_",
        "base_domain":"example.org","control_plane_schema":"demo","env_template":{},"port":80,
        "health_program":"server","health_argument":"check"}}}))?;
    assert!(matches!(
        journal.claim(&cmd, "one", true),
        Ok(Claim::Execute { replay: false })
    ));
    assert!(matches!(journal.finish(&cmd), Ok("INSTANCE_RESERVED")));
    drop(journal);
    let mut journal = Journal::open(&path)?;
    assert!(matches!(journal.claim(&cmd,"one",true),Ok(Claim::Done(s)) if s=="INSTANCE_RESERVED"));
    assert!(matches!(
        journal.claim(&cmd, "two", true),
        Err(Fault::Conflict)
    ));
    cmd.operation_id = "op_01J00000000000000000000002".into();
    cmd.action = protocol::Action::AdmitRuntime;
    assert!(matches!(
        journal.claim(&cmd, "two", true),
        Err(Fault::Sequence)
    ));
    Ok(())
}
