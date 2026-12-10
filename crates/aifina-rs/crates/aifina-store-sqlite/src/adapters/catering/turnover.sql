WITH daily AS (
 SELECT k.operation_date,SUM(k.income_gr4_minor) AS income FROM ru_usn_kudir_entry k
 JOIN core_organization g ON g.id=k.org_id AND g.tenant_account_id=$2
 WHERE k.org_id=$1 AND k.tax_year=$3 AND k.operation_date<=$4 AND k.book_section='SEC1_USN'
 AND k.currency_code=g.functional_currency GROUP BY k.operation_date
), running AS (SELECT operation_date,SUM(income) OVER(ORDER BY operation_date) AS total FROM daily),
crossing AS (SELECT * FROM running WHERE total>$5 ORDER BY operation_date LIMIT 1)
SELECT CAST(COALESCE(SUM(income),0) AS TEXT) AS income,(SELECT operation_date FROM crossing) AS crossing,
 (SELECT CAST(total AS TEXT) FROM crossing) AS at_crossing FROM daily
