# DDL 03: Налоги РФ 2026+ (НДС 22%, УСН 20М/5%/7%, ЕНС `68.90`), Контур ФСБУ, Банк-Казначейство и Первичка / ЮЗЭДО

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 04 (`ADR-025..032`)](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [Кластер 05 (`ADR-033..040`)](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [Кластер 10 (`ADR-069`, `ADR-073`)](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Налоговое ядро РФ 2026+ (НДС ПП № 26, Решётка КУДиР УСН 15%, ТКС и ЕНС `68.90` / `68.90.R`)

Все налоговые ставки (`22%`, `22/122`, `10%`, `7%`, `5%`, `25%`), КВО `01..61`, КБК и контрольные соотношения резолвятся исключительно из подписанного TUF-пакета `.atcp v2` (`AxiomaNoTaxLiterals`). Все таблицы несут `org_id TEXT COLLATE "C" NOT NULL` и защищены парными политиками `ENABLE + FORCE ROW LEVEL SECURITY` (шаблоны `DDL 00` — см. хаб [S01](../S01-database-schema-parity-and-rls-matrix.md)).

```mermaid
erDiagram
    doc_primary_header ||--o| tax_vat_invoice : "generates SF / UPD 5.03 / UKD 5.02"
    tax_vat_invoice ||--o{ tax_vat_sales_book : "col 11a (line 5b) & 14a/17a"
    tax_vat_invoice ||--o{ tax_vat_purchase_book : "col 7a (advance 76.AB) & 3y window"
    tax_usn_kudir_lot_lattice ||--o{ tax_usn_kudir_entry : "emits GOODS_COST + separate INPUT_VAT"
    tax_declaration_snapshot ||--|{ tax_declaration_file : "packs NO_NDS + NO_NDS.8/9/81/91 (prizn_sved)"
    tax_declaration_snapshot ||--o{ tax_ks_finding : "records KsRuleAst verdicts"
    tax_declaration_snapshot ||--o{ tax_submission_outbox : "transmits via Astral / Kontur / PDF417"
    tax_declaration_snapshot ||--o{ tks_docflow : "tracks PDO -> FNS -> AIS Nalog-3"
    tks_docflow ||--o{ tks_demand : "monitors 6wd receipt & 5wd ON_OTTRNDS 5.04"
    ens_ledger_6890 }o--|| ens_reconciliation_run : "4-pass bipartite match (1160082 + 1120502)"
```

### 1.1 DDL таблиц НДС, КУДиР УСН, Деклараций, ТКС и ЕНС

```sql
-- =============================================================================
-- 1. Журнал счетов-фактур, УПД 5.03 (со строкой 5б ПП № 26) и УКД 5.02 (ADR-025)
-- =============================================================================
CREATE TABLE tax_vat_invoice (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    direction                   TEXT COLLATE "C" NOT NULL CHECK (direction IN ('ISSUED', 'RECEIVED')),
    invoice_kind                TEXT COLLATE "C" NOT NULL
        CHECK (invoice_kind IN ('SHIPMENT_UPD1', 'ADVANCE_ASCHF', 'UKD_502', 'KSF', 'ISF', 'TAX_AGENT_161')),
    number                      TEXT COLLATE "C" NOT NULL,
    invoice_date                TEXT COLLATE "C" NOT NULL, -- 'YYYY-MM-DD'
    correction_no               INTEGER,
    correction_date             TEXT COLLATE "C",
    orig_vat_invoice_id         TEXT COLLATE "C",          -- Исходный СФ для УКД/КСФ/ИСФ
    tax_point_date_override     TEXT COLLATE "C",          -- Дата отгрузки 2025 г. для расчёта УКД в 2026 г. по ставке 20%!
    counterparty_id             TEXT COLLATE "C" NOT NULL,
    counterparty_inn            TEXT COLLATE "C" NOT NULL,
    counterparty_kpp            TEXT COLLATE "C",
    ip_ogrnip                   TEXT COLLATE "C",          -- Реквизиты ИП с 2026 г. по ПП № 26
    ip_ogrnip_date              TEXT COLLATE "C",
    line_5_payment_docs_jcs     TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    line_5a_shipping_docs_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    line_5b_advance_sf_jcs      TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Строка 5б ПП № 26 (РеквНаимДок='АСЧФ' в XML 5.03)!
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    net_minor                   BIGINT           NOT NULL,
    vat_minor                   BIGINT           NOT NULL,
    gross_minor                 BIGINT           NOT NULL CHECK (net_minor + vat_minor = gross_minor),
    no_partial_split            BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE для ОС (19.01) и НМА (19.02): запрет дробления вычета!
    primary_doc_id              TEXT COLLATE "C",
    edo_envelope_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, counterparty_id)     REFERENCES party_party     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, orig_vat_invoice_id) REFERENCES tax_vat_invoice (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_vat_invoice_org_date_idx ON tax_vat_invoice (org_id, direction, invoice_date, id);

-- =============================================================================
-- 2. Книга покупок (Постановление № 1137 в ред. ПП № 26, Раздел 8 / Доп. лист 8.1)
-- =============================================================================
CREATE TABLE tax_vat_purchase_book (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vat_period                  TEXT COLLATE "C" NOT NULL, -- 'YYYY-Q#'
    sheet_kind                  TEXT COLLATE "C" NOT NULL DEFAULT 'main'
        CHECK (sheet_kind IN ('main', 'additional_sheet')),
    supplement_no               INTEGER          NOT NULL DEFAULT 0 CHECK (supplement_no >= 0),
    kvo_code                    TEXT COLLATE "C" NOT NULL, -- '01', '02', '18' (УКД уменьш.), '22' (вычет 76.АВ), '45', '58'..'61'
    vat_invoice_id              TEXT COLLATE "C" NOT NULL,
    col_7a_shipment_sf_ref      TEXT COLLATE "C",          -- Графа 7а ПП № 26: реквизиты отгрузочного СФ при вычете аванса КВО 22!
    seller_party_id             TEXT COLLATE "C" NOT NULL,
    accepted_on_date            TEXT COLLATE "C" NOT NULL, -- Контроль 3-летнего окна п. 1.1 ст. 172 НК РФ
    purchase_gross_minor        BIGINT           NOT NULL,
    deductible_vat_minor        BIGINT           NOT NULL, -- Отрицательный при аннулировании в Доп. листе!
    rnpt_trace_jcs              TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, vat_invoice_id)  REFERENCES tax_vat_invoice   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, seller_party_id) REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_vat_purch_period_idx ON tax_vat_purchase_book (org_id, vat_period, sheet_kind, id);

-- =============================================================================
-- 3. Книга продаж (Постановление № 1137 в ред. ПП № 26: гр. 11а, 14а, 17а, НДС 22%/7%/5%)
-- =============================================================================
CREATE TABLE tax_vat_sales_book (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vat_period                  TEXT COLLATE "C" NOT NULL, -- 'YYYY-Q#'
    sheet_kind                  TEXT COLLATE "C" NOT NULL DEFAULT 'main'
        CHECK (sheet_kind IN ('main', 'additional_sheet')),
    supplement_no               INTEGER          NOT NULL DEFAULT 0 CHECK (supplement_no >= 0),
    kvo_code                    TEXT COLLATE "C" NOT NULL, -- '01', '02' (аванс), '21' (восстановление), '26' (сводная розница B2C)
    vat_invoice_id              TEXT COLLATE "C",          -- NULL допустим для сводной справки розницы КВО 26
    col_11a_advance_sf_line5b   TEXT COLLATE "C",          -- Графа 11а ПП № 26: номер и дата АСЧФ из строки 5б!
    buyer_party_id              TEXT COLLATE "C",
    sales_gross_minor           BIGINT           NOT NULL,
    base_22_minor               BIGINT           NOT NULL DEFAULT 0, -- Основная ставка 22% с 01.01.2026 (425-ФЗ)
    vat_22_minor                BIGINT           NOT NULL DEFAULT 0,
    base_10_minor               BIGINT           NOT NULL DEFAULT 0,
    vat_10_minor                BIGINT           NOT NULL DEFAULT 0,
    base_7_minor                BIGINT           NOT NULL DEFAULT 0, -- Спецставка УСН 7%
    vat_7_minor                 BIGINT           NOT NULL DEFAULT 0,
    base_5_minor                BIGINT           NOT NULL DEFAULT 0, -- Спецставка УСН 5%
    vat_5_minor                 BIGINT           NOT NULL DEFAULT 0,
    base_0_minor                BIGINT           NOT NULL DEFAULT 0,
    col_14a_pre2026_base_minor  BIGINT           NOT NULL DEFAULT 0, -- Графа 14а ПП № 26 (переход 2025->2026 под 20%)
    col_17a_pre2026_vat20_minor BIGINT           NOT NULL DEFAULT 0, -- Графа 17а ПП № 26 (НДС 20% / 18%)
    rnpt_trace_cost_minor       BIGINT           NOT NULL DEFAULT 0, -- Графа 14 прослеживаемости строго в рублях и копейках
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, vat_invoice_id)  REFERENCES tax_vat_invoice   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_vat_sales_period_idx ON tax_vat_sales_book (org_id, vat_period, sheet_kind, id);

-- =============================================================================
-- 4. Коммутативная BigInt-решётка 3 условий КУДиР УСН 15% (ADR-026: 0 перепроведений!)
-- =============================================================================
CREATE TABLE tax_usn_kudir_lot_lattice (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    root_cost_lot_id            TEXT COLLATE "C" NOT NULL, -- Наследуется при перемещениях 41.01 -> 45.01 FBO!
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    received_on                 TEXT COLLATE "C" NOT NULL, -- Условие 1: дата оприходования партии
    qty_rec_micro               BIGINT           NOT NULL CHECK (qty_rec_micro > 0),
    cost_net_minor              BIGINT           NOT NULL CHECK (cost_net_minor >= 0),
    input_vat_minor             BIGINT           NOT NULL DEFAULT 0 CHECK (input_vat_minor >= 0),
    gross_tot_minor             BIGINT           NOT NULL CHECK (gross_tot_minor = cost_net_minor + input_vat_minor AND gross_tot_minor > 0),
    vat_kudir_mode              TEXT COLLATE "C" NOT NULL
        CHECK (vat_kudir_mode IN ('SEPARATE_KUDIR_LINE', 'EXCLUDED_DEDUCTIBLE_22')),
    -- Накопленные входы решётки alpha_k = min(paid_cum / gross_tot, sold_qty_cum / qty_rec):
    paid_cum_minor              BIGINT           NOT NULL DEFAULT 0 CHECK (paid_cum_minor >= 0 AND paid_cum_minor <= gross_tot_minor),
    sold_qty_cum_micro          BIGINT           NOT NULL DEFAULT 0 CHECK (sold_qty_cum_micro >= 0 AND sold_qty_cum_micro <= qty_rec_micro),
    -- Телескопические кумулятивно признанные в Графе 5 суммы (сходящиеся в 0 коп. остатка):
    recognized_net_cum_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (recognized_net_cum_minor >= 0 AND recognized_net_cum_minor <= cost_net_minor),
    recognized_vat_cum_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (recognized_vat_cum_minor >= 0 AND recognized_vat_cum_minor <= input_vat_minor),
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, root_cost_lot_id)
);

-- =============================================================================
-- 5. Строки КУДиР УСН (Приказ № ЕД-7-3/816@) и Книги доходов Патента (ADR-026, ADR-027)
-- =============================================================================
CREATE TABLE tax_usn_kudir_entry (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_section                TEXT COLLATE "C" NOT NULL
        CHECK (book_section IN ('SEC1_USN', 'SEC4_INSURANCE_REDUCTION', 'PATENT_INCOME_BOOK')),
    tax_year                    INTEGER          NOT NULL,
    quarter_no                  INTEGER          NOT NULL CHECK (quarter_no BETWEEN 1 AND 4),
    operation_date              TEXT COLLATE "C" NOT NULL, -- 'YYYY-MM-DD'
    primary_doc_ref_text        TEXT             NOT NULL, -- Графа 2: номер и дата первичного документа
    operation_content           TEXT             NOT NULL, -- Графа 3
    entry_category              TEXT COLLATE "C" NOT NULL
        CHECK (entry_category IN (
            'CASH_INCOME', 'REFUND_INCOME_STORNO', 'GOODS_COST_PP23',
            'INPUT_VAT_PP8', 'FX_SPREAD_PP45', 'PAYROLL_EXPENSE', 'SERVICE_MAT_EXPENSE', 'FA_QUARTERLY_SHARE'
        )),
    income_gr4_minor            BIGINT           NOT NULL DEFAULT 0, -- Очищено от исходящего НДС 5%/7%/22%!
    expense_gr5_minor           BIGINT           NOT NULL DEFAULT 0,
    lot_lattice_id              TEXT COLLATE "C",
    source_entry_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, lot_lattice_id)  REFERENCES tax_usn_kudir_lot_lattice (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry         (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_usn_kudir_year_date_idx ON tax_usn_kudir_entry (org_id, book_section, tax_year, operation_date, id);

-- =============================================================================
-- 6. Иммутабельная WORM-квитанция запечатанной декларации ФНС, СФР и БФО (ADR-029, ADR-073)
-- Фиксирует полный крипто-провенанс расчёта: федеральный пакет + стек региональных оверлеев,
-- версии движка/XSD/KS AST, точку отсечения знаний, дайджест входов, ячейки и ручные правки!
-- =============================================================================
CREATE TABLE tax_declaration_snapshot (
    id                           TEXT COLLATE "C" NOT NULL,
    org_id                       TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    knd_code                     TEXT COLLATE "C" NOT NULL, -- '1151001' (НДС 5.12), '1152017' (УСН), '1151006', '1151100', '1151111', '1110355', '1169010', '0710099' (БФО 5.11), 'EFS1'
    xsd_version                  TEXT COLLATE "C" NOT NULL,
    period_code                  TEXT COLLATE "C" NOT NULL,
    correction_no                INTEGER          NOT NULL DEFAULT 0 CHECK (correction_no >= 0),
    base_snapshot_id             TEXT COLLATE "C",          -- Ссылка на первичный снимок при уточнённой декларации (correction_no > 0)
    federal_pack_id              TEXT COLLATE "C" NOT NULL REFERENCES regc_package (id),
    federal_pack_sha256          TEXT COLLATE "C" NOT NULL CHECK (federal_pack_sha256 ~ '^[0-9a-f]{64}$'),
    regional_overlays_jcs        TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Отсортированный RFC 8785 JCS массив [{packId, version, manifestSha256, populatedSlots}]
    engine_version               TEXT COLLATE "C" NOT NULL, -- SemVer вычислителя DeclarativeXmlEngine / erp-sdk
    xsd_sha256                   TEXT COLLATE "C" NOT NULL CHECK (xsd_sha256 ~ '^[0-9a-f]{64}$'),
    ks_ast_sha256                TEXT COLLATE "C" NOT NULL CHECK (ks_ast_sha256 ~ '^[0-9a-f]{64}$'),
    knowledge_cutoff_at          BIGINT           NOT NULL, -- Битемпоральный срез НПА и учётных данных (unix_epoch_ms)
    input_snapshot_sha256        TEXT COLLATE "C" NOT NULL CHECK (input_snapshot_sha256 ~ '^[0-9a-f]{64}$'),
    computed_cells_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '{}', -- Рассчитанные строки по данным учёта
    manual_overrides_jcs         TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Аудиторский след ручных корректировок ячеек с автором и причиной
    exported_stale_pack          BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE при выпуске после updatesUntil по INV-REGC-9
    ks_critical_refusal_count    INTEGER          NOT NULL DEFAULT 0 CHECK (ks_critical_refusal_count >= 0),
    ks_warnings_jcs              TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    xml_win1251_vaulter_ref      TEXT COLLATE "C",          -- Проверено в crates/aifina-xml-xsd (обязателен вне DRAFT)
    xml_sha256_hex               TEXT COLLATE "C",
    pdf417_print_vaulter_ref     TEXT COLLATE "C",          -- Сформировано в crates/aifina-render (Typst)
    signed_container_vaulter_ref TEXT COLLATE "C",          -- Запечатанный транспортный контейнер ТКС с ГОСТ УКЭП в Vaulter
    status                       TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT'
        CHECK (status IN ('DRAFT', 'DRAFT_CHECKED', 'READY_FOR_SIGN', 'SIGNED_QUEUED', 'ACCEPTED_BY_AUTHORITY', 'REJECTED')),
    created_at                   BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, base_snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT,
    CHECK (correction_no = 0 OR base_snapshot_id IS NOT NULL),
    CHECK (status = 'DRAFT' OR (xml_win1251_vaulter_ref IS NOT NULL AND xml_sha256_hex IS NOT NULL)),
    -- Подписание физически запрещено при наличии критических ошибок КС ФНС (Приказы № 164@ / № 19@):
    CHECK (status IN ('DRAFT', 'DRAFT_CHECKED', 'REJECTED') OR ks_critical_refusal_count = 0)
);

-- WORM-замок квитанции декларации после выхода из 'DRAFT' (запрет любых DELETE и запрет мутации расчётных/провенанс-полей):
CREATE OR REPLACE FUNCTION fn_worm_freeze_tax_declaration_snapshot()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: DELETE on tax_declaration_snapshot is strictly prohibited'
            USING ERRCODE = '55000';
    END IF;
    IF OLD.status <> 'DRAFT' AND (
        NEW.status = 'DRAFT'
        OR NEW.federal_pack_id <> OLD.federal_pack_id
        OR NEW.federal_pack_sha256 <> OLD.federal_pack_sha256
        OR NEW.regional_overlays_jcs <> OLD.regional_overlays_jcs
        OR NEW.engine_version <> OLD.engine_version
        OR NEW.xsd_sha256 <> OLD.xsd_sha256
        OR NEW.ks_ast_sha256 <> OLD.ks_ast_sha256
        OR NEW.knowledge_cutoff_at <> OLD.knowledge_cutoff_at
        OR NEW.input_snapshot_sha256 <> OLD.input_snapshot_sha256
        OR NEW.computed_cells_jcs <> OLD.computed_cells_jcs
        OR NEW.manual_overrides_jcs <> OLD.manual_overrides_jcs
        OR NEW.exported_stale_pack <> OLD.exported_stale_pack
        OR COALESCE(NEW.xml_sha256_hex, '') <> COALESCE(OLD.xml_sha256_hex, '')
        OR COALESCE(NEW.base_snapshot_id, '') <> COALESCE(OLD.base_snapshot_id, '')
    ) THEN
        RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: tax_declaration_snapshot % is WORM-frozen once status <> DRAFT', OLD.id
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_worm_tax_declaration_snapshot
    BEFORE UPDATE OR DELETE ON tax_declaration_snapshot
    FOR EACH ROW EXECUTE FUNCTION fn_worm_freeze_tax_declaration_snapshot();

-- =============================================================================
-- 6a. Многофайловый состав декларации (НДС 5.12: NO_NDS + NO_NDS.8/9/81/91 с ПризнСвед, ADR-029)
-- =============================================================================
CREATE TABLE tax_declaration_file (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    snapshot_id                 TEXT COLLATE "C" NOT NULL,
    file_role                   TEXT COLLATE "C" NOT NULL
        CHECK (file_role IN (
            'MAIN_NO_NDS', 'SEC8_PURCHASE_BOOK', 'SEC81_PURCHASE_ADD_SHEET',
            'SEC9_SALES_BOOK', 'SEC91_SALES_ADD_SHEET', 'SEC10_JOURNAL_ISSUED',
            'SEC11_JOURNAL_RECEIVED', 'SEC12_NON_PAYER_173_5', 'SINGLE_RETURN_XML'
        )),
    file_id_prefix              TEXT COLLATE "C" NOT NULL, -- 'NO_NDS', 'NO_NDS.8', 'NO_NDS.9', 'NO_NDS.81', 'NO_NDS.91', 'NO_USN', 'UT_UVEDISCHSUM'
    fns_file_id                 TEXT COLLATE "C" NOT NULL, -- Канонический ИдФайл ФНС (до 255 симв. без расширения)
    encoding                    TEXT COLLATE "C" NOT NULL DEFAULT 'windows-1251'
        CHECK (encoding IN ('windows-1251', 'UTF-8')),
    xsd_path                    TEXT COLLATE "C" NOT NULL,
    xsd_sha256                  TEXT COLLATE "C" NOT NULL CHECK (xsd_sha256 ~ '^[0-9a-f]{64}$'),
    prizn_sved                  TEXT COLLATE "C"
        CHECK (prizn_sved IS NULL OR prizn_sved IN ('0', '1')), -- ПризнСвед8/81/9/91 на уточнёнке: '1' = ранее представлены, '0' = актуальная выгрузка
    row_count                   BIGINT           NOT NULL DEFAULT 0 CHECK (row_count >= 0),
    xml_bytes_size              BIGINT           NOT NULL CHECK (xml_bytes_size > 0),
    xml_sha256_hex              TEXT COLLATE "C" NOT NULL CHECK (xml_sha256_hex ~ '^[0-9a-f]{64}$'),
    xml_vaulter_ref             TEXT COLLATE "C" NOT NULL,
    xsd_validated_at            BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, snapshot_id, fns_file_id),
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_decl_file_snapshot_idx ON tax_declaration_file (org_id, snapshot_id, file_role);

-- =============================================================================
-- 6b. Детальный протокол проверки контрольных соотношений KsRuleAst в Dart (ADR-029, ADR-073)
-- =============================================================================
CREATE TABLE tax_ks_finding (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    snapshot_id                 TEXT COLLATE "C" NOT NULL,
    ks_id                       TEXT COLLATE "C" NOT NULL, -- e.g. 'KS-NDS-1_27-R3-EQ-R9', 'KS-ENS-19-NO-DUP-DECL'
    norm_ref                    TEXT             NOT NULL,
    severity                    TEXT COLLATE "C" NOT NULL
        CHECK (severity IN ('critical_refusal', 'audit_risk_warning')),
    verdict                     TEXT COLLATE "C" NOT NULL
        CHECK (verdict IN ('PASSED', 'VIOLATED', 'SKIPPED_WHEN_FALSE')),
    left_value_minor            BIGINT,
    right_value_minor           BIGINT,
    abs_delta_minor             BIGINT,
    tolerance_minor             BIGINT           NOT NULL DEFAULT 0 CHECK (tolerance_minor >= 0),
    cell_refs_jcs               TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    message_ru                  TEXT             NOT NULL,
    evaluated_at                BIGINT           NOT NULL,
    UNIQUE (org_id, snapshot_id, ks_id),
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_ks_finding_violated_idx
    ON tax_ks_finding (org_id, snapshot_id, severity)
    WHERE verdict = 'VIOLATED';

-- =============================================================================
-- 7. Очередь отправки отчётности ТКС (ADR-031)
-- =============================================================================
CREATE TABLE tax_submission_outbox (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    flow_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (flow_kind IN (
            'OUTBOUND_DECLARATION', 'INBOUND_DEMAND_1165050',
            'OUTBOUND_DEMAND_RECEIPT_6D', 'OUTBOUND_VAT_ANSWER_504', 'OUTBOUND_DOCNPNO_503'
        )),
    declaration_snapshot_id     TEXT COLLATE "C",
    adapter_code                TEXT COLLATE "C" NOT NULL
        CHECK (adapter_code IN ('ASTRAL_PLATFORM', 'KONTUR_EXTERN', 'STANDALONE_XML_PDF417')),
    authority_code              TEXT COLLATE "C" NOT NULL, -- ИФНС 4 цифры / ТО СФР / Росстат
    mchd_guid                   TEXT COLLATE "C",
    ukep_signature_id           TEXT COLLATE "C",
    pdo_timestamp               BIGINT,                    -- Юридическая метка ПДО спецоператора (до 23:59)
    sla_receipt_6wd_due_on      TEXT COLLATE "C",          -- Таймер 6 р.д. квитанции п. 5.1 ст. 23 НК (против блока р/с ст. 76!)
    sla_answer_due_on           TEXT COLLATE "C",          -- Таймер 5 р.д. (ст. 88) / 10 р.д. (ст. 93 НК)
    tks_status                  TEXT COLLATE "C" NOT NULL
        CHECK (tks_status IN ('STAGED', 'SENT_PDO', 'RECEIPT_ACKED', 'ACCEPTED_ENTERED', 'REJECTED_FLK', 'EXPORTED_OFFLINE')),
    container_vaulter_ref       TEXT COLLATE "C" NOT NULL, -- Legal Hold >= 6 лет в Vaulter
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, declaration_snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_submission_sla_idx
    ON tax_submission_outbox (org_id, tks_status, sla_receipt_6wd_due_on);

-- =============================================================================
-- 7a. Юридический журнал электронного документооборота ТКС (SENT_PDO -> ACCEPTED_BY_FNS -> ENTERED_AIS_NALOG3)
-- Используется предикатом KsRuleAst docflow_exists(knd, periodKeyExpr, states) по Приказу № ЕД-7-15/19@!
-- =============================================================================
CREATE TABLE tks_docflow (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    snapshot_id                 TEXT COLLATE "C",
    submission_outbox_id        TEXT COLLATE "C",
    knd_code                    TEXT COLLATE "C" NOT NULL,
    period_key                  TEXT COLLATE "C" NOT NULL, -- '2026-Q1', '2026-M03', '2026-Y'
    correction_no               INTEGER          NOT NULL DEFAULT 0 CHECK (correction_no >= 0),
    adapter_code                TEXT COLLATE "C" NOT NULL
        CHECK (adapter_code IN ('ASTRAL_PLATFORM', 'KONTUR_EXTERN', 'STANDALONE_XML_PDF417')),
    authority_kind              TEXT COLLATE "C" NOT NULL
        CHECK (authority_kind IN ('FNS', 'SFR', 'ROSSTAT')),
    authority_code              TEXT COLLATE "C" NOT NULL,
    external_docflow_id         TEXT COLLATE "C",
    docflow_state               TEXT COLLATE "C" NOT NULL
        CHECK (docflow_state IN (
            'STAGED', 'SENT_PDO', 'ACCEPTED_BY_FNS',
            'REJECTED_BY_FNS', 'ENTERED_AIS_NALOG3', 'EXPORTED_OFFLINE'
        )),
    pdo_confirmed_at            BIGINT,                    -- Квитанция ПДО спецоператора (юридический факт представления до 23:59)
    receipt_accepted_at         BIGINT,                    -- Квитанция о приёме / Уведомление об отказе
    entered_ais_at              BIGINT,                    -- Извещение о вводе в АИС «Налог-3»
    rejection_codes_jcs         TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    mchd_guid                   TEXT COLLATE "C",
    ukep_signature_id           TEXT COLLATE "C",
    transport_archive_vaulter_ref TEXT COLLATE "C" NOT NULL, -- Legal Hold >= 6 лет в Vaulter
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tks_docflow_ks_lookup_idx
    ON tks_docflow (org_id, knd_code, period_key, docflow_state);

-- =============================================================================
-- 7b. Входящие Требования ФНС (КНД 1165050): сторожевой таймер 6 р.д. квитанции и 5/10 р.д. ответа ON_OTTRNDS 5.04
-- =============================================================================
CREATE TABLE tks_demand (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    docflow_id                  TEXT COLLATE "C",
    related_snapshot_id         TEXT COLLATE "C",
    demand_knd                  TEXT COLLATE "C" NOT NULL DEFAULT '1165050',
    demand_number               TEXT COLLATE "C" NOT NULL,
    demand_date                 TEXT COLLATE "C" NOT NULL CHECK (length(demand_date) = 10),
    legal_basis_kind            TEXT COLLATE "C" NOT NULL
        CHECK (legal_basis_kind IN ('ART88_VAT_GAP', 'ART88_CAMERAL_OTHER', 'ART93_DOCS_AUDIT', 'ART93_1_COUNTER_CHECK')),
    vat_discrepancy_codes_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Коды ошибок АСК НДС-2 1..9 (вкл. 4(а,б))
    received_via_tks_at         BIGINT           NOT NULL,
    receipt_6wd_due_on          TEXT COLLATE "C" NOT NULL CHECK (length(receipt_6wd_due_on) = 10), -- п. 5.1 ст. 23 НК РФ (защита от блока счёта ст. 76 НК РФ!)
    receipt_acked_at            BIGINT,
    answer_due_on               TEXT COLLATE "C" NOT NULL CHECK (length(answer_due_on) = 10),     -- 5 р.д. п. 3 ст. 88 / 10 р.д. ст. 93 НК РФ
    extension_1125045_sent_at   BIGINT,
    response_format             TEXT COLLATE "C"
        CHECK (response_format IS NULL OR response_format IN ('ON_OTTRNDS_504_1160200', 'ON_DOCNPNO_503', 'AMENDED_RETURN_CORR')),
    demand_state                TEXT COLLATE "C" NOT NULL DEFAULT 'RECEIVED_PENDING_RECEIPT_6WD'
        CHECK (demand_state IN (
            'RECEIVED_PENDING_RECEIPT_6WD', 'RECEIPT_SENT_PREPARING_ANSWER',
            'ANSWER_SENT_COMPLETED', 'OVERDUE_RISK_76NK'
        )),
    demand_pdf_xml_vaulter_ref  TEXT COLLATE "C" NOT NULL,
    answer_vaulter_ref          TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, docflow_id)          REFERENCES tks_docflow              (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, related_snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tks_demand_sla_watchdog_idx
    ON tks_demand (org_id, demand_state, receipt_6wd_due_on, answer_due_on);

-- Парные политики PG 19 ENABLE + FORCE RLS (axg_tenant AS RESTRICTIVE + axg_scope_* AS PERMISSIVE, DDL 00 §4):
CALL axioma.install_paired_force_rls('public', 'tax_declaration_snapshot', 'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tax_declaration_file',     'org_id', NULL, NULL, TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'tax_ks_finding',           'org_id', NULL, NULL, TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'tks_docflow',              'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tks_demand',               'org_id', NULL, NULL, FALSE, FALSE);

-- =============================================================================
-- 8. Двухсубсчётный регистр ЕНС: свободное сальдо 68.90 и резерв 68.90.R (ADR-032)
-- =============================================================================
CREATE TABLE ens_ledger_6890 (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subaccount_code             TEXT COLLATE "C" NOT NULL
        CHECK (subaccount_code IN ('68.90', '68.90.R')),   -- Взносы 69.11 травматизма СФР в 2026 г. изолированы от 68.90!
    movement_kind               TEXT COLLATE "C" NOT NULL
        CHECK (movement_kind IN (
            'ENP_PAYMENT_IN', 'STATUTORY_DUE_ACCRUAL', 'RESERVE_LOCK_1150057',
            'RESERVE_RELEASE_ON_DUE', 'FNS_PENALTY_CHARGE', 'ENS_REFUND_OUT'
        )),
    kbk_20                      TEXT COLLATE "C" NOT NULL, -- ЕНП '18201061201010000510' или 20-значный КБК налога
    kpp                         TEXT COLLATE "C",
    oktmo                       TEXT COLLATE "C",
    ens_window_code             TEXT COLLATE "C",          -- '21/01', '21/11', ..., особое окно '34/13' (30.12)
    statutory_due_date          TEXT COLLATE "C" NOT NULL, -- Перенос обязанности строго на дату срока уплаты (28-е / 5-е)!
    signed_amount_minor         BIGINT           NOT NULL CHECK (signed_amount_minor <> 0), -- >0 пополнение/резерв, <0 обязанность
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    fns_1120502_match_ref       TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX ens_ledger_6890_match_idx
    ON ens_ledger_6890 (org_id, subaccount_code, statutory_due_date, kbk_20, signed_amount_minor);

-- =============================================================================
-- 9. Четырёхпроходная автосверка ЕНС со Справками ФНС КНД 1160082 и 1120502 (ADR-032)
-- =============================================================================
CREATE TABLE ens_reconciliation_run (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    as_of_date                  TEXT COLLATE "C" NOT NULL,
    ion_1166101_request_ref     TEXT COLLATE "C",
    xml_1160082_vaulter_ref     TEXT COLLATE "C" NOT NULL,
    xml_1120502_vaulter_ref     TEXT COLLATE "C",
    local_6890_free_minor       BIGINT           NOT NULL,
    fns_1160082_free_minor      BIGINT           NOT NULL,
    local_6890r_reserved_minor  BIGINT           NOT NULL,
    fns_1160082_reserved_minor  BIGINT           NOT NULL,
    recon_status                TEXT COLLATE "C" NOT NULL
        CHECK (recon_status IN ('MATCHED_EXACT', 'DISCREPANCIES_CLASSIFIED', 'DRAFT_ACTIONS_READY')),
    classified_items_jcs        TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- 5 кодов первопричин (OKTMO_MISMATCH, PENALTY, FIFO, TRANSIT, ASSESSMENT)
    created_at                  BIGINT           NOT NULL,
    CHECK (
        recon_status <> 'MATCHED_EXACT' OR (
            local_6890_free_minor = fns_1160082_free_minor AND
            local_6890r_reserved_minor = fns_1160082_reserved_minor
        )
    )
);
```

---

## 2. Контур ФСБУ 2025–2027 (ФСБУ 6/26/14 ОС и НМА, ФСБУ 25 Аренда без `float`, ФСБУ 28 Инвентаризация)

```sql
-- =============================================================================
-- 1. Инвентарный объект ОС / НМА / ППА / Капвложений (ADR-028)
-- =============================================================================
CREATE TABLE fa_asset (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    asset_class                 TEXT COLLATE "C" NOT NULL
        CHECK (asset_class IN ('FA_01', 'INTANGIBLE_04', 'LEASE_PPA_01_03', 'CAPEX_08', 'LOW_VALUE_OFFBALANCE')),
    inventory_number            TEXT COLLATE "C" NOT NULL,
    name                        TEXT             NOT NULL,
    commissioned_on             TEXT COLLATE "C",
    disposed_on                 TEXT COLLATE "C",
    mol_party_id                TEXT COLLATE "C",
    direction_id                TEXT COLLATE "C",
    nu_amort_bonus_bps          INTEGER          NOT NULL DEFAULT 0 CHECK (nu_amort_bonus_bps IN (0, 1000, 3000)), -- 0% / 10% / 30% ст. 258 НК
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('CAPEX_IN_PROGRESS', 'ACTIVE_DEPRECIATING', 'CONSERVED', 'DISPOSED')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, inventory_number),
    FOREIGN KEY (org_id, mol_party_id) REFERENCES party_party   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 2. Темпоральные ревизии СПИ, ликвидационной стоимости и обесценения (GiST EXCLUDE / T11)
-- =============================================================================
CREATE TABLE fa_asset_revision (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    asset_id                    TEXT COLLATE "C" NOT NULL,
    valid_from                  TEXT COLLATE "C" NOT NULL, -- 'YYYY-MM-DD'
    valid_to                    TEXT COLLATE "C",
    recorded_at                 BIGINT           NOT NULL,
    superseded_by_id            TEXT COLLATE "C" REFERENCES fa_asset_revision (id),
    gross_cost_bu_minor         BIGINT           NOT NULL CHECK (gross_cost_bu_minor >= 0),
    salvage_value_bu_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (salvage_value_bu_minor >= 0 AND salvage_value_bu_minor <= gross_cost_bu_minor),
    impairment_accum_bu_minor   BIGINT           NOT NULL DEFAULT 0 CHECK (impairment_accum_bu_minor >= 0),
    remaining_spi_bu_months     INTEGER          NOT NULL CHECK (remaining_spi_bu_months >= 0),
    gross_cost_nu_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (gross_cost_nu_minor >= 0),
    remaining_spi_nu_months     INTEGER          NOT NULL DEFAULT 0 CHECK (remaining_spi_nu_months >= 0),
    depr_method                 TEXT COLLATE "C" NOT NULL CHECK (depr_method IN ('LINEAR', 'DIMINISHING', 'UNITS_OF_PROD')),
    pbu18_reval_origin          TEXT COLLATE "C" NOT NULL DEFAULT 'pnl_99' CHECK (pbu18_reval_origin IN ('pnl_99', 'oci_83')),
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, asset_id) REFERENCES fa_asset (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Договор аренды / лизинга ФСБУ 25/2018 (дисконтирование ППА/ОА в Decimal, 0 float!)
-- =============================================================================
CREATE TABLE fa_lease_contract (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    contract_id                 TEXT COLLATE "C" NOT NULL,
    ppa_asset_id                TEXT COLLATE "C",
    accounting_mode             TEXT COLLATE "C" NOT NULL
        CHECK (accounting_mode IN ('SHORT_OR_LOW_VALUE_001', 'PPA_UNDISCOUNTED_SME', 'FULL_DISCOUNTED')),
    discount_method             TEXT COLLATE "C" NOT NULL DEFAULT 'MONTHLY_NOMINAL'
        CHECK (discount_method IN ('NONE', 'MONTHLY_NOMINAL', 'DAILY_ACT_365', 'XIRR_EXACT')),
    annual_discount_rate_nano   BIGINT           NOT NULL DEFAULT 0 CHECK (annual_discount_rate_nano >= 0),
    revision_seq                INTEGER          NOT NULL DEFAULT 1 CHECK (revision_seq >= 1), -- Модификация п. 21 ФСБУ 25 без перепроведения!
    commencement_date           TEXT COLLATE "C" NOT NULL,
    lease_end_date              TEXT COLLATE "C" NOT NULL,
    initial_oa_net_minor        BIGINT           NOT NULL DEFAULT 0, -- Приведённая стоимость ОА = Кт 76.07.1 - Дт 76.07.5 - Дт 76.07.9
    initial_ppa_0103_minor      BIGINT           NOT NULL DEFAULT 0,
    unamortized_disc_76075_minor BIGINT          NOT NULL DEFAULT 0,
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('ACTIVE', 'MODIFIED_SUPERSEDED', 'COMPLETED', 'TERMINATED')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, contract_id)  REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, ppa_asset_id) REFERENCES fa_asset     (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. График начисления процентов и погашения аренды ФСБУ 25/2018 (0 коп. остатка на шаге N)
-- =============================================================================
CREATE TABLE fa_lease_schedule (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    lease_contract_id           TEXT COLLATE "C" NOT NULL,
    revision_seq                INTEGER          NOT NULL,
    period_no                   INTEGER          NOT NULL CHECK (period_no >= 1),
    due_date                    TEXT COLLATE "C" NOT NULL,
    opening_oa_net_minor        BIGINT           NOT NULL CHECK (opening_oa_net_minor >= 0),
    payment_net_minor           BIGINT           NOT NULL CHECK (payment_net_minor >= 0),
    payment_vat_minor           BIGINT           NOT NULL DEFAULT 0 CHECK (payment_vat_minor >= 0),
    interest_9102_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (interest_9102_minor >= 0),
    principal_reduction_minor   BIGINT           NOT NULL DEFAULT 0,
    closing_oa_net_minor        BIGINT           NOT NULL CHECK (closing_oa_net_minor >= 0),
    interest_entry_id           TEXT COLLATE "C",
    UNIQUE (org_id, lease_contract_id, revision_seq, period_no),
    FOREIGN KEY (org_id, lease_contract_id) REFERENCES fa_lease_contract (org_id, id) ON DELETE RESTRICT,
    CHECK (opening_oa_net_minor + interest_9102_minor - payment_net_minor = closing_oa_net_minor)
);

-- =============================================================================
-- 5. Инвентаризационная ведомость ФСБУ 28/2023 (срез без остановки склада, пересортица БУ != НУ)
-- =============================================================================
CREATE TABLE inv_stocktake_doc (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    mol_party_id                TEXT COLLATE "C" NOT NULL,
    stocktake_reason            TEXT COLLATE "C" NOT NULL
        CHECK (stocktake_reason IN ('ANNUAL_MANDATORY', 'MOL_CHANGE', 'THEFT_DAMAGE', 'REORG_LIQUIDATION')),
    snapshot_movement_seq       BIGINT           NOT NULL, -- Приведение скана к моменту среза без заморозки отгрузок!
    counted_on                  TEXT COLLATE "C" NOT NULL,
    surplus_bu_minor            BIGINT           NOT NULL DEFAULT 0,
    surplus_nu_250_minor        BIGINT           NOT NULL DEFAULT 0, -- В НУ полный доход излишка без зачёта пересортицы (п. 20 ст. 250 НК)!
    shortage_natural_loss_minor BIGINT           NOT NULL DEFAULT 0,
    shortage_above_norm_minor   BIGINT           NOT NULL DEFAULT 0,
    restore_vat_on_shortage     BOOLEAN          NOT NULL DEFAULT FALSE, -- По умолчанию FALSE (ВАС РФ № 3943/11)
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('COUNTING', 'COMMISSION_SIGNED', 'POSTED_94')),
    posted_entry_id             TEXT COLLATE "C",
    vaulter_inv_act_ref         TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, mol_party_id)    REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
```

---

## 3. Банк, Эквайринг `57.03`, Приказ Минфина № 58н и Казначейство (`ADR-038..040`, `ADR-069`)

```sql
-- =============================================================================
-- 1. Банковские подключения OpenAPI (Топ-6 РФ поверх Proxyma mTLS ГОСТ / ЦБ ФАПИ)
-- =============================================================================
CREATE TABLE bnk_connection (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    provider_code               TEXT COLLATE "C" NOT NULL
        CHECK (provider_code IN ('TBANK', 'SBER', 'ALFA', 'TOCHKA', 'VTB', 'MODULBANK', 'CBR_OPENAPI', 'OFFLINE_FILE_1C_ISO')),
    account_20                  TEXT COLLATE "C" NOT NULL CHECK (length(account_20) = 20),
    bik_9                       TEXT COLLATE "C" NOT NULL CHECK (length(bik_9) = 9),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    gl_account_version_id       TEXT COLLATE "C" NOT NULL, -- 51 / 52 / 55.04 / 55.ИГК
    is_earmarked_igk            BOOLEAN          NOT NULL DEFAULT FALSE, -- Исключает целевой спецсчёт 44-ФЗ/223-ФЗ из Free Cash B_0!
    igk_contract_id             TEXT COLLATE "C",
    is_ausn_authorized_bank     BOOLEAN          NOT NULL DEFAULT FALSE, -- Синхронизация разметки АУСН до 7-го числа!
    proxyma_secret_ref          TEXT COLLATE "C",          -- 0 паролей/ключей списания в БД AiFina
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('ACTIVE', 'TOKEN_EXPIRED', 'DISABLED')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, account_20, bik_9),
    FOREIGN KEY (org_id, gl_account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, igk_contract_id)       REFERENCES cat_contract        (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 2. Операции банковской выписки со слотом близнецов dedup_slot_key (ADR-038)
-- =============================================================================
CREATE TABLE bnk_statement_tx (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    settlement_state            TEXT COLLATE "C" NOT NULL
        CHECK (settlement_state IN ('PENDING_HOLD', 'POSTED_SETTLED')), -- PENDING_HOLD не даёт проводок по 51/52!
    provider_tx_id              TEXT COLLATE "C",
    provider_tx_id_mutable      BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE для ночных вебхуков Т-Банка 22:00-03:00
    econ_fp_sha256              TEXT COLLATE "C" NOT NULL, -- SHA256(acct_20|value_date|dir|minor|cp_acc:cp_inn|lstripZeros(doc_no))
    dedup_slot_key              TEXT COLLATE "C",          -- SHA256(econ_fp || '|' || occurrence_seq) для защиты парных платежей («близнецов»)!
    value_date                  TEXT COLLATE "C" NOT NULL, -- 'YYYY-MM-DD'
    direction                   TEXT COLLATE "C" NOT NULL CHECK (direction IN ('IN', 'OUT')),
    amount_minor                BIGINT           NOT NULL CHECK (amount_minor > 0),
    doc_no_norm                 TEXT COLLATE "C" NOT NULL,
    counterparty_inn            TEXT COLLATE "C",
    counterparty_kpp            TEXT COLLATE "C",
    counterparty_account_20     TEXT COLLATE "C",
    counterparty_bik_9          TEXT COLLATE "C",
    untrusted_purpose_raw       TEXT             NOT NULL, -- Изолируется PUA-Spotlighting перед подачей в LLM (ADR-065)
    qrc_or_sbp_trx_id           TEXT COLLATE "C",          -- 32 симв. СБП / 36 симв. Цифровой рубль
    rrn_code                    TEXT COLLATE "C",
    ausn_tax_markup             TEXT COLLATE "C" CHECK (ausn_tax_markup IS NULL OR ausn_tax_markup IN ('TAXABLE_INC', 'TAXABLE_EXP', 'NON_TAXABLE')),
    journal_entry_id            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, connection_id)    REFERENCES bnk_connection    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX bnk_tx_immutable_provider_uq
    ON bnk_statement_tx (org_id, connection_id, provider_tx_id)
    WHERE provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable;
CREATE UNIQUE INDEX bnk_tx_settled_dedup_slot_uq
    ON bnk_statement_tx (org_id, connection_id, dedup_slot_key)
    WHERE settlement_state = 'POSTED_SETTLED' AND dedup_slot_key IS NOT NULL;

-- =============================================================================
-- 3. Пакетная 2-ступенчатая сверка эквайринга и СБП на счёте 57.03 (425-ФЗ НДС 22% vs СБП, ADR-039)
-- =============================================================================
CREATE TABLE bnk_acquiring_batch (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    channel_kind                TEXT COLLATE "C" NOT NULL
        CHECK (channel_kind IN ('CARD_ACQUIRING_22VAT', 'SBP_NSPK_EXEMPT', 'DIGITAL_RUBLE')),
    merchant_terminal_id        TEXT COLLATE "C" NOT NULL,
    settlement_tx_id            TEXT COLLATE "C",          -- Выплата на счёт 51
    gross_sales_minor           BIGINT           NOT NULL CHECK (gross_sales_minor >= 0),
    gross_refunds_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (gross_refunds_minor >= 0),
    bank_fee_total_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (bank_fee_total_minor >= 0),
    bank_fee_vat22_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (bank_fee_vat22_minor >= 0), -- С 01.01.2026 НДС 22% на карточный эквайринг!
    net_payout_minor            BIGINT           NOT NULL,
    match_mode                  TEXT COLLATE "C" NOT NULL
        CHECK (match_mode IN ('SLIP_EXACT_RRN_QRC', 'SUBSET_SUM_PROVISIONAL', 'MATCHED_5703_FINAL', 'DISCREPANCY_HOLD')),
    fee_upd_invoice_id          TEXT COLLATE "C",          -- Сводный СФ/УПД банка на комиссию (Дт 19.04 Кт 76.09)
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, connection_id)    REFERENCES bnk_connection   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (channel_kind = 'SBP_NSPK_EXEMPT' AND bank_fee_vat22_minor = 0) OR
        (channel_kind <> 'SBP_NSPK_EXEMPT')
    ),
    CHECK (gross_sales_minor - gross_refunds_minor - bank_fee_total_minor = net_payout_minor)
);

-- =============================================================================
-- 4. Исходящее платёжное поручение по 762-П и Приказу Минфина № 58н (ADR-038, ai_forbidden!)
-- =============================================================================
CREATE TABLE bnk_payment_order_58n (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    payment_request_id          TEXT COLLATE "C",
    order_number                TEXT COLLATE "C" NOT NULL,
    order_date                  TEXT COLLATE "C" NOT NULL,
    payment_kind                TEXT COLLATE "C" NOT NULL
        CHECK (payment_kind IN ('COMMERCIAL', 'BUDGET_ENP_58N', 'BUDGET_SFR_TRAUMA_6911', 'SALARY_762P', 'FSSP_GARNISHMENT', 'GOV_IGK')),
    amount_minor                BIGINT           NOT NULL CHECK (amount_minor > 0),
    vat_amount_minor            BIGINT           NOT NULL DEFAULT 0 CHECK (vat_amount_minor >= 0),
    payee_party_id              TEXT COLLATE "C" NOT NULL,
    payee_inn                   TEXT COLLATE "C" NOT NULL,
    payee_kpp                   TEXT COLLATE "C" NOT NULL, -- Для ЕНП строго '770701001' по Приказу № 58н!
    payee_account_20            TEXT COLLATE "C" NOT NULL,
    payee_bik_9                 TEXT COLLATE "C" NOT NULL,
    field_20_income_code        TEXT COLLATE "C" CHECK (field_20_income_code IS NULL OR field_20_income_code IN ('1', '2', '3', '4', '5')),
    field_21_priority           TEXT COLLATE "C" NOT NULL DEFAULT '5' CHECK (field_21_priority IN ('1', '2', '3', '4', '5')),
    field_22_uin_or_igk         TEXT COLLATE "C" NOT NULL DEFAULT '0', -- Строго '0' либо 20/25 знаков УИН/ИГК (пустая строка запрещена!)
    field_24_purpose            TEXT             NOT NULL, -- Включает //ВЗС//руб-коп// при удержаниях по 229-ФЗ
    field_101_payer_status      TEXT COLLATE "C",          -- '01' для ЕНП, '08' для СФР 69.11
    field_102_payer_kpp         TEXT COLLATE "C",          -- Для ЕНП за себя по Приказу № 58н строго '0'!
    field_104_kbk               TEXT COLLATE "C",
    field_105_oktmo             TEXT COLLATE "C",          -- Для ЕНП по Приказу № 58н строго '0'!
    third_party_payer_jcs       TEXT COLLATE "C",          -- Реквизит «Фактический плательщик» при оплате ЕНП за 3-е лицо
    preflight_76nk_zsk_npd_ok   BOOLEAN          NOT NULL DEFAULT FALSE,
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('DRAFT', 'VALIDATED_58N', 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK', 'EXECUTED_SETTLED', 'CANCELLED')),
    created_by_human_id         TEXT COLLATE "C" NOT NULL, -- 3-барьерный запрет ИИ на исполнение платежей (ADR-040)
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, connection_id)  REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payee_party_id) REFERENCES party_party    (org_id, id) ON DELETE RESTRICT,
    -- Аппаратно-схемный инвариант Приказа Минфина № 58н для ЕНП за себя:
    CHECK (
        payment_kind <> 'BUDGET_ENP_58N' OR third_party_payer_jcs IS NOT NULL OR (
            field_101_payer_status = '01' AND
            field_102_payer_kpp = '0' AND
            field_105_oktmo = '0' AND
            payee_kpp = '770701001' AND
            field_104_kbk = '18201061201010000510'
        )
    )
);

-- =============================================================================
-- 5. Заявка Казначейства (SOLO_FASTTRACK / CONTROLLED_MATRIX + антифрод BEC, ADR-040)
-- =============================================================================
CREATE TABLE trs_payment_request (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    treasury_mode               TEXT COLLATE "C" NOT NULL CHECK (treasury_mode IN ('SOLO_FASTTRACK', 'CONTROLLED_MATRIX')),
    direction_id                TEXT COLLATE "C",
    article_id                  TEXT COLLATE "C" NOT NULL,
    payee_party_id              TEXT COLLATE "C" NOT NULL,
    contract_id                 TEXT COLLATE "C",
    planned_pay_date            TEXT COLLATE "C" NOT NULL,
    amount_minor                BIGINT           NOT NULL CHECK (amount_minor > 0),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    priority_bucket             TEXT COLLATE "C" NOT NULL CHECK (priority_bucket IN ('P0_TAX_SALARY', 'P1_CRITICAL_VENDOR', 'P2_REGULAR', 'P3_DEFERABLE')),
    bec_quarantine_hold         BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE при новом р/с по известному ИНН без УКЭП (ADR-037)!
    authz_approval_id           TEXT COLLATE "C",          -- Ссылка на двухключевой акцепт authz_approval (SoD «4 глаза»)
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('DRAFT', 'PENDING_APPROVAL', 'BEC_HOLD', 'APPROVED_IN_CALENDAR', 'ORDERED_TO_BANK', 'PAID', 'REJECTED')),
    created_by                  TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, direction_id)   REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)     REFERENCES ref_article   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payee_party_id) REFERENCES party_party   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)    REFERENCES cat_contract  (org_id, id) ON DELETE RESTRICT,
    CHECK (status NOT IN ('APPROVED_IN_CALENDAR', 'ORDERED_TO_BANK') OR NOT bec_quarantine_hold)
);

-- =============================================================================
-- 6. Снимок 30/90-дневного квантильного прогноза кассовых разрывов P10/P50/P90 (ADR-040)
-- =============================================================================
CREATE TABLE trs_cash_forecast_snap (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    generated_on                TEXT COLLATE "C" NOT NULL,
    horizon_days                INTEGER          NOT NULL CHECK (horizon_days IN (30, 90)),
    free_cash_b0_minor          BIGINT           NOT NULL, -- Строго БЕЗ целевых остатков 55.ИГК и за минусом резерва ЕНС!
    earmarked_igk_excluded_minor BIGINT          NOT NULL DEFAULT 0,
    ens_upcoming_reserve_minor  BIGINT           NOT NULL DEFAULT 0,
    min_balance_p10_minor       BIGINT           NOT NULL, -- Пессимистичный квантиль P10 (детектор кассового разрыва < 0)
    min_balance_p50_minor       BIGINT           NOT NULL,
    min_balance_p90_minor       BIGINT           NOT NULL,
    first_cash_gap_date         TEXT COLLATE "C",          -- Первая дата, где P10 < 0
    daily_series_jcs            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL
);
```

---

## 4. Первичные документы РФ (`N(26.11)`), ЮЗЭДО, ГОСТ УКЭП `CAdES-X Long` и МЧД `003` (`ADR-033..037`)

```sql
-- =============================================================================
-- 1. Шапка первичного документа РФ 2026+ (12 видов, стык кварталов, 402-ФЗ Legal Hold)
-- =============================================================================
CREATE TABLE doc_primary_header (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    doc_header_id               TEXT COLLATE "C" NOT NULL,
    primary_kind                TEXT COLLATE "C" NOT NULL
        CHECK (primary_kind IN (
            'INVOICE_501', 'UPD_503', 'UKD_502', 'UKD_501_LEGACY', 'PAPER_TORG12', 'PAPER_ACT',
            'ETRN_2026', 'CASH_PKO_KO1', 'CASH_RKO_KO2', 'ADVANCE_REPORT_AO1', 'RECONCILIATION_ACT', 'ACCOUNTING_MEMO'
        )),
    upd_status_code             TEXT COLLATE "C" CHECK (upd_status_code IS NULL OR upd_status_code IN ('1', '2')),
    fdop_circumstance_code      TEXT COLLATE "C",          -- '00005' при передаче на склад FBO без реализации (ADR-043)
    document_date               TEXT COLLATE "C" NOT NULL, -- 1. Дата составления
    economic_date               TEXT COLLATE "C" NOT NULL, -- 2. Дата отгрузки / фактической приёмки ДатаПрин (стык кварталов!)
    posted_at                   BIGINT,                    -- 3. Момент записи в fin_journal_entry
    deal_fingerprint_sha256     TEXT COLLATE "C" NOT NULL, -- Дедупликация Скан <-> ЭДО (0 двойных проводок!)
    net_total_minor             BIGINT           NOT NULL,
    vat_total_minor             BIGINT           NOT NULL,
    gross_total_minor           BIGINT           NOT NULL CHECK (net_total_minor + vat_total_minor = gross_total_minor),
    archive_retention_category  TEXT COLLATE "C" NOT NULL DEFAULT 'STD_5Y'
        CHECK (archive_retention_category IN ('STD_5Y', 'INSURANCE_6Y', 'FA_5Y_POST_EXIT', 'LOSS_CARRY_15Y', 'HR_50Y', 'HR_75Y')),
    retention_until_date        TEXT COLLATE "C" NOT NULL,
    vaulter_pdfa_ref            TEXT COLLATE "C",          -- PDF/A-3u из crates/aifina-render (<30ms p99 Typst)
    last_fns_93nk_submitted_at  BIGINT,                    -- Защита от повторного истребования по п. 5 ст. 93 НК РФ
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, doc_header_id) REFERENCES doc_header (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX doc_primary_dedup_idx ON doc_primary_header (org_id, deal_fingerprint_sha256);

-- =============================================================================
-- 2. Строка первичного документа в точности N(26.11) Таблицы ФНС № 970 (0 float!)
-- =============================================================================
CREATE TABLE doc_primary_line (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    primary_header_id           TEXT COLLATE "C" NOT NULL,
    line_no                     INTEGER          NOT NULL CHECK (line_no >= 1),
    item_variant_id             TEXT COLLATE "C",
    raw_description             TEXT             NOT NULL,
    okei_code                   TEXT COLLATE "C" NOT NULL,
    -- В PG 19: NUMERIC(28, 0); в SQLite STRICT: TEXT (знаковая десятичная строка BigInt масштаба 10^11):
    qty_scaled_11               NUMERIC(28, 0)   NOT NULL,
    price_scaled_11             NUMERIC(28, 0)   NOT NULL,
    net_minor                   BIGINT           NOT NULL,
    vat_rate_code               TEXT COLLATE "C" NOT NULL, -- '22%', '22/122', '10%', '7%', '5%', '0%', 'WITHOUT_VAT', '20%_ARCHIVE'
    vat_minor                   BIGINT           NOT NULL,
    gross_minor                 BIGINT           NOT NULL CHECK (net_minor + vat_minor = gross_minor),
    vat_treatment               TEXT COLLATE "C" NOT NULL
        CHECK (vat_treatment IN ('DEDUCTIBLE_19', 'INCLUDED_IN_COST', 'DISTRIBUTABLE_170')), -- Авто INCLUDED_IN_COST на УСН 5%/7%!
    country_origin_code         TEXT COLLATE "C",
    customs_gtd_or_rnpt         TEXT COLLATE "C",          -- 25-29 символов РНПТ
    marking_mode                TEXT COLLATE "C" NOT NULL DEFAULT 'NONE' CHECK (marking_mode IN ('NONE', 'OSU_GTIN', 'KIZ_PIECE')),
    ocr_bbox_json               TEXT COLLATE "C",
    UNIQUE (org_id, primary_header_id, line_no),
    FOREIGN KEY (org_id, primary_header_id) REFERENCES doc_primary_header (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Мультиоператорный конверт ЮЗЭДО (Диадок V8 / СБИС 4-tuple / ГИС ЭПД + УС 2027-01-11)
-- =============================================================================
CREATE TABLE doc_edo_envelope (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    primary_header_id           TEXT COLLATE "C",
    provider_code               TEXT COLLATE "C" NOT NULL CHECK (provider_code IN ('DIADOC', 'SABY', 'GIS_EPD', 'OFFLINE_ZIP')),
    box_id                      TEXT COLLATE "C" NOT NULL,
    external_message_id         TEXT COLLATE "C" NOT NULL,
    external_entity_id          TEXT COLLATE "C" NOT NULL,
    is_roaming                  BOOLEAN          NOT NULL DEFAULT FALSE, -- При TRUE: 1 юридический комплект = 1 конверт!
    direction                   TEXT COLLATE "C" NOT NULL CHECK (direction IN ('INBOUND', 'OUTBOUND')),
    universal_msg_code          TEXT COLLATE "C" CHECK (universal_msg_code IS NULL OR universal_msg_code IN ('1999', '2007', '2999', '3999', '4002', '4003', 'BLRAPN')),
    edo_state                   TEXT COLLATE "C" NOT NULL
        CHECK (edo_state IN (
            'IN_RECEIVED_RAW', 'IN_ACK_1999', 'IN_HOLD_MCHD_2007', 'IN_CLARIFY_2999',
            'IN_REJECT_3999', 'COMPLETED_SIGNED_BOTH', 'QUARANTINED_BY_OPERATOR'
        )),
    xml_vaulter_node_ref        TEXT COLLATE "C" NOT NULL, -- Скачивается из СБИС синхронно до сдвига курсора (защита от TTL 30 дн.)!
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, provider_code, box_id, external_message_id, external_entity_id),
    FOREIGN KEY (org_id, primary_header_id) REFERENCES doc_primary_header (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. Архивная подпись ГОСТ Р 34.10-2012 (Split CAdES-BES -> CAdES-X Long Type 1 -> CAdES-A)
-- =============================================================================
CREATE TABLE doc_ukep_signature (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    target_kind                 TEXT COLLATE "C" NOT NULL CHECK (target_kind IN ('EDO_ENVELOPE', 'TAX_DECLARATION', 'PII_DESTRUCTION_ACT', 'DEMAND_93NK')),
    target_id                   TEXT COLLATE "C" NOT NULL,
    cades_profile               TEXT COLLATE "C" NOT NULL
        CHECK (cades_profile IN ('CADES_BES_STAGED_OFFLINE', 'CADES_X_LONG_TYPE1', 'CADES_A_ARCHIVAL')),
    streebog256_digest_hex      TEXT COLLATE "C" NOT NULL,
    cert_serial_hex             TEXT COLLATE "C" NOT NULL,
    signer_inn_12_or_10         TEXT COLLATE "C" NOT NULL,
    signer_pii_subject_id       TEXT COLLATE "C",          -- ФИО и СНИЛС подписанта изолированы в pii_vault_subject!
    mchd_guid                   TEXT COLLATE "C",
    trusted_tsp_gen_time        BIGINT,
    tsp_cert_expires_at         BIGINT,                    -- За 90 дней до этой даты ArchivalRestamperJob накладывает CAdES-A!
    cms_vaulter_node_ref        TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, signer_pii_subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX doc_ukep_restamp_due_idx
    ON doc_ukep_signature (tsp_cert_expires_at)
    WHERE cades_profile = 'CADES_X_LONG_TYPE1' AND tsp_cert_expires_at IS NOT NULL;

-- =============================================================================
-- 5. Журнал 7-шаговых проверок МЧД 003 EMCHD_1 в ЦПРР ФНС (TTL = 0 для ACTIVE!, ADR-035)
-- =============================================================================
CREATE TABLE doc_mchd_cache (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    mchd_guid                   TEXT COLLATE "C" NOT NULL,
    issuer_inn                  TEXT COLLATE "C" NOT NULL, -- Обязательный 3-кортеж ЦПРР ФНС с 2025-06-01
    representative_inn          TEXT COLLATE "C" NOT NULL,
    representative_pii_id       TEXT COLLATE "C",
    esnsi_powers_jcs            TEXT COLLATE "C" NOT NULL,
    max_deal_amount_minor       BIGINT,
    valid_from                  BIGINT           NOT NULL,
    valid_to                    BIGINT           NOT NULL,
    cprr_status                 TEXT COLLATE "C" NOT NULL
        CHECK (cprr_status IN ('ACTIVE_VERIFIED_NOW', 'REVOCATION_PENDING', 'REVOKED')),
    cache_reusable_forever      BOOLEAN          NOT NULL DEFAULT FALSE,
    emchd_xml_vaulter_ref       TEXT COLLATE "C" NOT NULL,
    checked_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, representative_pii_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    -- Инвариант ADR-035: статус ACTIVE никогда не кэшируется (cache_reusable_forever разрешён ТОЛЬКО для REVOKED)!
    CHECK (NOT cache_reusable_forever OR cprr_status = 'REVOKED')
);
CREATE INDEX doc_mchd_tuple_idx ON doc_mchd_cache (org_id, mchd_guid, issuer_inn, representative_inn);

-- =============================================================================
-- 6. Трёхступенчатая память сопоставления номенклатуры поставщиков (OCR / ЭДО -> SKU/Счёт)
-- =============================================================================
CREATE TABLE doc_supplier_item_map (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    supplier_party_id           TEXT COLLATE "C" NOT NULL,
    supplier_sku_or_gtin        TEXT COLLATE "C",
    raw_name_blake3_hex         TEXT COLLATE "C" NOT NULL,
    okei_group_code             TEXT COLLATE "C" NOT NULL,
    mapped_item_variant_id      TEXT COLLATE "C",
    mapped_account_version_id   TEXT COLLATE "C" NOT NULL, -- 10.01 / 20.01 / 26 / 41.01 / 44.01
    mapped_article_id           TEXT COLLATE "C",
    confirm_streak_count        INTEGER          NOT NULL DEFAULT 1 CHECK (confirm_streak_count >= 0),
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, supplier_party_id, raw_name_blake3_hex, okei_group_code),
    FOREIGN KEY (org_id, supplier_party_id)         REFERENCES party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, mapped_account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT
);
```
