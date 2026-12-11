use super::catalog::{ColBindType, ColMeta, MigrationTableMeta};

pub(super) fn extra_table_metas() -> Vec<MigrationTableMeta> {
    vec![
        MigrationTableMeta {
            name: "sys_outbox".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["event_id".to_owned()],
            conflict_cols: vec!["event_id".to_owned()],
            bucket_col: "event_id".to_owned(),
            upserts: Default::default(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "event_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "topic".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_jcs".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "status".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "occurred_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "created_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "tx_xid".into(),
                    ty: ColBindType::Xid8,
                    nullable: false,
                },
            ],
        },
        MigrationTableMeta {
            name: "sync_entity_changelog".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["org_id".to_owned(), "id".to_owned()],
            conflict_cols: vec!["org_id".to_owned(), "id".to_owned()],
            bucket_col: "id".to_owned(),
            upserts: Default::default(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "entity_table".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "server_commit_seq".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "op_kind".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "row_version".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_jcs".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "updated_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
            ],
        },
        MigrationTableMeta {
            name: "sys_external_effect_intent".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["org_id".to_owned(), "cmd_id".to_owned()],
            conflict_cols: vec!["org_id".to_owned(), "cmd_id".to_owned()],
            bucket_col: "cmd_id".to_owned(),
            upserts: Default::default(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "cmd_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "idempotency_key".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "effect_seq".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "placement_epoch".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "writer_epoch".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "gateway_kind".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_jcs".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "state".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "external_receipt_ref".into(),
                    ty: ColBindType::Text,
                    nullable: true,
                },
                ColMeta {
                    name: "updated_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
            ],
        },
        MigrationTableMeta {
            name: "custody_blob".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["org_id".to_owned(), "blob_ref".to_owned()],
            conflict_cols: vec!["org_id".to_owned(), "blob_ref".to_owned()],
            bucket_col: "blob_ref".to_owned(),
            upserts: Default::default(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "blob_ref".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "sha256_hex".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "content_type".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "size_bytes".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_bytes".into(),
                    ty: ColBindType::ByteaAsSqliteText,
                    nullable: false,
                },
                ColMeta {
                    name: "hold_mode".into(),
                    ty: ColBindType::Text,
                    nullable: true,
                },
                ColMeta {
                    name: "retain_until_epoch_secs".into(),
                    ty: ColBindType::BigInt,
                    nullable: true,
                },
                ColMeta {
                    name: "created_at".into(),
                    ty: ColBindType::Timestamptz,
                    nullable: false,
                },
            ],
        },
    ]
}
