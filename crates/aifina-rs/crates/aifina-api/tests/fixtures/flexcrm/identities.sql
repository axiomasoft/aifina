INSERT INTO core_organization
    (id, tenant_account_id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, placement_epoch, write_fence_state, settings)
VALUES
    ('org_01J00000000000000000000001', 'ten_01J00000000000000000000001', 1, 'Company', 'RU', 'RUB', 'LEGAL_ENTITY', 1, 'ACTIVE', '{}'),
    ('org_01J0000000000000000000000B', 'ten_01J00000000000000000000001', 1, 'Company', 'RU', 'RUB', 'LEGAL_ENTITY', 1, 'ACTIVE', '{}');

INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_id, created_at, valid_from)
VALUES
    ('ext_01J00000000000000000000001', 'org_01J00000000000000000000001', 'FLEXCRM', 'account', '01963a80-7c10-7000-8000-112233445566', 'ten_01J00000000000000000000001', 1, 1),
    ('ext_01J00000000000000000000002', 'org_01J00000000000000000000001', 'FLEXCRM', 'company', '01963a80-7c10-7000-8000-aabbccddeeff', 'org_01J00000000000000000000001', 1, 1),
    ('ext_01J00000000000000000000003', 'org_01J00000000000000000000001', 'FLEXCRM', 'subject', '01963a80-7c10-7000-8000-000000000002', 'usr_01J00000000000000000000001', 1, 1);

INSERT INTO ext_identity_alias
    (id, org_id, external_system, entity_kind, alias_external_id, canonical_link_id, canonical_internal_ulid, merged_at, created_at)
VALUES
    ('ext_01J00000000000000000000004', 'org_01J00000000000000000000001', 'FLEXCRM', 'subject',
     '01963a80-7c10-7000-8000-998877665544', 'ext_01J00000000000000000000003', 'usr_01J00000000000000000000001', 1, 1);

INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_id, created_at, valid_from) VALUES
    ('ext_01J00000000000000000000005', 'org_01J00000000000000000000001', 'FLEXCRM', 'deal', '01963a80-7c10-7000-8000-0000000000da', 'dir_00000000000000000000000006', 1, 1),
    ('ext_01J00000000000000000000006', 'org_01J0000000000000000000000B', 'FLEXCRM', 'deal', '01963a80-7c10-7000-8000-0000000000db', 'dir_00000000000000000000000006', 1, 1);
