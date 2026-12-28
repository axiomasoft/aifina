SELECT id, person_id, staffing_slot_id, direction_id, employment_kind, fte_fraction_bps,
       is_executive_secret, hired_on, terminated_on
FROM public.hr_employment
WHERE org_id = $1
