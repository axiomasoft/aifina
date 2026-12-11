use super::*;

/// Stable donor subscription identity. Signing keys can rotate independently.
pub struct StreamBinding<'a> {
    /// FinBridge tenant.
    pub tenant_ref: &'a str,
    /// Donor installation.
    pub installation: &'a str,
    /// Deployment environment.
    pub environment: &'a str,
    /// Seller ledger.
    pub seller: &'a str,
    /// Subscriber used for remote ACK.
    pub subscriber: &'a str,
}
/// Prefix position and last durable remote acknowledgement.
#[derive(Debug, PartialEq, Eq)]
pub struct StreamProgress {
    /// Locally committed prefix.
    pub processed: i64,
    /// Position eligible for remote confirmation.
    pub pending: i64,
    /// Remotely confirmed prefix.
    pub confirmed: i64,
    /// Changes on local effects even when the stream cursor is unchanged.
    pub version: i64,
    /// Remote receipt for the confirmed cursor.
    pub ack_receipt: Option<String>,
}
/// Original evidence for one authenticated position, including transport-only differences.
pub struct Delivery<'a> {
    /// Position in the subscription.
    pub cursor: i64,
    /// Optional for an opaque future schema.
    pub reference: Option<&'a str>,
    /// Canonical signed record.
    pub envelope: &'a str,
    /// Signature framing, key and membership evidence.
    pub proof: &'a str,
    /// POSTED, DUPLICATE or QUARANTINED.
    pub outcome: &'a str,
    /// OPEN evidence linked to this specific delivery.
    pub quarantine: Option<&'a str>,
}
impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Bind a stable subscription; repeat lookup across restarts returns the same ID.
    pub async fn subscription(&mut self, b: &StreamBinding<'_>) -> Result<String> {
        let keys = [
            b.tenant_ref,
            b.installation,
            b.environment,
            b.seller,
            b.subscriber,
        ]
        .map(Param::from);
        let mut p = self.args(keys.clone());
        p.push(id()?.into());
        self.db
            .execute(
                include_str!("../../../sql/finbridge/create_subscription.sql"),
                p,
            )
            .await?;
        self.rows(
            include_str!("../../../sql/finbridge/find_subscription.sql"),
            keys,
        )
        .await?
        .pop()
        .and_then(|mut r| r.remove("id"))
        .ok_or_else(|| invalid("missing subscription"))
    }
    /// Store the immutable outcome. A position cannot be reassigned to another event.
    pub async fn record_delivery(&mut self, stream: &str, d: &Delivery<'_>) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/record_delivery.sql"),
            [
                id()?.into(),
                stream.into(),
                d.cursor.into(),
                d.reference.unwrap_or_default().into(),
                d.envelope.into(),
                d.proof.into(),
                d.outcome.into(),
                d.quarantine.unwrap_or_default().into(),
            ],
        )
        .await
    }
    /// Inspect original bytes and signature evidence at one authenticated cursor.
    pub async fn delivery(&mut self, stream: &str, cursor: i64) -> Result<Option<Row>> {
        Ok(self
            .rows(
                include_str!("../../../sql/finbridge/read_delivery.sql"),
                [stream.into(), cursor.into()],
            )
            .await?
            .pop())
    }
    /// Store a caller-verified prefix and effects version with optimistic concurrency.
    pub async fn set_progress(
        &mut self,
        stream: &str,
        previous: &StreamProgress,
        processed: i64,
        pending: i64,
        version: i64,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/set_progress.sql"),
            [
                stream.into(),
                processed.into(),
                pending.into(),
                version.into(),
                previous.processed.into(),
                previous.version.into(),
            ],
        )
        .await
    }
    /// Record proof returned by the donor independently of local processing.
    pub async fn confirm_ack(&mut self, stream: &str, cursor: i64, receipt: &str) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/confirm_ack.sql"),
            [stream.into(), cursor.into(), receipt.into()],
        )
        .await
    }
    /// Reload independent local, pending, remotely confirmed positions and evidence.
    pub async fn progress(&mut self, stream: &str) -> Result<Option<StreamProgress>> {
        self.rows(
            include_str!("../../../sql/finbridge/read_progress.sql"),
            [stream.into()],
        )
        .await?
        .pop()
        .map(|mut r| {
            Ok(StreamProgress {
                processed: r["processed"].parse().map_err(invalid)?,
                pending: r["pending"].parse().map_err(invalid)?,
                confirmed: r["confirmed"].parse().map_err(invalid)?,
                version: r["version"].parse().map_err(invalid)?,
                ack_receipt: r.remove("ack_receipt_jcs"),
            })
        })
        .transpose()
    }
}
