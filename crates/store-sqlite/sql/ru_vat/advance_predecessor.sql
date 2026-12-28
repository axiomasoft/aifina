CREATE TABLE IF NOT EXISTS ru_vat_advance_ledger (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    ledger_kind TEXT NOT NULL COLLATE BINARY CHECK (ledger_kind IN ('RECEIVED_76AV', 'ISSUED_76VA')),
    vat_invoice_id TEXT NOT NULL COLLATE BINARY CHECK (length(vat_invoice_id) BETWEEN 30 AND 31),
    open_item_id TEXT COLLATE BINARY CHECK ((open_item_id IS NULL OR (length(open_item_id) BETWEEN 30 AND 31))),
    party_id TEXT NOT NULL COLLATE BINARY CHECK (length(party_id) BETWEEN 30 AND 31),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    orig_vat_minor INTEGER NOT NULL CHECK (orig_vat_minor > 0),
    open_vat_minor INTEGER NOT NULL CHECK (open_vat_minor >= 0),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, vat_invoice_id) REFERENCES ru_vat_invoice (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, open_item_id) REFERENCES fin_open_item (org_id, id) ON DELETE RESTRICT,
    CHECK (open_vat_minor <= orig_vat_minor)
) STRICT;
