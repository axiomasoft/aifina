INSERT INTO party_identifier(org_id,id,created_at,party_id,scheme_id,value,source,valid_from,valid_to,recorded_at)
SELECT ?1,?2,?3,?4,id,?6,'CATALOG',?7,?8,?3 FROM party_identifier_scheme WHERE scheme_key=?5;
