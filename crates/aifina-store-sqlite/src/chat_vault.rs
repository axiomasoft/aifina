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

/// Cursor pointing to the last private chat block read by a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatBlockCursor {
    /// Monotonic block sequence number within `(org_id, subject_id)`.
    pub block_seq: i64,
    /// Key epoch under which the cursor was issued.
    pub key_epoch: i64,
}

/// Decrypted message returned from the private subject/device chat channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateChatMessage {
    /// Monotonic block sequence number within `(org_id, subject_id)`.
    pub block_seq: i64,
    /// Key epoch that encrypted this block.
    pub key_epoch: i64,
    /// Decrypted UTF-8 plaintext.
    pub plaintext: String,
}

fn forbidden(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail).with_status(403)
}

fn hash_key(key: &[u8; 32]) -> [u8; 32] {
    *blake3::hash(key).as_bytes()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

struct BlockHeader<'a> {
    org_id: &'a str,
    subject_id: &'a str,
    block_seq: i64,
    key_epoch: i64,
}

struct EncryptedBlockRow {
    block_seq: i64,
    row_epoch: i64,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
    tag: Vec<u8>,
}

fn seal_block(
    hdr: &BlockHeader<'_>,
    key: &[u8; 32],
    nonce: &[u8; 24],
    plaintext: &[u8],
) -> (Vec<u8>, [u8; 32]) {
    let mut ciphertext = Vec::with_capacity(plaintext.len());
    let mut counter: u64 = 0;
    for chunk in plaintext.chunks(32) {
        let mut hasher = blake3::Hasher::new_keyed(key);
        hasher.update(nonce);
        hasher.update(&counter.to_le_bytes());
        let pad = hasher.finalize();
        for (p, k) in chunk.iter().zip(pad.as_bytes().iter()) {
            ciphertext.push(p ^ k);
        }
        counter = counter.wrapping_add(1);
    }
    let mut mac = blake3::Hasher::new_keyed(key);
    mac.update(hdr.org_id.as_bytes());
    mac.update(b"\0");
    mac.update(hdr.subject_id.as_bytes());
    mac.update(&hdr.block_seq.to_le_bytes());
    mac.update(&hdr.key_epoch.to_le_bytes());
    mac.update(nonce);
    mac.update(&ciphertext);
    let tag = *mac.finalize().as_bytes();
    (ciphertext, tag)
}

fn open_block(
    hdr: &BlockHeader<'_>,
    key: &[u8; 32],
    nonce: &[u8; 24],
    ciphertext: &[u8],
    tag: &[u8],
) -> Result<String, ProblemDetails> {
    let mut mac = blake3::Hasher::new_keyed(key);
    mac.update(hdr.org_id.as_bytes());
    mac.update(b"\0");
    mac.update(hdr.subject_id.as_bytes());
    mac.update(&hdr.block_seq.to_le_bytes());
    mac.update(&hdr.key_epoch.to_le_bytes());
    mac.update(nonce);
    mac.update(ciphertext);
    if !ct_eq(mac.finalize().as_bytes(), tag) {
        return Err(forbidden("Invalid chat block key or tag"));
    }
    let mut plaintext = Vec::with_capacity(ciphertext.len());
    let mut counter: u64 = 0;
    for chunk in ciphertext.chunks(32) {
        let mut hasher = blake3::Hasher::new_keyed(key);
        hasher.update(nonce);
        hasher.update(&counter.to_le_bytes());
        let pad = hasher.finalize();
        for (c, k) in chunk.iter().zip(pad.as_bytes().iter()) {
            plaintext.push(c ^ k);
        }
        counter = counter.wrapping_add(1);
    }
    String::from_utf8(plaintext).map_err(|_| forbidden("Invalid UTF-8 in chat block"))
}

fn verify_active_device(
    conn: &rusqlite::Connection,
    org_id: &str,
    subject_id: &str,
    device_id: &str,
    key_epoch: i64,
    key: &[u8; 32],
) -> Result<(), ProblemDetails> {
    let row: Option<(i64, Vec<u8>, i64)> = conn
        .query_row(
            "SELECT key_epoch, key_hash, revoked FROM chat_channel_device
             WHERE org_id=?1 AND subject_id=?2 AND device_id=?3",
            (org_id, subject_id, device_id),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((stored_epoch, stored_hash, revoked)) = row else {
        return Err(forbidden("Device not authorized for private chat channel"));
    };
    if revoked != 0 || stored_epoch != key_epoch || !ct_eq(&stored_hash, &hash_key(key)) {
        return Err(forbidden("Device revoked or key epoch mismatch"));
    }
    Ok(())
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
        if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT IN ('_aifina_bootstrap','chat_surrogate','chat_channel_device','chat_channel_block'))",[],|r|r.get::<_,bool>(0)).map_err(unavailable)?{
            return Err(unavailable("mixed database"));
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_surrogate(
            conversation_id TEXT NOT NULL,placeholder TEXT NOT NULL,literal TEXT NOT NULL,
            PRIMARY KEY(conversation_id,placeholder)) STRICT;
            CREATE TABLE IF NOT EXISTS chat_channel_device(
            org_id TEXT NOT NULL,subject_id TEXT NOT NULL,device_id TEXT NOT NULL,
            key_epoch INTEGER NOT NULL,key_hash BLOB NOT NULL,revoked INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(org_id,subject_id,device_id)) STRICT;
            CREATE TABLE IF NOT EXISTS chat_channel_block(
            org_id TEXT NOT NULL,subject_id TEXT NOT NULL,block_seq INTEGER NOT NULL,
            key_epoch INTEGER NOT NULL,nonce BLOB NOT NULL,ciphertext BLOB NOT NULL,tag BLOB NOT NULL,
            PRIMARY KEY(org_id,subject_id,block_seq)) STRICT;",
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

    /// Register or authorize a device for a private `(org_id, subject_id)` chat channel.
    pub async fn register_device(
        &self,
        org_id: &str,
        subject_id: &str,
        device_id: &str,
        key_epoch: i64,
        key: &[u8; 32],
    ) -> Result<(), ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
        let kh = hash_key(key);
        tx.conn()
            .map_err(unavailable)?
            .execute(
                "INSERT INTO chat_channel_device(org_id,subject_id,device_id,key_epoch,key_hash,revoked)
                 VALUES(?1,?2,?3,?4,?5,0)
                 ON CONFLICT(org_id,subject_id,device_id)
                 DO UPDATE SET key_epoch=excluded.key_epoch,key_hash=excluded.key_hash,revoked=0",
                (org_id, subject_id, device_id, key_epoch, kh.as_slice()),
            )
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)
    }

    /// Revoke a device and rotate the active device to a new key epoch.
    pub async fn revoke_device_and_rotate(
        &self,
        org_id: &str,
        subject_id: &str,
        revoked_device_id: &str,
        active_device_id: &str,
        new_epoch: i64,
        new_key: &[u8; 32],
    ) -> Result<(), ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
        let db = tx.conn().map_err(unavailable)?;
        db.execute(
            "UPDATE chat_channel_device SET revoked=1
             WHERE org_id=?1 AND subject_id=?2 AND device_id=?3",
            (org_id, subject_id, revoked_device_id),
        )
        .map_err(unavailable)?;
        let kh = hash_key(new_key);
        db.execute(
            "UPDATE chat_channel_device SET key_epoch=?4, key_hash=?5
             WHERE org_id=?1 AND subject_id=?2 AND device_id=?3 AND revoked=0",
            (
                org_id,
                subject_id,
                active_device_id,
                new_epoch,
                kh.as_slice(),
            ),
        )
        .map_err(unavailable)?;
        tx.commit().map_err(unavailable)
    }

    /// Append an encrypted private chat block for `(org_id, subject_id)`.
    pub async fn append_private_block(
        &self,
        org_id: &str,
        subject_id: &str,
        device_id: &str,
        key_epoch: i64,
        key: &[u8; 32],
        plaintext: &str,
    ) -> Result<ChatBlockCursor, ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
        let db = tx.conn().map_err(unavailable)?;
        verify_active_device(db, org_id, subject_id, device_id, key_epoch, key)?;
        let next_seq: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(block_seq), 0) + 1 FROM chat_channel_block
                 WHERE org_id=?1 AND subject_id=?2",
                (org_id, subject_id),
                |r| r.get(0),
            )
            .map_err(unavailable)?;
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(unavailable)?;
        let hdr = BlockHeader {
            org_id,
            subject_id,
            block_seq: next_seq,
            key_epoch,
        };
        let (ct, tag) = seal_block(&hdr, key, &nonce, plaintext.as_bytes());
        db.execute(
            "INSERT INTO chat_channel_block(org_id,subject_id,block_seq,key_epoch,nonce,ciphertext,tag)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            (org_id, subject_id, next_seq, key_epoch, nonce.as_slice(), ct.as_slice(), tag.as_slice()),
        )
        .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        Ok(ChatBlockCursor {
            block_seq: next_seq,
            key_epoch,
        })
    }

    /// Read private chat blocks after `after` for `(org_id, subject_id)`.
    pub async fn read_private_blocks(
        &self,
        org_id: &str,
        subject_id: &str,
        device_id: &str,
        key_epoch: i64,
        key: &[u8; 32],
        after: Option<&ChatBlockCursor>,
    ) -> Result<Vec<PrivateChatMessage>, ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
        let db = tx.conn().map_err(unavailable)?;
        verify_active_device(db, org_id, subject_id, device_id, key_epoch, key)?;
        let min_seq = after.map_or(0, |c| c.block_seq);
        let rows: Vec<EncryptedBlockRow> = db
            .prepare(
                "SELECT block_seq, key_epoch, nonce, ciphertext, tag FROM chat_channel_block
                 WHERE org_id=?1 AND subject_id=?2 AND block_seq>?3 ORDER BY block_seq ASC",
            )
            .map_err(unavailable)?
            .query_map((org_id, subject_id, min_seq), |r| {
                Ok(EncryptedBlockRow {
                    block_seq: r.get(0)?,
                    row_epoch: r.get(1)?,
                    nonce: r.get(2)?,
                    ciphertext: r.get(3)?,
                    tag: r.get(4)?,
                })
            })
            .map_err(unavailable)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if row.row_epoch != key_epoch {
                return Err(forbidden("Block requires rotated key epoch"));
            }
            let nonce: [u8; 24] = row
                .nonce
                .try_into()
                .map_err(|_| forbidden("Corrupt chat block nonce"))?;
            let hdr = BlockHeader {
                org_id,
                subject_id,
                block_seq: row.block_seq,
                key_epoch: row.row_epoch,
            };
            let plaintext = open_block(&hdr, key, &nonce, &row.ciphertext, &row.tag)?;
            out.push(PrivateChatMessage {
                block_seq: row.block_seq,
                key_epoch: row.row_epoch,
                plaintext,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_vault_host(dir: &tempfile::TempDir) -> (SqliteLifecycleHost, Zeroizing<[u8; 32]>) {
        let key = Zeroizing::new([0x42u8; 32]);
        let host = SqliteLifecycleHost::open(
            dir.path().join("app.sqlite"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
        .unwrap_or_else(|e| panic!("open host: {e}"));
        (host, key)
    }

    #[tokio::test]
    async fn two_users_same_org_only_see_own_messages() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let (host, key) = temp_vault_host(&dir);
        let vault = DesktopChatVault::open_file(&host, &key)
            .await
            .unwrap_or_else(|e| panic!("open vault: {e}"));
        let key_a = [0x11u8; 32];
        let key_b = [0x22u8; 32];
        vault
            .register_device("org_1", "usr_a", "dev_a1", 1, &key_a)
            .await
            .unwrap_or_else(|e| panic!("reg a: {e}"));
        vault
            .register_device("org_1", "usr_b", "dev_b1", 1, &key_b)
            .await
            .unwrap_or_else(|e| panic!("reg b: {e}"));
        vault
            .append_private_block("org_1", "usr_a", "dev_a1", 1, &key_a, "alice secret")
            .await
            .unwrap_or_else(|e| panic!("append a: {e}"));
        vault
            .append_private_block("org_1", "usr_b", "dev_b1", 1, &key_b, "bob secret")
            .await
            .unwrap_or_else(|e| panic!("append b: {e}"));

        let a_msgs = vault
            .read_private_blocks("org_1", "usr_a", "dev_a1", 1, &key_a, None)
            .await
            .unwrap_or_else(|e| panic!("read a: {e}"));
        assert_eq!(a_msgs.len(), 1);
        assert_eq!(a_msgs[0].plaintext, "alice secret");

        let b_msgs = vault
            .read_private_blocks("org_1", "usr_b", "dev_b1", 1, &key_b, None)
            .await
            .unwrap_or_else(|e| panic!("read b: {e}"));
        assert_eq!(b_msgs.len(), 1);
        assert_eq!(b_msgs[0].plaintext, "bob secret");

        let cross = vault
            .read_private_blocks("org_1", "usr_a", "dev_b1", 1, &key_b, None)
            .await;
        assert_eq!(cross.err().map(|e| e.status), Some(403));
    }

    #[tokio::test]
    async fn revoked_device_old_cursor_and_key_cannot_read_new_block() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let (host, key) = temp_vault_host(&dir);
        let vault = DesktopChatVault::open_file(&host, &key)
            .await
            .unwrap_or_else(|e| panic!("open vault: {e}"));
        let old_key = [0x33u8; 32];
        let new_key = [0x44u8; 32];
        vault
            .register_device("org_1", "usr_a", "dev_old", 1, &old_key)
            .await
            .unwrap_or_else(|e| panic!("reg old: {e}"));
        vault
            .register_device("org_1", "usr_a", "dev_new", 1, &old_key)
            .await
            .unwrap_or_else(|e| panic!("reg new: {e}"));

        let old_cursor = vault
            .append_private_block("org_1", "usr_a", "dev_old", 1, &old_key, "before revoke")
            .await
            .unwrap_or_else(|e| panic!("append before: {e}"));

        vault
            .revoke_device_and_rotate("org_1", "usr_a", "dev_old", "dev_new", 2, &new_key)
            .await
            .unwrap_or_else(|e| panic!("rotate: {e}"));

        vault
            .append_private_block("org_1", "usr_a", "dev_new", 2, &new_key, "after revoke")
            .await
            .unwrap_or_else(|e| panic!("append after: {e}"));

        let denied_revoked = vault
            .read_private_blocks("org_1", "usr_a", "dev_old", 1, &old_key, Some(&old_cursor))
            .await;
        assert_eq!(denied_revoked.err().map(|e| e.status), Some(403));

        let denied_old_key = vault
            .read_private_blocks("org_1", "usr_a", "dev_new", 1, &old_key, Some(&old_cursor))
            .await;
        assert_eq!(denied_old_key.err().map(|e| e.status), Some(403));

        let allowed = vault
            .read_private_blocks("org_1", "usr_a", "dev_new", 2, &new_key, Some(&old_cursor))
            .await
            .unwrap_or_else(|e| panic!("read new: {e}"));
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].plaintext, "after revoke");
        assert_eq!(allowed[0].key_epoch, 2);
    }

    #[test]
    fn ai_chat_tables_are_excluded_from_shared_sync_channel() {
        for spec in aifina_schema_gen::ai_chat_tables() {
            assert_eq!(
                spec.sync_class,
                aifina_schema_gen::SyncClass::ClassDLocalDerived
            );
        }
    }
}
