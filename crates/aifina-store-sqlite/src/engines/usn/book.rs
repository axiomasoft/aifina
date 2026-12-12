use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::BusinessDate;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Filters {
    filing_unit_id: TaxId,
    period: String,
}

pub(super) async fn read(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    q: Filters,
) -> Result<String> {
    let chain = supersession::on(db).lineage(ctx, &q.filing_unit_id).await?;
    let rows=db.rows("SELECT b.id,b.filing_unit_id,e.filing_unit_id AS event_unit_id,b.operation_date,b.primary_doc_ref_text,b.operation_content,b.entry_category,b.lot_lattice_id,b.tax_event_id,b.source_entry_id,b.currency_code,CAST(b.income_gr4_minor AS TEXT) AS income,CAST(b.expense_gr5_minor AS TEXT) AS expense,b.vat_mode,b.effective_from,e.pack_sha256,e.rule_snapshot_hash FROM ru_usn_kudir_entry b JOIN tax_event e ON e.org_id=b.org_id AND e.id=b.tax_event_id JOIN tax_period_lock p ON p.org_id=b.org_id AND p.filing_unit_id=e.filing_unit_id AND b.operation_date BETWEEN p.period_start AND p.period_end WHERE b.org_id=$1 AND e.tenant_id=$2 AND p.reporting_period=$3 ORDER BY b.operation_date,b.id",
        vec![ctx.org_id.as_str().into(),ctx.tenant_id.as_str().into(),q.period.into()]).await?;
    let in_chain = |id: &str| chain.iter().any(|u| u.as_str() == id);
    let entries=rows.iter().filter(|r| r.get("filing_unit_id").is_some_and(|u| in_chain(u)) && r.get("event_unit_id").is_some_and(|u| in_chain(u))).map(|r|{
        let c=field(r,"currency_code")?;
        Ok(json!({"id":field(r,"id")?,"operationDate":field(r,"operation_date")?,"primaryDocRef":field(r,"primary_doc_ref_text")?,
            "operationContent":field(r,"operation_content")?,"category":field(r,"entry_category")?,"incomeGr4":mk_money(number(r,"income")?,c)?,
            "expenseGr5":mk_money(number(r,"expense")?,c)?,"taxEventId":field(r,"tax_event_id")?,"sourceEntryId":field(r,"source_entry_id")?,
            "lotLatticeId":r.get("lot_lattice_id"),"vatMode":r.get("vat_mode"),"effectiveFrom":r.get("effective_from"),
            "packSha256":field(r,"pack_sha256")?,"ruleSnapshotHash":field(r,"rule_snapshot_hash")?}))
    }).collect::<Result<Vec<_>>>()?;
    canonicalize_jcs_string(&entries).map_err(invalid)
}

pub(super) struct Line<'a> {
    pub unit: &'a TaxId,
    pub lot: Option<&'a str>,
    pub event: &'a str,
    pub source: &'a str,
    pub currency: &'a str,
    pub date: BusinessDate,
    pub document: &'a str,
    pub content: &'a str,
    pub category: &'a str,
    pub income: i64,
    pub expense: i64,
    pub decision: Option<(&'a str, &'a str, i64)>,
}
impl Line<'_> {
    pub(super) async fn insert(&self, db: &mut impl TaxStorePort, ctx: &TenantCtx) -> Result<()> {
        let date = self.date.inner();
        let (mode, effective, ytd) = self.decision.unwrap_or_default();
        db.execute("INSERT INTO ru_usn_kudir_entry (org_id,id,filing_unit_id,lot_lattice_id,tax_event_id,source_entry_id,currency_code,book_section,tax_year,quarter_no,operation_date,primary_doc_ref_text,operation_content,entry_category,income_gr4_minor,expense_gr5_minor,vat_mode,effective_from,ytd_income_minor) VALUES ($1,$2,$3,NULLIF($4,''),$5,$6,$7,'SEC1_USN',$8,$9,$10,$11,$12,$13,$14,$15,NULLIF($16,''),NULLIF($17,''),$18)",
            vec![ctx.org_id.as_str().into(),TaxId::generate().to_string().into(),self.unit.as_str().into(),self.lot.unwrap_or_default().into(),self.event.into(),self.source.into(),self.currency.into(),
            i64::from(date.year()).into(),i64::from((date.month()-1)/3+1).into(),self.date.to_string().into(),self.document.into(),self.content.into(),self.category.into(),
            self.income.into(),self.expense.into(),mode.into(),effective.into(),ytd.into()]).await?;
        Ok(())
    }
}
