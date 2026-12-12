//! Preserve the provider item inventory and bind approved responses to it.
use super::*;

const DETAIL: &str = "ru.tks.demand";

impl Detail {
    pub(super) async fn save(
        &self,
        db: &mut impl TaxStorePort,
        org: &str,
        flow: &str,
        dates: &BTreeSet<BusinessDate>,
        now: i64,
    ) -> Result<()> {
        let article = match self.article.as_str() {
            "88.3" => DemandArticle::Art88_3,
            "93" => DemandArticle::Art93,
            "93.1" => DemandArticle::Art93_1,
            _ => return Err(invalid("unknown article")),
        };
        if self.form_knd != "1165050"
            || self.demand_number.trim().is_empty()
            || self.authority_code.len() != 4
            || !self.authority_code.bytes().all(|b| b.is_ascii_digit())
            || self.item_codes.is_empty()
            || self.item_codes.iter().any(|s| s.trim().is_empty())
        {
            return Err(invalid("incomplete demand detail"));
        }
        let due = demand_deadlines(self.delivered_on, self.received_on, article, dates)?;
        let receipt = due.receipt_due_on.to_string();
        let answer = due.answer_due_on.to_string();
        let number = self.demand_number.as_str();
        let raw = canonicalize_jcs_string(self).map_err(invalid)?;
        let rows = db
            .rows(
                "SELECT d.receipt_due_on,d.answer_due_on,e.payload_jcs FROM ru_tks_demand d
            LEFT JOIN sys_outbox e ON e.org_id=d.org_id AND e.event_id=d.id AND e.topic=$4
            WHERE d.org_id=$1 AND d.docflow_id=$2 AND d.demand_number=$3",
                vec![org.into(), flow.into(), number.into(), DETAIL.into()],
            )
            .await?;
        if let Some(row) = rows.first() {
            if row.get("payload_jcs") != Some(&raw)
                || row["receipt_due_on"] != receipt
                || row["answer_due_on"] != answer
            {
                return Err(invalid("contradictory demand evidence"));
            }
            return Ok(());
        }
        let id = TaxId::generate();
        if db
            .execute(
                "INSERT INTO ru_tks_demand(org_id,id,docflow_id,demand_number,form_knd,article,
                delivered_on,received_on,receipt_due_on,answer_due_on,fns_authority_code)
            VALUES($1,$2,$3,$4,'1165050',$5,$6,$7,$8,$9,$10)",
                vec![
                    org.into(),
                    id.as_str().into(),
                    flow.into(),
                    number.into(),
                    self.article.as_str().into(),
                    self.delivered_on.to_string().into(),
                    self.received_on.to_string().into(),
                    receipt.into(),
                    answer.into(),
                    self.authority_code.as_str().into(),
                ],
            )
            .await?
            != 1
        {
            return Err(invalid("missing demand"));
        }
        evidence(db, org, id.as_str(), DETAIL, &raw, now).await
    }
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(in crate::engines::tks) struct Response {
    demand_id: TaxId,
    item_codes: BTreeSet<String>,
}
impl Response {
    pub(in crate::engines::tks) async fn link(
        &self,
        db: &mut impl TaxStorePort,
        org: &str,
        authority: &str,
        submission: &TaxId,
    ) -> Result<()> {
        let demand = self.demand_id.as_str();
        let rows = db
            .rows(
                "SELECT e.payload_jcs FROM ru_tks_demand d JOIN sys_outbox e
            ON e.org_id=d.org_id AND e.event_id=d.id AND e.topic=$4
            WHERE d.org_id=$1 AND d.id=$2 AND d.article='88.3' AND d.fns_authority_code=$3",
                vec![org.into(), demand.into(), authority.into(), DETAIL.into()],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Err(invalid("unknown response demand or authority"));
        };
        let detail: Detail = serde_json::from_str(&row["payload_jcs"]).map_err(invalid)?;
        if self.item_codes.is_empty()
            || self
                .item_codes
                .iter()
                .any(|code| !detail.item_codes.contains(code))
        {
            return Err(invalid("unknown demand item"));
        }
        for code in &self.item_codes {
            if db.execute("INSERT INTO ru_tks_demand_item_submission(org_id,id,demand_id,item_code,submission_id)
                VALUES($1,$2,$3,$4,$5) ON CONFLICT(org_id,demand_id,item_code,submission_id) DO NOTHING",
                vec![org.into(),TaxId::generate().to_string().into(),demand.into(),code.as_str().into(),submission.as_str().into()]).await?!=1 {
                return Err(invalid("missing response link"));
            }
        }
        Ok(())
    }
}
