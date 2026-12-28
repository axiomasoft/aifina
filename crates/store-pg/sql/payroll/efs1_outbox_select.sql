SELECT o.id, o.employment_id, o.signed_event_id, o.event_code, o.gph_trauma_insured,
       o.event_date, o.statutory_deadline_ts,
       CASE WHEN o.status = 'QUEUED' AND c.id IS NOT NULL THEN
           CASE WHEN c.delivery_jcs IS NULL THEN 'DELIVERY_CLAIMED' ELSE 'DELIVERY_CONFIRMED' END
           ELSE o.status
       END AS status,
       COALESCE(o.xml_vaulter_ref, c.xml_vaulter_ref) AS xml_vaulter_ref, e.direction_id
FROM public.hr_efs1_outbox o
LEFT JOIN public.hr_efs1_delivery_claim c ON c.org_id = o.org_id AND c.id = o.id
JOIN public.hr_employment e ON e.org_id = o.org_id AND e.id = o.employment_id
WHERE o.org_id = $1
