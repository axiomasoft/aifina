-- An active base, regional overlay, annual accounts and an accepted prior-year payroll filing.
INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
VALUES('tax_00000000000000000000000001','RU','COUNTRY','RU','RUB','2020-01-01');
INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
VALUES('pkg_00000000000000000000000001',1,'2026.1.0','stable','global',2,'{}',lower(hex(zeroblob(32))),'federal_base');
