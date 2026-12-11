#[derive(Clone, Copy)]
pub(super) enum ColKind {
    Text,
    Blob,
    Int,
    Bool,
}

impl ColKind {
    const fn required(self, name: &'static str) -> (&'static str, Self, bool) {
        (name, self, false)
    }

    const fn optional(self, name: &'static str) -> (&'static str, Self, bool) {
        (name, self, true)
    }
}

pub(super) struct ExtraTable {
    pub(super) name: &'static str,
    pub(super) pk_cols: &'static [&'static str],
    pub(super) admission_trigger: bool,
    pub(super) cols: &'static [(&'static str, ColKind, bool)],
}

pub(super) const EXTRA_TABLES: &[ExtraTable] = &[
    ExtraTable {
        name: "sys_outbox",
        pk_cols: &["event_id"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("event_id"),
            ColKind::Text.required("org_id"),
            ColKind::Text.required("topic"),
            ColKind::Text.required("payload_jcs"),
            ColKind::Text.required("status"),
            ColKind::Int.required("occurred_at_ms"),
            ColKind::Int.required("created_at_ms"),
            ColKind::Text.required("tx_xid"),
        ],
    },
    ExtraTable {
        name: "sync_entity_changelog",
        pk_cols: &["org_id", "id"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("org_id"),
            ColKind::Text.required("entity_table"),
            ColKind::Text.required("id"),
            ColKind::Int.required("server_commit_seq"),
            ColKind::Text.required("op_kind"),
            ColKind::Int.required("row_version"),
            ColKind::Text.required("payload_jcs"),
            ColKind::Int.required("updated_at_ms"),
        ],
    },
    ExtraTable {
        name: "sys_external_effect_intent",
        pk_cols: &["org_id", "cmd_id"],
        admission_trigger: false,
        cols: &[
            ColKind::Text.required("org_id"),
            ColKind::Text.required("cmd_id"),
            ColKind::Text.required("idempotency_key"),
            ColKind::Int.required("effect_seq"),
            ColKind::Int.required("placement_epoch"),
            ColKind::Int.required("writer_epoch"),
            ColKind::Text.required("gateway_kind"),
            ColKind::Text.required("payload_jcs"),
            ColKind::Text.required("state"),
            ColKind::Text.optional("external_receipt_ref"),
            ColKind::Int.required("updated_at_ms"),
        ],
    },
    ExtraTable {
        name: "custody_blob",
        pk_cols: &["org_id", "blob_ref"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("org_id"),
            ColKind::Text.required("blob_ref"),
            ColKind::Text.required("sha256_hex"),
            ColKind::Text.required("content_type"),
            ColKind::Int.required("size_bytes"),
            ColKind::Text.required("payload_bytes"),
            ColKind::Text.optional("hold_mode"),
            ColKind::Int.optional("retain_until_epoch_secs"),
            ColKind::Text.required("created_at"),
        ],
    },
    ExtraTable {
        name: "sys_tenant_sync_seq",
        pk_cols: &["org_id"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("org_id"),
            ColKind::Int.required("last_commit_seq"),
        ],
    },
    ExtraTable {
        name: "agt_autonomy_grants",
        pk_cols: &["id"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("id"),
            ColKind::Text.required("tenant_id"),
            ColKind::Text.required("org_id"),
            ColKind::Int.required("cap_minor"),
            ColKind::Int.required("used_minor"),
            ColKind::Text.optional("currency"),
            ColKind::Text.required("issuer_identity_id"),
            ColKind::Text.optional("issuer_engagement_id"),
            ColKind::Int.required("engagement_epoch"),
            ColKind::Text.required("status"),
            ColKind::Int.optional("revoked_at"),
            ColKind::Int.required("created_at"),
        ],
    },
    ExtraTable {
        name: "partner_confirmation_tokens",
        pk_cols: &["token_id"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("token_id"),
            ColKind::Text.required("tenant_id"),
            ColKind::Text.required("org_id"),
            ColKind::Int.required("engagement_epoch"),
            ColKind::Text.required("status"),
            ColKind::Int.optional("invalidated_at"),
            ColKind::Int.required("created_at"),
        ],
    },
    ExtraTable {
        name: "partner_handover_step_log",
        pk_cols: &["handover_id", "engagement_epoch", "step_name"],
        admission_trigger: true,
        cols: &[
            ColKind::Text.required("handover_id"),
            ColKind::Text.required("tenant_id"),
            ColKind::Text.required("org_id"),
            ColKind::Int.required("engagement_epoch"),
            ColKind::Text.required("step_name"),
            ColKind::Text.required("result_jcs"),
            ColKind::Int.required("completed_at"),
        ],
    },
];
