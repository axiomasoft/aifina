use super::*;
use aifina_bridges::finbridge::Reconciliation;
use aifina_core::{CurrencyCode, WireMoney};

/// Economic identity for v1, or exact byte fingerprint for an opaque schema.
#[derive(Clone, Copy)]
pub enum QuarantineIdentity<'a> {
    /// Verified v1 ref and economic content digest.
    Economic(&'a str, &'a str),
    /// Fingerprint the exact record bytes without assigning v1 economics.
    Opaque,
}
/// A single quarantine opening. Repeat deliveries retain their own independent proofs.
pub struct Quarantine<'a> {
    /// Subscription ID.
    pub stream: &'a str,
    /// Original position.
    pub cursor: i64,
    /// Classified hash.
    pub identity: QuarantineIdentity<'a>,
    /// Exact canonical record.
    pub envelope: &'a str,
    /// Signature and transport membership.
    pub proof: &'a str,
    /// Reason code.
    pub reason: &'a str,
    /// Known currency, AR and cash adjustments and their evidence, absent for opaque economics.
    pub adjustments: Option<(CurrencyCode, i64, i64, &'a str)>,
    /// Opening time and local effect version.
    pub opened_ms: i64,
    /// Effects watermark when opened.
    pub version: i64,
}
impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Persist the original opening once. The caller links every repeat through record_delivery.
    pub async fn open_quarantine(&mut self, q: &Quarantine<'_>) -> Result<String> {
        let opaque_hash;
        let (reference, economic, raw) = match q.identity {
            QuarantineIdentity::Economic(r, h) => {
                let p = self.args([id()?.into(), q.stream.into(), r.into(), h.into()]);
                self.db
                    .execute(
                        include_str!("../../../sql/finbridge/ensure_economic_identity.sql"),
                        p,
                    )
                    .await?;
                (r, h, "")
            }
            QuarantineIdentity::Opaque => {
                use sha2::{Digest, Sha256};
                if q.adjustments.is_some() {
                    return Err(invalid(
                        "opaque schema has no verified economic adjustments",
                    ));
                }
                opaque_hash = hex::encode(Sha256::digest(q.envelope.as_bytes()));
                ("", "", opaque_hash.as_str())
            }
        };
        let (currency, ar, cash, basis) = q
            .adjustments
            .as_ref()
            .map(|(c, a, b, s)| (c.as_str(), a.to_string(), b.to_string(), *s))
            .unwrap_or_default();
        let key = id()?;
        let p = self.args([
            key.as_str().into(),
            q.stream.into(),
            q.cursor.into(),
            reference.into(),
            economic.into(),
            raw.into(),
            q.envelope.into(),
            q.proof.into(),
            q.reason.into(),
            currency.into(),
            ar.into(),
            cash.into(),
            basis.into(),
            q.opened_ms.into(),
            q.version.into(),
        ]);
        let inserted = self
            .db
            .execute(
                include_str!("../../../sql/finbridge/open_quarantine.sql"),
                p,
            )
            .await?;
        if inserted == 1 {
            return Ok(key);
        }
        self.rows(
            include_str!("../../../sql/finbridge/existing_quarantine.sql"),
            [q.stream.into(), reference.into(), economic.into()],
        )
        .await?
        .pop()
        .and_then(|mut r| r.remove("id"))
        .ok_or_else(|| invalid("missing active quarantine in subscription"))
    }
    /// Read all original deliveries for this opening in subscription order, including closed history.
    pub async fn opening_deliveries(&mut self, stream: &str, key: &str) -> Result<Vec<Row>> {
        self.rows(
            include_str!("../../../sql/finbridge/opening_deliveries.sql"),
            [stream.into(), key.into()],
        )
        .await
    }
    /// Close an opening without overwriting its original cutoff, evidence or adjustments.
    pub async fn resolve_quarantine(
        &mut self,
        stream: &str,
        key: &str,
        cursor: i64,
        version: i64,
        at_ms: i64,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/resolve_quarantine.sql"),
            [
                key.into(),
                cursor.into(),
                version.into(),
                at_ms.into(),
                stream.into(),
            ],
        )
        .await
    }
    /// Quarantine evidence as of an inclusive cursor and local effects version.
    pub async fn open_at(&mut self, stream: &str, cursor: i64, version: i64) -> Result<Vec<Row>> {
        self.rows(
            include_str!("../../../sql/finbridge/open_at.sql"),
            [stream.into(), cursor.into(), version.into()],
        )
        .await
    }
    /// Append the signed checkpoint, its aggregate inputs and both verified identities.
    pub async fn record_reconciliation(
        &mut self,
        stream: &str,
        version: i64,
        result: &Reconciliation,
        exposure: WireMoney,
        signed_checkpoint: &str,
        checked_ms: i64,
    ) -> Result<()> {
        self.insert_reconciliation(
            stream,
            version,
            result,
            exposure,
            signed_checkpoint,
            checked_ms,
        )
        .await
        .map(|_| ())
    }
    /// Append the signed checkpoint, its aggregate inputs and both verified identities.
    pub(super) async fn insert_reconciliation(
        &mut self,
        stream: &str,
        version: i64,
        result: &Reconciliation,
        exposure: WireMoney,
        signed_checkpoint: &str,
        checked_ms: i64,
    ) -> Result<String> {
        let c = &result.checkpoint;
        if c.scope != self.scope {
            return Err(invalid("checkpoint scope mismatch"));
        }
        let currency = c.open_ar.currency;
        let key = id()?;
        self.write(
            include_str!("../../../sql/finbridge/record_reconciliation.sql"),
            [
                key.as_str().into(),
                stream.into(),
                c.cursor.into(),
                version.into(),
                currency.as_str().into(),
                signed_checkpoint.into(),
                exposure.minor_in(currency).map_err(invalid)?.into(),
                c.open_ar.minor.into(),
                result.gl_ar.into(),
                result.net_fx.into(),
                result.quarantine_ar.into(),
                result.delta_6201.into(),
                c.unapplied_cash.minor_in(currency).map_err(invalid)?.into(),
                result.gl_cash.into(),
                result.quarantine_cash.into(),
                result.delta_6202.into(),
                Param::Bool(!result.drift_detected()),
                checked_ms.into(),
            ],
        )
        .await?;
        Ok(key)
    }
    /// Retrieve historical signed evidence and reconciliation inputs at an exact version.
    pub async fn reconciliation(
        &mut self,
        stream: &str,
        currency: CurrencyCode,
        cursor: i64,
        version: i64,
    ) -> Result<Option<Row>> {
        Ok(self
            .rows(
                include_str!("../../../sql/finbridge/read_reconciliation.sql"),
                [
                    stream.into(),
                    currency.as_str().into(),
                    cursor.into(),
                    version.into(),
                ],
            )
            .await?
            .pop())
    }
}
