//! Desktop chat vault. A dedicated SQLite3MC file and separately provisioned OS key.
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_authz::{
    PiiScrubber,
    pii_vault_isolated::{Surrogates, unscrub},
};
use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_ports::OsSecretStorePort;
use zeroize::Zeroizing;

/// Encrypted store whose handle cannot be reused for application queries.
pub struct DesktopChatVault(SqliteLifecycleHost);

fn unavailable(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "Chat vault unavailable",
    )
    .with_status(503)
}

impl DesktopChatVault {
    /// Use a different secret namespace from the application database.
    pub async fn open(
        chat: &SqliteLifecycleHost,
        secrets: &dyn OsSecretStorePort,
    ) -> Result<Self, ProblemDetails> {
        let key = secrets.get_kek("ai-chat-vault-v1").map_err(unavailable)?;
        Self::open_file(chat, &key).await
    }

    pub(crate) async fn open_file(
        chat: &SqliteLifecycleHost,
        key: &Zeroizing<[u8; 32]>,
    ) -> Result<Self, ProblemDetails> {
        let path = chat.db_path().with_extension("chat-vault.sqlite");
        if path == chat.db_path() || path.is_symlink() {
            return Err(unavailable("path"));
        }
        let host =
            SqliteLifecycleHost::open(path, key, SyncProfile::Normal, DeviceProfile::Desktop, 0)
                .map_err(unavailable)?;
        let tx = host.begin_immediate_write().await.map_err(unavailable)?;
        let db = tx.conn().map_err(unavailable)?;
        if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT IN ('_aifina_bootstrap','chat_surrogate'))",[],|r|r.get::<_,bool>(0)).map_err(unavailable)?{
            return Err(unavailable("mixed database"));
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_surrogate(
            conversation_id TEXT NOT NULL,placeholder TEXT NOT NULL,literal TEXT NOT NULL,
            PRIMARY KEY(conversation_id,placeholder)) STRICT;",
        )
        .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        Ok(Self(host))
    }

    /// Reject rebinding within a conversation.
    pub async fn save(
        &self,
        conversation: &PrefixedUlid,
        scrubber: &PiiScrubber,
    ) -> Result<(), ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
        for (token, value) in scrubber.surrogates() {
            let n=tx.conn().map_err(unavailable)?.execute("INSERT INTO chat_surrogate VALUES(?1,?2,?3)
                ON CONFLICT(conversation_id,placeholder) DO UPDATE SET literal=excluded.literal WHERE literal=excluded.literal",
                (conversation.as_str(),token,value)).map_err(unavailable)?;
            if n == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    "Placeholder already bound",
                )
                .with_status(409));
            }
        }
        tx.commit().map_err(unavailable)
    }

    /// Restore a complete buffered response with a single conversation lookup.
    pub async fn restore(
        &self,
        conversation: &PrefixedUlid,
        answer: &str,
    ) -> Result<String, ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
        let entries = tx
            .conn()
            .map_err(unavailable)?
            .prepare("SELECT placeholder,literal FROM chat_surrogate WHERE conversation_id=?1")
            .map_err(unavailable)?
            .query_map([conversation.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(unavailable)?
            .collect::<Result<Surrogates, _>>()
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        Ok(unscrub(answer, Some(&entries)))
    }
}
