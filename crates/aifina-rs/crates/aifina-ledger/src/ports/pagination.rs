//! Bounded keyset pagination for ledger read views.

use std::num::NonZeroU32;

use aifina_core::{BusinessDate, PrefixedUlid};
use serde::{Deserialize, Serialize};

/// Largest page a caller may request from a settlement list.
pub const MAX_PAGE_SIZE: u32 = 1_000;

/// Validated page size (`1..=MAX_PAGE_SIZE`) of a keyset-paginated settlement list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct PageSize(NonZeroU32);

impl PageSize {
    /// Rows to fetch: one more than the page, so the caller can tell whether another page exists.
    #[must_use]
    pub fn fetch_limit(self) -> i64 {
        i64::from(self.0.get()) + 1
    }
}

impl TryFrom<u32> for PageSize {
    type Error = String;
    fn try_from(n: u32) -> Result<Self, String> {
        NonZeroU32::new(n)
            .filter(|n| n.get() <= MAX_PAGE_SIZE)
            .map(Self)
            .ok_or_else(|| format!("pageSize must be 1..={MAX_PAGE_SIZE}"))
    }
}

impl From<PageSize> for u32 {
    fn from(p: PageSize) -> Self {
        p.0.get()
    }
}

/// Drops the look-ahead row of a `fetch_limit` read and returns the cursor of the last kept row,
/// or `None` on the final page (and always when no page size was requested).
pub fn trim_page<T, C: Into<String>>(
    rows: &mut Vec<T>,
    size: Option<PageSize>,
    cursor_of: impl FnOnce(&T) -> C,
) -> Option<String> {
    page_boundary(rows, size).map(|last| cursor_of(last).into())
}

/// Trims a keyset read and returns the last retained row only when another page exists.
pub fn page_boundary<T>(rows: &mut Vec<T>, size: Option<PageSize>) -> Option<&T> {
    let size = usize::try_from(u32::from(size?)).ok()?;
    if rows.len() <= size {
        return None;
    }
    rows.truncate(size);
    rows.last()
}

fn split_cursor(raw: &str) -> Result<(&str, &str), String> {
    raw.split_once('|')
        .ok_or_else(|| "malformed cursor".to_owned())
}

/// Keyset position in `fin.open_items` (`economic_date`, `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct OpenItemCursor {
    economic_date: BusinessDate,
    id: PrefixedUlid,
}

impl OpenItemCursor {
    /// Position of an already returned row.
    #[must_use]
    pub const fn new(economic_date: BusinessDate, id: PrefixedUlid) -> Self {
        Self { economic_date, id }
    }
    /// Date half of the key, `YYYY-MM-DD`.
    #[must_use]
    pub fn economic_date(&self) -> String {
        self.economic_date.to_string()
    }
    /// Identifier half of the key.
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_str()
    }
    /// Key that sorts before every row: the first page starts here.
    pub const START: (&'static str, &'static str) = ("", "");
}

impl From<OpenItemCursor> for String {
    fn from(c: OpenItemCursor) -> Self {
        format!("{}|{}", c.economic_date, c.id)
    }
}

impl TryFrom<String> for OpenItemCursor {
    type Error = String;
    fn try_from(raw: String) -> Result<Self, String> {
        let (date, id) = split_cursor(&raw)?;
        Ok(Self {
            economic_date: BusinessDate::parse(date).map_err(|e| e.to_string())?,
            id: PrefixedUlid::parse(id).map_err(|e| e.to_string())?,
        })
    }
}

/// Keyset position in the batch-ordered lists (`created_at`, `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CreatedCursor {
    created_at_ms: i64,
    id: PrefixedUlid,
}

impl CreatedCursor {
    /// Position of an already returned row.
    #[must_use]
    pub const fn new(created_at_ms: i64, id: PrefixedUlid) -> Self {
        Self { created_at_ms, id }
    }
    /// Creation time half of the key, Unix ms.
    #[must_use]
    pub const fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }
    /// Identifier half of the key.
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_str()
    }
    /// Key that sorts before every row: the first page starts here.
    pub const START: (i64, &'static str) = (i64::MIN, "");
}

impl From<CreatedCursor> for String {
    fn from(c: CreatedCursor) -> Self {
        format!("{}|{}", c.created_at_ms, c.id)
    }
}

impl TryFrom<String> for CreatedCursor {
    type Error = String;
    fn try_from(raw: String) -> Result<Self, String> {
        let (ms, id) = split_cursor(&raw)?;
        Ok(Self {
            created_at_ms: ms.parse().map_err(|_| "malformed cursor".to_owned())?,
            id: PrefixedUlid::parse(id).map_err(|e| e.to_string())?,
        })
    }
}

/// Keyset position in `fin.settlement_balances` (account code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountCursor(String);

impl AccountCursor {
    /// Position of an already returned row.
    #[must_use]
    pub fn new(account_code: &str) -> Self {
        Self(account_code.to_owned())
    }
    /// Account code of the last returned row.
    #[must_use]
    pub fn account_code(&self) -> &str {
        &self.0
    }
    /// Key that sorts before every account code: the first page starts here.
    pub const START: &'static str = "";
}

impl From<AccountCursor> for String {
    fn from(c: AccountCursor) -> Self {
        c.0
    }
}

impl TryFrom<String> for AccountCursor {
    type Error = String;
    fn try_from(raw: String) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > 64 {
            return Err("malformed cursor".to_owned());
        }
        Ok(Self(raw))
    }
}

#[cfg(test)]
mod paging_tests {
    use super::*;

    #[test]
    fn page_size_is_bounded() {
        assert!(PageSize::try_from(0).is_err());
        assert!(PageSize::try_from(MAX_PAGE_SIZE + 1).is_err());
        assert_eq!(PageSize::try_from(50).map(PageSize::fetch_limit), Ok(51));
    }

    #[test]
    fn cursors_round_trip_and_reject_garbage() {
        let id = "oit_01J0000000000000000000000A";
        let raw = format!("2026-03-04|{id}");
        let c = OpenItemCursor::try_from(raw.clone()).map_err(|e| e.to_string());
        assert_eq!(c.clone().map(String::from), Ok(raw));
        assert_eq!(c.map(|c| c.economic_date()), Ok("2026-03-04".to_owned()));
        assert!(OpenItemCursor::try_from("2026-13-40|x".to_owned()).is_err());
        assert!(CreatedCursor::try_from(format!("17|{id}")).is_ok());
        assert!(CreatedCursor::try_from(format!("x|{id}")).is_err());
        assert!(AccountCursor::try_from(String::new()).is_err());
    }

    #[test]
    fn trim_page_keeps_size_and_returns_last_kept_cursor() {
        let size = PageSize::try_from(2).ok();
        let mut rows = vec![1, 2, 3];
        assert_eq!(
            trim_page(&mut rows, size, |r| r.to_string()),
            Some("2".to_owned())
        );
        assert_eq!(rows, [1, 2]);
        let mut last = vec![1, 2];
        assert_eq!(trim_page(&mut last, size, |r| r.to_string()), None);
        let mut unpaged = vec![1, 2, 3];
        assert_eq!(trim_page(&mut unpaged, None, |r| r.to_string()), None);
        assert_eq!(unpaged.len(), 3);
    }
}
