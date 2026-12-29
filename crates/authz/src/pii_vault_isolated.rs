//! Conversation-scoped reverse mapping delegating token restoration to
//! [`erp_sdk_authz::pii_vault_isolated::unscrub_with_placeholder`].
use crate::PiiScrubber;
use aifina_core::{PrefixedUlid, ProblemDetails};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub use erp_sdk_authz::pii_vault_isolated::Surrogates;

const RU_REDACTED: &str = "[скрыто]";

/// Restore a buffered reply in one pass. Unknown tokens never reach another dictionary.
pub fn unscrub(answer: &str, entries: Option<&Surrogates>) -> String {
    erp_sdk_authz::pii_vault_isolated::unscrub_with_placeholder(answer, entries, RU_REDACTED)
}

/// Server-side ephemeral vault. No persistent or chat database handle.
#[derive(Default)]
pub struct EphemeralVault {
    conversations: BTreeMap<String, (Instant, Surrogates)>,
}

impl EphemeralVault {
    /// Discard expired conversations before every access and on the host's expiry sweep.
    pub fn purge(&mut self, now: Instant) {
        self.conversations.retain(|_, (created, _)| {
            now.saturating_duration_since(*created) < Duration::from_secs(900)
        });
    }

    /// Save a scrubber snapshot without rebinding a previously issued placeholder.
    pub fn save(
        &mut self,
        conversation: &PrefixedUlid,
        scrubber: &PiiScrubber,
        now: Instant,
    ) -> Result<(), ProblemDetails> {
        self.purge(now);
        let (_, entries) = self
            .conversations
            .entry(conversation.to_string())
            .or_insert_with(|| (now, BTreeMap::new()));
        if scrubber
            .surrogates()
            .any(|(token, value)| entries.get(token).is_some_and(|v| v != value))
        {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "Placeholder already bound",
            )
            .with_status(409));
        }
        entries.extend(
            scrubber
                .surrogates()
                .map(|(k, v)| (k.to_owned(), v.to_owned())),
        );
        Ok(())
    }

    /// Resolve only in this conversation after the full reply has arrived.
    pub fn restore(&mut self, conversation: &PrefixedUlid, answer: &str, now: Instant) -> String {
        self.purge(now);
        unscrub(
            answer,
            self.conversations
                .get(conversation.as_str())
                .map(|(_, m)| m),
        )
    }
}
