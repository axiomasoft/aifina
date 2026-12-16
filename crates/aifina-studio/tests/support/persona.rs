use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};

pub(super) fn context(role: &str) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, 2),
        actor_id: ActorId::from_parts(1, 0, 3),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: role.into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 5),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use serde_json::json;
use std::sync::Mutex;

#[derive(Default)]
pub(super) struct ReceiptBus(pub(super) Mutex<Vec<CommandEnvelope>>);

impl CommandBus for ReceiptBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        command: CommandEnvelope,
    ) -> BoxFuture<'a, std::result::Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(command);
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 202,
                data: json!({}),
                idempotency_replayed: false,
            })
        })
    }
}
