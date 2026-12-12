//! Canonical byte budgets and authenticated, UTF-16-ordered keyset pages.
use aifina_core::{JcsError, canonicalize_jcs_bytes};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::Sha256;
use thiserror::Error;

/// Maximum JCS bytes per tools/list result, including continuation metadata.
pub const PAGE_BYTES: usize = 786_432;

/// Byte limits applied after RFC 8785 serialization.
#[derive(Clone, Copy)]
pub enum JcsBudget {
    /// Tool arguments (256 KiB).
    Arguments,
    /// Inline result (1 MiB).
    Result,
    /// Agent event (2 MiB).
    Event,
}

impl JcsBudget {
    /// Encode once for both the size decision and the downstream consumer.
    pub fn encode(self, value: &impl Serialize) -> Result<Vec<u8>, PageError> {
        let limit = match self {
            Self::Arguments => 262_144,
            Self::Result => 1_048_576,
            Self::Event => 2_097_152,
        };
        let bytes = canonicalize_jcs_bytes(value)?;
        if bytes.len() > limit {
            return Err(PageError::TooLarge(limit));
        }
        Ok(bytes)
    }
}

/// A page is atomic. An item too large to fit produces an error before a cursor can skip it.
#[derive(Debug, Error)]
pub enum PageError {
    /// Canonical encoding failed.
    #[error(transparent)]
    Jcs(#[from] JcsError),
    /// Canonical representation exceeds the applicable byte ceiling.
    #[error("MCP payload exceeds {0} canonical bytes")]
    TooLarge(usize),
    /// Malformed, stale, or incorrectly authenticated continuation.
    #[error("invalid MCP cursor")]
    InvalidCursor,
    /// Keys must uniquely identify entries across the collection.
    #[error("duplicate MCP page key")]
    DuplicateKey,
}

/// MCP result, with the authenticated last visible name as its continuation.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPage<'a, T> {
    /// Tools in RFC 8785 property-name order.
    pub tools: Vec<&'a T>,
    /// Present only if more tools follow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// The caller supplies a server secret and the authenticated disclosure scope.
pub struct SafePageBuilder(Hmac<Sha256>);

impl SafePageBuilder {
    /// Bind continuation to the authenticated session, catalog watermark and selection.
    pub fn for_listing(
        key: &[u8; 32],
        ctx: &aifina_core::TenantCtx,
        snapshot: &aifina_authz::SubjectSnapshot,
        sibling: bool,
        intent: &str,
    ) -> Result<Self, PageError> {
        let scope = canonicalize_jcs_bytes(&(
            &ctx.tenant_id,
            &ctx.org_id,
            &ctx.session_id,
            &snapshot.catalog_merkle_root,
            sibling,
            intent,
        ))?;
        Self::new(key, &scope)
    }

    /// Domain-separate the MAC by purpose and length-delimited context.
    pub fn new(key: &[u8; 32], scope: &[u8]) -> Result<Self, PageError> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| PageError::InvalidCursor)?;
        mac.update(b"aifina.mcp.tools/list.v1\0");
        mac.update(&(scope.len() as u64).to_be_bytes());
        mac.update(scope);
        Ok(Self(mac))
    }

    fn cursor(&self, last: &str) -> String {
        let mut mac = self.0.clone();
        mac.update(last.as_bytes());
        format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(last),
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        )
    }

    fn decode(&self, token: &str) -> Result<String, PageError> {
        let (name, tag) = token.split_once('.').ok_or(PageError::InvalidCursor)?;
        let name = URL_SAFE_NO_PAD
            .decode(name)
            .map_err(|_| PageError::InvalidCursor)?;
        let tag = URL_SAFE_NO_PAD
            .decode(tag)
            .map_err(|_| PageError::InvalidCursor)?;
        let mut mac = self.0.clone();
        mac.update(&name);
        mac.verify_slice(&tag)
            .map_err(|_| PageError::InvalidCursor)?;
        String::from_utf8(name).map_err(|_| PageError::InvalidCursor)
    }

    /// Build the longest fitting prefix in one pass over the remaining descriptors.
    pub fn build<'a, T: Serialize>(
        &self,
        items: &'a [T],
        name: impl Fn(&T) -> &str,
        cursor: Option<&str>,
    ) -> Result<ToolPage<'a, T>, PageError> {
        let mut ordered: Vec<_> = items.iter().collect();
        ordered.sort_unstable_by(|a, b| name(a).encode_utf16().cmp(name(b).encode_utf16()));
        if ordered.windows(2).any(|ab| name(ab[0]) == name(ab[1])) {
            return Err(PageError::DuplicateKey);
        }
        let start = if let Some(token) = cursor {
            let last = self.decode(token)?;
            ordered
                .binary_search_by(|t| name(t).encode_utf16().cmp(last.encode_utf16()))
                .map_err(|_| PageError::InvalidCursor)?
                + 1
        } else {
            0
        };
        let mut page = ToolPage {
            tools: Vec::new(),
            next_cursor: None,
        };
        let remaining = &ordered[start..];
        let mut size = canonicalize_jcs_bytes(&page)?.len();
        let mut count = 0;
        for (i, &item) in remaining.iter().enumerate() {
            size += usize::from(i != 0) + canonicalize_jcs_bytes(item)?.len();
            if size > PAGE_BYTES {
                break;
            }
            let next = (i + 1 < remaining.len()).then(|| self.cursor(name(item)));
            // A shorter subsequent key (or a final page without a cursor) can still fit.
            let extra = next
                .as_ref()
                .map_or(0, |s| r#","nextCursor":"""#.len() + s.len());
            if size + extra <= PAGE_BYTES {
                count = i + 1;
                page.next_cursor = next;
            }
        }
        if count == 0 && !remaining.is_empty() {
            return Err(PageError::TooLarge(PAGE_BYTES));
        }
        page.tools.extend_from_slice(&remaining[..count]);
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keyset_pages_fit_with_cursor_and_resume_once() {
        let builder = SafePageBuilder::new(&[8; 32], b"scope").unwrap();
        let text = "é".repeat(150_000);
        let entries = [("c", &text), ("a", &text), ("b", &text)];
        let page = builder.build(&entries, |e| e.0, None).unwrap();
        assert_eq!(page.tools, [&entries[1], &entries[2]]);
        assert!(canonicalize_jcs_bytes(&page).unwrap().len() <= PAGE_BYTES);
        let token = page.next_cursor.as_deref().unwrap();
        assert_eq!(
            Some(token),
            builder
                .build(&entries, |e| e.0, None)
                .unwrap()
                .next_cursor
                .as_deref()
        );
        let next = builder.build(&entries, |e| e.0, Some(token)).unwrap();
        assert_eq!(next.tools, [&entries[0]]);
        assert!(next.next_cursor.is_none());
        let other_scope = SafePageBuilder::new(&[8; 32], b"other").unwrap();
        assert!(matches!(
            other_scope.build(&entries, |e| e.0, Some(token)),
            Err(PageError::InvalidCursor)
        ));
        let forged = format!("A{token}");
        assert!(builder.build(&entries, |e| e.0, Some(&forged)).is_err());

        let oversized = [("huge", "a".repeat(PAGE_BYTES))];
        assert!(matches!(
            builder.build(&oversized, |e| e.0, None),
            Err(PageError::TooLarge(PAGE_BYTES))
        ));
    }

    #[test]
    fn canonical_byte_limits_include_json_quotes() {
        for (budget, limit) in [
            (JcsBudget::Arguments, 262_144),
            (JcsBudget::Result, 1_048_576),
            (JcsBudget::Event, 2_097_152),
        ] {
            let at_limit = "é".repeat((limit - 2) / 2);
            assert_eq!(budget.encode(&at_limit).unwrap().len(), limit);
            assert!(
                matches!(budget.encode(&json!([at_limit])), Err(PageError::TooLarge(n)) if n == limit)
            );
        }
    }
}
