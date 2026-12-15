//! Scrubbed chat content only. Surrogate dictionaries live outside this database.
use crate::{
    LogicalType::{
        CanonicalText as Text, PrefixedUlid as Id, SignedJcsText as Jcs, UnixEpochMsI64,
    },
    MutabilityPolicy::MutableTenant,
    SyncClass, TableSpec,
    dual_db_ddl_generator::{req, tbl},
};

/// Parent-first tenant registers used by fresh installs and upgrades.
pub fn tables() -> Vec<TableSpec> {
    let chat = |name, check, mut fields: Vec<_>| {
        fields.push(req("created_at_ms", UnixEpochMsI64));
        fields.push(
            req("sync_class", Text)
                .with_default("'DOC_OWNER_WINS'", "'DOC_OWNER_WINS'")
                .with_check("sync_class = 'DOC_OWNER_WINS'"),
        );
        let mut table = tbl(
            name,
            fields,
            MutableTenant {
                allow_delete: false,
            },
            vec![],
        );
        table.columns[0] = req("id", Id).with_check(check);
        table.sync_class = SyncClass::ClassBDocuments;
        let fk = match name {
            "ai_chat_thread" => "FOREIGN KEY (org_id) REFERENCES core_organization (id)",
            "ai_chat_message" => {
                "FOREIGN KEY (org_id, thread_id) REFERENCES ai_chat_thread (org_id, id)"
            }
            _ => "FOREIGN KEY (org_id, message_id) REFERENCES ai_chat_message (org_id, id)",
        };
        table.with_constraint(crate::NamedConstraint::dual("chat_parent_fk", fk))
    };
    vec![
        chat(
            "ai_chat_thread",
            "substr(id,1,4) = 'thr_'",
            vec![req("actor_id", Id), req("title", Text)],
        ),
        chat(
            "ai_chat_message",
            "substr(id,1,4) = 'msg_'",
            vec![
                req("thread_id", Id),
                req("role", Text).with_check("role IN ('user','assistant','system','tool')"),
                req("content", Text),
            ],
        ),
        chat(
            "ai_chat_tool_call",
            "substr(id,1,4) = 'tcl_'",
            vec![
                req("message_id", Id),
                req("tool_name", Text),
                req("arguments", Jcs),
            ],
        ),
        chat(
            "ai_chat_ui_directive",
            "substr(id,1,4) = 'uid_'",
            vec![req("message_id", Id), req("directive", Jcs)],
        ),
    ]
}
