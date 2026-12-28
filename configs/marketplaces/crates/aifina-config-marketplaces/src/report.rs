//! Cabinet-scoped line identities and canonical stage commands.
use super::invalid;
use aifina_core::{
    BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails, QtyMicro, WireMoney,
    canonicalize_jcs_bytes,
};
use aifina_ports::{CommandEnvelope, custody::CustodyPutReceipt};
use serde::{Deserialize, Serialize};

/// Compute the immutable source identity in its specified field order.
pub fn fingerprint(
    org: &OrgId,
    profile: &str,
    components: &[&str],
) -> Result<String, ProblemDetails> {
    let parts: Vec<_> = [org.as_str(), profile]
        .into_iter()
        .chain(components.iter().copied())
        .collect();
    if components.is_empty() || parts.iter().any(|s| s.trim().is_empty() || s.contains('|')) {
        return Err(invalid("missing or ambiguous fingerprint component"));
    }
    Ok(blake3::hash(parts.join("|").as_bytes())
        .to_hex()
        .to_string())
}

const OPERATIONS: &[&str] = &[
    "SALE",
    "RETURN",
    "SPP_LOYALTY_COMP",
    "MP_REWARD_NEGATIVE_COMP",
    "POINTS_PREMIUM",
    "LOSS_COMPENSATION",
    "COMMISSION",
    "LOGISTICS",
    "STORAGE",
    "ACQUIRING",
    "PENALTY",
    "CHARGEBACK",
    "CARRY_FORWARD",
];
const SEGMENTS: &[&str] = &[
    "B2C_KVO26",
    "B2B_UPD_KVO01",
    "EAEU_BUYOUT_MP",
    "EAEU_DIRECT_EXPORT",
];

/// Accounting facts preserved independently of source and payment status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportLine {
    /// Stable line identity within the seller cabinet.
    pub fingerprint: String,
    /// Normalized economic event.
    pub operation: String,
    /// Buyer classification.
    pub buyer_segment: String,
    /// Signed stock quantity.
    pub qty_micro: QtyMicro,
    /// Signed contribution to report control.
    pub net_for_pay: Money,
    /// Date of the original sale for a return.
    pub sale_economic_date: Option<BusinessDate>,
    /// Original sale VAT rate code.
    pub vat_rate_code: Option<String>,
    /// Original sale tax regime.
    pub tax_regime_at_sale: Option<String>,
    /// Original staged line.
    pub origin_line_id: Option<PrefixedUlid>,
    /// Explanation when an origin cannot be identified.
    pub origin_missing_reason: Option<String>,
    /// Mutable payout acknowledgement.
    pub payment_status: Option<String>,
    /// Bank acknowledgement date.
    pub bank_order_date: Option<BusinessDate>,
    /// Actual buyer price after marketplace discount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_paid: Option<Money>,
    /// Economic date of the operation (realization or buyer payment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economic_date: Option<BusinessDate>,
    /// Buyer redemption date for period-dependent loyalty rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redemption_date: Option<BusinessDate>,
    /// Verified taxpayer identifier for an identified B2B/IE buyer.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "buyerInn")]
    pub buyer_tax_id: Option<String>,
    /// Whether the marketplace itself buys out the goods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marketplace_buyout: Option<bool>,
    /// Signed marketplace reward (commission positive, supplement negative).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reward: Option<Money>,
    /// Marketplace service fee before loyalty-point discount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub services_before_discount: Option<Money>,
    /// Marketplace service fee after loyalty-point discount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub services_after_discount: Option<Money>,
    /// Redeemed loyalty points applied to services or premium act.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redeemed_points: Option<Money>,
    /// Documentary basis reference (UPD, act, or certificate number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_ref: Option<String>,
    /// Destination or origin country code for cross-border compliance routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_country: Option<String>,
    /// Ten-digit customs commodity classification code when required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    /// Gross line weight in milligrams (integer, zero floats).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_weight_mg: Option<i64>,
    /// Buyout or cross-border notification date used for filing deadlines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_date: Option<BusinessDate>,
    /// Cross-border movement direction (`EXPORT` or `IMPORT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
}

impl ReportLine {
    /// Convert a whole source quantity to warehouse micros without rounding.
    pub fn whole_quantity(raw: &str) -> Result<QtyMicro, ProblemDetails> {
        let units = raw.parse::<i64>().map_err(invalid)?;
        units
            .checked_mul(QtyMicro::SCALE)
            .map(QtyMicro)
            .ok_or_else(|| invalid("quantity overflow"))
    }
    /// Verify the original tax treatment is recoverable for a return.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let absent = |s: &Option<String>| s.as_deref().is_none_or(|v| v.trim().is_empty());
        if !OPERATIONS.contains(&self.operation.as_str())
            || !SEGMENTS.contains(&self.buyer_segment.as_str())
        {
            return Err(invalid(format!(
                "unknown operation or buyer segment: {} / {}",
                self.operation, self.buyer_segment
            )));
        }
        if self.operation == "RETURN"
            && (self.sale_economic_date.is_none()
                || absent(&self.vat_rate_code)
                || absent(&self.tax_regime_at_sale)
                || (self.origin_line_id.is_none() && absent(&self.origin_missing_reason)))
        {
            return Err(invalid(
                "return requires original sale date, VAT, tax regime and origin or reason",
            ));
        }
        let blank = |s: &Option<String>| s.as_deref().is_some_and(|v| v.trim().is_empty());
        super::require(
            !blank(&self.buyer_tax_id)
                && !blank(&self.document_ref)
                && !blank(&self.destination_country)
                && !blank(&self.commodity_code)
                && !blank(&self.direction),
            "blank id/ref",
        )?;
        Ok(())
    }
    /// Verify `net_for_pay` and every present optional monetary fact match `currency`.
    pub fn check_currency(&self, ccy: aifina_core::CurrencyCode) -> Result<(), ProblemDetails> {
        let items = [
            Some(self.net_for_pay),
            self.buyer_paid,
            self.reward,
            self.services_before_discount,
            self.services_after_discount,
            self.redeemed_points,
        ];
        items.into_iter().flatten().try_for_each(|m| {
            WireMoney::from(m)
                .minor_in(ccy)
                .map(|_| ())
                .map_err(invalid)
        })
    }
    /// Fill missing legacy tax facts from a re-parsed source line sharing the same fingerprint.
    pub fn recover_missing_facts(&mut self, src: &Self) -> Result<(), ProblemDetails> {
        let fp = &self.fingerprint;
        if fp != &src.fingerprint {
            return Err(invalid(format!("mismatched fingerprint `{fp}`")).with_status(422));
        }
        if (self.operation.as_str(), self.qty_micro, self.net_for_pay)
            != (src.operation.as_str(), src.qty_micro, src.net_for_pay)
        {
            return Err(invalid(format!("recovered source contradicts `{fp}`")).with_status(409));
        }
        macro_rules! merge { ($($f:ident),+) => {$(match (&self.$f, &src.$f) {
            (None, Some(v)) => self.$f = Some(v.clone()),
            (Some(a), Some(b)) if a != b => return Err(invalid(format!("conflict on `{fp}`")).with_status(409)),
            _ => {}
        })+}; }
        merge!(
            buyer_paid,
            economic_date,
            redemption_date,
            buyer_tax_id,
            marketplace_buyout
        );
        merge!(
            reward,
            services_before_discount,
            services_after_discount,
            redeemed_points
        );
        merge!(document_ref, vat_rate_code);
        merge!(
            destination_country,
            commodity_code,
            gross_weight_mg,
            notification_date,
            direction
        );
        Ok(())
    }
    /// Require an optional tax fact at posting time, naming the missing fact and line.
    pub fn require_fact<'a, T>(
        &self,
        fact: &str,
        v: &'a Option<T>,
    ) -> Result<&'a T, ProblemDetails> {
        let err =
            || invalid(format!("missing `{fact}` for `{}`", self.fingerprint)).with_status(422);
        v.as_ref().ok_or_else(err)
    }
}

/// Controls carried between pages; bank payout may differ from the report control.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Controls {
    /// Report line control total.
    pub for_pay: WireMoney,
    /// Expected bank payout.
    pub bank_payout: WireMoney,
}

/// Report selection and verified control totals for uploaded files.
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    /// Verified buyer segment for a homogeneous report without a segment column.
    pub default_segment: Option<String>,
    /// Selected external report identifier.
    pub id: String,
    /// Inclusive source interval (one day for accruals).
    pub dates: aifina_core::DateRange,
    /// Control totals in the report currency.
    pub controls: Controls,
}

/// Obtain content-addressed evidence and confirm five calendar years of retention before decoding.
pub async fn retain_source(
    custody: &dyn aifina_ports::FileCustodyPort,
    org: &OrgId,
    bytes: &[u8],
    mime: &str,
    now: jiff::Timestamp,
) -> Result<CustodyPutReceipt, ProblemDetails> {
    use aifina_ports::CustodyHoldMode;
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(bytes));
    let stored = custody
        .put_immutable_blob(org, bytes, mime, &digest)
        .await?;
    if stored.sha256_hex != digest
        || stored.size_bytes != bytes.len() as u64
        || stored.blob_ref.0 != format!("vault://sha256/{digest}")
    {
        return Err(invalid("custody receipt does not identify this source"));
    }
    let until = now
        .to_zoned(jiff::tz::TimeZone::UTC)
        .checked_add(jiff::Span::new().years(5))
        .map_err(invalid)?
        .timestamp()
        .as_second();
    let mode = CustodyHoldMode::LegalHold;
    let hold = custody
        .apply_retention_hold(org, &stored.blob_ref, mode, until)
        .await?;
    if hold.blob_ref != stored.blob_ref
        || hold.mode != mode
        || !hold.locked_http_423
        || hold.retain_until_epoch_seconds < until
    {
        return Err(invalid("five-year custody hold unconfirmed"));
    }
    Ok(stored)
}

impl Report {
    /// Dispatch sequentially and acknowledge the page only with its last successful receipt.
    pub async fn stage(
        &self,
        bus: &dyn aifina_ports::CommandBus,
        ctx: &aifina_core::TenantCtx,
        cabinet: &PrefixedUlid,
        custody: &CustodyPutReceipt,
        cursors: (&str, Option<&str>),
        lines: &[ReportLine],
    ) -> Result<(), ProblemDetails> {
        let (cursor, next) = cursors;
        let controls = self.controls;
        let currency = controls.for_pay.currency;
        controls.bank_payout.minor_in(currency).map_err(invalid)?;
        for line in lines {
            line.validate()?;
            line.check_currency(currency)?;
        }
        super::require(!lines.is_empty() || next.is_none(), "empty unfinished page")?;
        let count = lines.len().div_ceil(500).max(1);
        let source = (&ctx.org_id, cabinet, &self.id, cursor, &custody.sha256_hex);
        for index in 0..count {
            let last = index + 1 == count;
            let mut payload = serde_json::json!({"cabinetId":cabinet,"externalReportId":self.id,"controls":controls,
                "cursor":cursor,"batchIndex":index,"custodyRef":custody.blob_ref,"custodySha256":custody.sha256_hex,
                "pageAcknowledged":last, "complete": last && next.is_none()});
            if !lines.is_empty() {
                payload["lines"] =
                    serde_json::json!(&lines[index * 500..lines.len().min((index + 1) * 500)]);
            }
            if last {
                payload["nextCursor"] = serde_json::json!(next);
            }
            let command = CommandEnvelope {
                command_key: "sellers.report.stage".into(),
                idempotency_key: aifina_core::jcs_sha256_hex(&(source, index)).map_err(invalid)?,
                payload: serde_json::from_slice(
                    &canonicalize_jcs_bytes(&payload).map_err(invalid)?,
                )
                .map_err(invalid)?,
            };
            let receipt = bus.dispatch(ctx, command).await?;
            if !(200..300).contains(&receipt.status_code) {
                return Err(invalid("stage command was rejected"));
            }
        }
        Ok(())
    }
}
