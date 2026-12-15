//! Signed registry violations must leave both WAL tables untouched.
use super::*;

pub(super) async fn reject_invalid(
    app: &Router,
    db: &rusqlite::Connection,
    reserve: impl Fn() -> Value,
) -> Res {
    const LINE: &str = "/order/origin_order_line_id";
    for (field, invalid) in [
        ("/operation_id", "cmd_01J00000000000000000000001"),
        ("/operation_id", "pord_01J00000000000000000000001"),
        ("/operation_id", "op_"),
        ("/operation_id", "op_01J0000000000000000000000"),
        ("/operation_id", "op_01J000000000000000000000001"),
        ("/operation_id", "op_81J00000000000000000000001"),
        ("/operation_id", "op_01J0000000000000000000000I"),
        ("/operation_id", "op_01j00000000000000000000001"),
        (LINE, "ord_01J00000000000000000000001"),
        (LINE, "op_01J00000000000000000000001"),
        (LINE, "pord_81J00000000000000000000001"),
        ("/order/instance_id", "org_01J00000000000000000000001"),
        ("/order/org_id", "ten_01J00000000000000000000001"),
        ("/order/tenant_id", "acc_01J00000000000000000000001"),
    ] {
        let mut cmd = reserve();
        *cmd.pointer_mut(field).ok_or("missing field")? = json!(invalid);
        reject(app, &cmd, &signer(), 400, "INVALID_COMMAND").await?;
    }
    let count = "SELECT (SELECT count(*) FROM operations) + (SELECT count(*) FROM orders)";
    assert_eq!(db.query_row(count, [], |r| r.get::<_, i64>(0))?, 0);
    Ok(())
}
