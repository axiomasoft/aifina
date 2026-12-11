//! Versioned, URL-safe HMAC-SHA256 tokens over canonical report-cell selections.
use crate::{
    reports::ReportLine,
    security::sealed_contour_projector::{Contribution, PartialPolicy, project},
};
use aifina_core::{
    AccountId, ActorId, CurrencyCode, DateRange, OrgId, PrefixedUlid, canonicalize_jcs_bytes,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeSet;

const PREFIX: &str = "aifina://drilldown/v1?payload=";
const INVALID: &str = "ERR_DRILLDOWN_TOKEN";
const SCOPE: &str = "ERR_DRILLDOWN_SCOPE";

/// Independently authorized scope at issue and redemption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DrilldownScope {
    /// Current organization.
    pub org: OrgId,
    /// Actor whose visible detail produced the cell.
    pub actor: ActorId,
    /// Book of the journal lines.
    pub book: BookScope,
    /// Selected account.
    pub account: AccountId,
    /// Functional currency of the selected cell.
    pub currency: CurrencyCode,
    /// Inclusive period of the selected cell.
    pub period: DateRange,
}

impl DrilldownScope {
    fn admits(&self, row: &ReportLine, horizon: u64) -> bool {
        row.org == self.org
            && row.book == self.book
            && row.account == self.account
            && row.bu.currency == self.currency
            && row.kind != AccountKind::OffBalanceBridge
            && (1..=horizon).contains(&row.committed_seq)
            && (self.period.start()..=self.period.end()).contains(&row.occurred_on)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Payload {
    scope: DrilldownScope,
    // Preserve the full sequence range in RFC 8785.
    pinned_watermark: String,
    line_ids: BTreeSet<PrefixedUlid>,
}

/// Verified cell membership. Only successful signature verification constructs this type.
pub struct DrilldownToken {
    payload: Payload,
    horizon: u64,
}

impl DrilldownToken {
    /// Committed prefix authenticated by the signature.
    pub fn pinned_watermark(&self) -> u64 {
        self.horizon
    }

    /// Issue only from contributing detail within the selected snapshot.
    /// Each visibility flag is supplied by the authorized query adapter.
    pub fn issue(
        scope: DrilldownScope,
        pinned_watermark: u64,
        rows: &[(&ReportLine, bool)],
        key: &[u8; 32],
    ) -> Result<String, &'static str> {
        let mut line_ids = BTreeSet::new();
        let mut contributors = Vec::with_capacity(rows.len());
        for &(row, visible) in rows {
            if !scope.admits(row, pinned_watermark) || !line_ids.insert(row.line_id.clone()) {
                return Err(SCOPE);
            }
            contributors.push(Contribution {
                org: row.org.clone(),
                contributor: row.line_id.clone(),
                amount: row.bu,
                visible,
            });
        }
        project(
            &scope.org,
            scope.currency,
            PartialPolicy::RejectOnPartial,
            &contributors,
        )
        .map_err(|_| SCOPE)?;
        if scope.period.start() > scope.period.end() {
            return Err(SCOPE);
        }
        let token = Payload {
            scope,
            pinned_watermark: pinned_watermark.to_string(),
            line_ids,
        };
        let payload = canonicalize_jcs_bytes(&token).map_err(|_| INVALID)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| INVALID)?;
        mac.update(&payload);
        Ok(format!(
            "{PREFIX}{}&sig={}",
            BASE64.encode(&payload),
            BASE64.encode(mac.finalize().into_bytes())
        ))
    }

    /// Authenticate original bytes before parsing, and check the caller's current scope.
    pub fn verify(
        uri: &str,
        expected: &DrilldownScope,
        key: &[u8; 32],
    ) -> Result<Self, &'static str> {
        let (payload, signature) = uri
            .strip_prefix(PREFIX)
            .and_then(|p| p.split_once("&sig="))
            .ok_or(INVALID)?;
        let payload = BASE64.decode(payload).map_err(|_| INVALID)?;
        let signature = BASE64.decode(signature).map_err(|_| INVALID)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| INVALID)?;
        mac.update(&payload);
        mac.verify_slice(&signature).map_err(|_| INVALID)?;
        let token: Payload = serde_json::from_slice(&payload).map_err(|_| INVALID)?;
        if canonicalize_jcs_bytes(&token).map_err(|_| INVALID)? != payload {
            return Err(INVALID);
        }
        if &token.scope != expected {
            return Err(SCOPE);
        }
        let horizon = token.pinned_watermark.parse::<u64>().map_err(|_| INVALID)?;
        Ok(Self {
            payload: token,
            horizon,
        })
    }

    /// Intersect signed cell membership with rows authorized by the current
    /// SemanticQuery read. Newly committed lines cannot enter the result.
    pub fn contributing_rows<'a>(&self, visible_rows: &'a [ReportLine]) -> Vec<&'a ReportLine> {
        visible_rows
            .iter()
            .filter(|row| {
                self.payload.scope.admits(row, self.horizon)
                    && self.payload.line_ids.contains(&row.line_id)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reports::tests::line;
    use aifina_core::Money;
    use aifina_ledger::domain::coa::LegSide;

    #[test]
    fn report_smoke_drilldown_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let amount = Money::new(80, CurrencyCode::USD)?;
        let first = line(1, 1, LegSide::Debit, amount)?;
        let omitted = line(2, 1, LegSide::Debit, amount)?;
        let later = ReportLine {
            committed_seq: u64::MAX,
            ..first.clone()
        };
        let scope = DrilldownScope {
            org: first.org.clone(),
            actor: ActorId::from_parts(0, 0, 1),
            book: first.book,
            account: first.account.clone(),
            currency: amount.currency,
            period: DateRange::new(first.occurred_on, first.occurred_on)?,
        };
        let key = [73; 32];
        let horizon = u64::MAX - 1;
        assert!(DrilldownToken::issue(scope.clone(), horizon, &[(&first, false)], &key).is_err());
        let uri = DrilldownToken::issue(scope.clone(), horizon, &[(&first, true)], &key)?;
        let token = DrilldownToken::verify(&uri, &scope, &key)?;
        let id = first.line_id.clone();
        let rows = [later, omitted, first];
        let selected = token.contributing_rows(&rows);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].line_id, id);
        assert_eq!(selected[0].committed_seq, 1);
        assert!(token.contributing_rows(&rows[..2]).is_empty());
        let other_actor = DrilldownScope {
            actor: ActorId::from_parts(0, 0, 2),
            ..scope.clone()
        };
        assert!(DrilldownToken::verify(&uri, &other_actor, &key).is_err());
        let (payload, sig) = uri.split_once("&sig=").ok_or(INVALID)?;
        let mut forged = BASE64.decode(sig)?;
        forged[0] ^= 1;
        assert!(
            DrilldownToken::verify(
                &format!("{payload}&sig={}", BASE64.encode(forged)),
                &scope,
                &key
            )
            .is_err()
        );
        Ok(())
    }
}
