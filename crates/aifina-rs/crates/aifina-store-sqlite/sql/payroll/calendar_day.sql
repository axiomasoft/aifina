SELECT CASE WHEN COUNT(*) = 1 THEN
    CASE
        WHEN MIN(c.day_kind) IN ('WORKING','WORKDAY','WORKING_DAY','SHORTENED','PRE_HOLIDAY') THEN TRUE
        WHEN MIN(c.day_kind) IN ('WEEKEND','HOLIDAY','NON_WORKING') THEN FALSE
    END
END
FROM core_organization o
JOIN ref_production_calendar c ON c.jurisdiction_id = o.country_jurisdiction_id
    OR c.jurisdiction_id IN (
        SELECT j.id FROM ref_jurisdiction j
        WHERE j.code = o.country_jurisdiction_id AND j.kind = 'COUNTRY' AND j.superseded_by_id IS NULL
    )
WHERE o.id = ?1 AND c.cal_date = ?2 AND c.superseded_by_id IS NULL
