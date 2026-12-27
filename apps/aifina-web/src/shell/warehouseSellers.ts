import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';
import {parseIntStr, type WireMoney} from './warehouseStock';

export const WAREHOUSE_SELLERS_SCREEN_ID = 'aifina.warehouse_marketplace.sellers';
export const WAREHOUSE_SELLERS_ACTION_ID = 'compare_sales';
export const SELLERS_REPORT_LIST_VIEW_KEY = 'sellers.report.list';
export const SELLERS_REPORT_VIEW_KEY = 'sellers.report.get';
export const WAREHOUSE_SELLERS_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник списка кабинетов и отчётов площадок не подключён. Оболочка раздела возвращает section_page; сервер поддерживает только точечное чтение sellers.report.get по паре cabinetId + externalReportId.';
export const WAREHOUSE_SELLERS_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра отчётов продавца (требуется sellers.report.read).';
export const WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE =
  'Доступ к основанию возврата или выплаты запрещён. Показан только разрешённый уровень без прежних полей.';
export const WAREHOUSE_SELLERS_DIRECTION_MISMATCH_MESSAGE =
  'Ответ другого кабинета или организации отклонён. Текущая сверка не изменена.';
export const WAREHOUSE_SELLERS_INCOMPLETE_NOTE =
  'Последняя страница отчёта ещё не подтверждена. Итог и проведение остаются закрытыми.';
export const WAREHOUSE_SELLERS_EMPTY_MESSAGE =
  'Для выбранного кабинета нет доступных отчётов продавца.';
export const WAREHOUSE_SELLERS_REVOKED_MESSAGE =
  'Права доступа изменились. Прежние данные площадки закрыты; войдите заново для проверки допуска.';
export const WAREHOUSE_SELLERS_READONLY_NOTE =
  'Режим сверки: чтение отчёта и выплат не создаёт повторных проведений. Права sellers.report.ingest_stage и sellers.report.post проверяются отдельно.';

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;

const SERVICE_OPS = new Set(['LOGISTICS', 'STORAGE', 'ACQUIRING', 'PENALTY', 'CHARGEBACK', 'CARRY_FORWARD']);
const TRANSFER_OPS = new Set(['TRANSFER', 'WAREHOUSE_TRANSFER', 'FBO_TRANSFER', 'STOCK_TRANSFER']);

export function buildSellerReportListPath(req: Pick<SellerReportListRequest, 'cabinetId' | 'cursor' | 'limit'> = {}): string {
  const filters: Record<string, unknown> = {};
  if (req.cabinetId) filters['cabinetId'] = req.cabinetId;
  if (req.cursor) filters['cursor'] = req.cursor;
  if (req.limit !== undefined) filters['limit'] = req.limit;
  return `/api/v1/metadata/views/${SELLERS_REPORT_LIST_VIEW_KEY}?filters=${encodeURIComponent(JSON.stringify(filters))}`;
}

export function buildSellerReportViewPath(cabinetId: string, externalReportId: string): string {
  const filters = JSON.stringify({cabinetId, externalReportId});
  return `/api/v1/metadata/views/${SELLERS_REPORT_VIEW_KEY}?filters=${encodeURIComponent(filters)}`;
}

export type SellerReportLine = {
  readonly id: string;
  readonly fingerprint: string;
  readonly operation: string;
  readonly buyerSegment?: string;
  readonly qtyMicro: string;
  readonly netForPay: WireMoney;
  readonly paymentStatus?: string | null;
  readonly bankOrderDate?: string | null;
  readonly originLineId?: string | null;
  readonly documentRef?: string | null;
};

export type SellerPayoutEvidence = {
  readonly bankStatementRowId: string;
  readonly journalEntryId: string;
};

export type SellerPayoutSummary = {
  readonly expected: WireMoney;
  readonly settled: WireMoney;
  readonly residual: WireMoney;
  readonly status: string;
  readonly evidence: readonly SellerPayoutEvidence[];
};

export type SellerReportSummary = {
  readonly aggregateId: string;
  readonly orgId: string;
  readonly cabinetId: string;
  readonly externalReportId: string;
  readonly postingStatus: string;
  readonly controlForPay: WireMoney;
  readonly calculatedLinesNet: WireMoney;
  readonly reconciliationDelta: WireMoney;
  readonly documentId?: string | null;
  readonly journalEntryId?: string | null;
  readonly periodStart?: string;
  readonly periodEnd?: string;
  readonly pageAcknowledged: boolean;
  readonly nextCursor?: string | null;
  readonly complete: boolean;
  readonly lines: readonly SellerReportLine[];
  readonly payout: SellerPayoutSummary;
  readonly permissionsVersion?: string;
  readonly canRead: boolean;
  readonly canIngestStage: boolean;
  readonly canPost: boolean;
};

export type SellerReportListItem = {
  readonly aggregateId: string;
  readonly orgId: string;
  readonly cabinetId: string;
  readonly cabinetLabel: string;
  readonly externalReportId: string;
  readonly postingStatus: string;
  readonly payoutStatus: string;
  readonly periodStart?: string;
  readonly periodEnd?: string;
};

export type SellerReportListRequest = {
  readonly orgId: string;
  readonly cabinetId?: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type SellerReportListResponse = {
  readonly orgId: string;
  readonly permissionsVersion?: string;
  readonly canRead: boolean;
  readonly canIngestStage: boolean;
  readonly canPost: boolean;
  readonly allowedCabinets: readonly {readonly id: string; readonly label: string}[];
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly items: readonly SellerReportListItem[];
};

export type SellerReportReadRequest = {
  readonly orgId: string;
  readonly cabinetId: string;
  readonly externalReportId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type SellerReportStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export type SellerReportReconciliation = {
  readonly currency: string;
  readonly salesMinor: string;
  readonly returnsMinor: string;
  readonly commissionMinor: string;
  readonly servicesMinor: string;
  readonly otherNetMinor: string;
  readonly calculatedNetMinor: string;
  readonly payoutSettledMinor: string;
  readonly payoutResidualMinor: string;
  readonly reportStatus: string;
  readonly payoutStatus: string;
  readonly transferLinesExcluded: number;
  readonly complete: boolean;
};

function readWireMoney(value: unknown): WireMoney | null {
  if (!value || typeof value !== 'object') return null;
  const rec = value as Record<string, unknown>;
  if (typeof rec['minor'] !== 'string' || typeof rec['currency'] !== 'string') return null;
  if (parseIntStr(rec['minor']) === null || !rec['currency'].trim()) return null;
  return {minor: rec['minor'], currency: rec['currency']};
}

export function isTransferLine(line: Pick<SellerReportLine, 'operation'>): boolean {
  return TRANSFER_OPS.has(line.operation.toUpperCase());
}

/**
 * Parses the live `GET /api/v1/metadata/views/sellers.report.list` payload (either
 * wrapped in `{ data, meta }` SuccessEnvelope or raw `seller_reports::list()` JSON).
 */
export function parseSellerReportListResponse(
  raw: unknown,
  fallbackOrgId = '',
): SellerReportListResponse | null {
  if (!raw || typeof raw !== 'object') return null;
  const root = raw as Record<string, unknown>;
  const data = (root['data'] && typeof root['data'] === 'object'
    ? root['data']
    : root) as Record<string, unknown>;
  const meta = (root['meta'] && typeof root['meta'] === 'object'
    ? root['meta']
    : null) as Record<string, unknown> | null;
  const orgId = typeof data['orgId'] === 'string' && data['orgId'].trim()
    ? data['orgId'].trim()
    : fallbackOrgId;
  if (!orgId) return null;
  const permissionsVersion = typeof data['permissionsVersion'] === 'string' && data['permissionsVersion'].trim()
    ? data['permissionsVersion'].trim()
    : (typeof meta?.['policyEpoch'] === 'number' && Number.isInteger(meta['policyEpoch']) && meta['policyEpoch'] >= 0
      ? `p${meta['policyEpoch']}`
      : undefined);

  const rawCabs = Array.isArray(data['allowedCabinets']) ? data['allowedCabinets'] : [];
  const allowedCabinets: {readonly id: string; readonly label: string}[] = [];
  for (const row of rawCabs) {
    if (!row || typeof row !== 'object') continue;
    const c = row as Record<string, unknown>;
    const id = typeof c['id'] === 'string' ? c['id'].trim() : '';
    if (!id) continue;
    const label = typeof c['label'] === 'string' && c['label'].trim() ? c['label'].trim() : id;
    allowedCabinets.push({id, label});
  }

  const rawItems = Array.isArray(data['items']) ? data['items'] : [];
  const items: SellerReportListItem[] = [];
  for (const row of rawItems) {
    if (!row || typeof row !== 'object') continue;
    const r = row as Record<string, unknown>;
    const aggregateId = typeof r['aggregateId'] === 'string' ? r['aggregateId'].trim() : '';
    const cabinetId = typeof r['cabinetId'] === 'string' ? r['cabinetId'].trim() : '';
    const externalReportId = typeof r['externalReportId'] === 'string' ? r['externalReportId'].trim() : '';
    if (!aggregateId || !cabinetId || !externalReportId) continue;
    const rowOrgId = typeof r['orgId'] === 'string' && r['orgId'].trim() ? r['orgId'].trim() : orgId;
    items.push({
      aggregateId,
      orgId: rowOrgId,
      cabinetId,
      cabinetLabel: typeof r['cabinetLabel'] === 'string' && r['cabinetLabel'].trim() ? r['cabinetLabel'].trim() : cabinetId,
      externalReportId,
      postingStatus: typeof r['postingStatus'] === 'string' ? r['postingStatus'] : 'INGESTED',
      payoutStatus: typeof r['payoutStatus'] === 'string' ? r['payoutStatus'] : 'AWAITING_RECEIPT',
      ...(typeof r['periodStart'] === 'string' ? {periodStart: r['periodStart']} : {}),
      ...(typeof r['periodEnd'] === 'string' ? {periodEnd: r['periodEnd']} : {}),
    });
  }

  return {
    orgId,
    ...(permissionsVersion ? {permissionsVersion} : {}),
    canRead: data['canRead'] === true,
    canIngestStage: data['canIngestStage'] === true,
    canPost: data['canPost'] === true,
    allowedCabinets,
    complete: data['complete'] !== false,
    nextCursor: typeof data['nextCursor'] === 'string' ? data['nextCursor'] : null,
    items,
  };
}

/**
 * Parses the live `GET /api/v1/metadata/views/sellers.report.get` payload (either
 * wrapped in `{ data, meta }` SuccessEnvelope or raw `seller_reports::summary()` JSON).
 */
export function parseSellerReportViewResponse(
  raw: unknown,
  ctx: {
    readonly orgId: string;
    readonly cabinetId: string;
    readonly externalReportId: string;
    readonly canRead: boolean;
    readonly canIngestStage: boolean;
    readonly canPost: boolean;
    readonly permissionsVersion?: string;
  },
): SellerReportSummary | null {
  if (!raw || typeof raw !== 'object') return null;
  const root = raw as Record<string, unknown>;
  const data = (root['data'] && typeof root['data'] === 'object'
    ? root['data']
    : root) as Record<string, unknown>;
  const meta = (root['meta'] && typeof root['meta'] === 'object'
    ? root['meta']
    : null) as Record<string, unknown> | null;
  const aggregateId = typeof data['aggregateId'] === 'string' ? data['aggregateId'] : '';
  const postingStatus = typeof data['postingStatus'] === 'string' ? data['postingStatus'] : '';
  const controlForPay = readWireMoney(data['controlForPay']);
  const calculatedLinesNet = readWireMoney(data['calculatedLinesNet']);
  const reconciliationDelta = readWireMoney(data['reconciliationDelta']);
  if (!aggregateId || !postingStatus || !controlForPay || !calculatedLinesNet || !reconciliationDelta) {
    return null;
  }

  const rawPayout = (data['payout'] && typeof data['payout'] === 'object'
    ? data['payout']
    : null) as Record<string, unknown> | null;
  const expected = rawPayout ? readWireMoney(rawPayout['expected']) : null;
  const settled = rawPayout ? readWireMoney(rawPayout['settled']) : null;
  const residual = rawPayout ? readWireMoney(rawPayout['residual']) : null;
  const payoutStatus = rawPayout && typeof rawPayout['status'] === 'string' ? rawPayout['status'] : '';
  if (!expected || !settled || !residual || !payoutStatus) return null;

  const rawEvidence = Array.isArray(rawPayout?.['evidence']) ? rawPayout['evidence'] : [];
  const evidence: SellerPayoutEvidence[] = [];
  for (const item of rawEvidence) {
    if (!item || typeof item !== 'object') continue;
    const e = item as Record<string, unknown>;
    if (typeof e['bankStatementRowId'] === 'string' && typeof e['journalEntryId'] === 'string') {
      evidence.push({
        bankStatementRowId: e['bankStatementRowId'],
        journalEntryId: e['journalEntryId'],
      });
    }
  }

  const rawLines = Array.isArray(data['lines']) ? data['lines'] : [];
  const lines: SellerReportLine[] = [];
  for (const item of rawLines) {
    if (!item || typeof item !== 'object') continue;
    const l = item as Record<string, unknown>;
    const id = typeof l['id'] === 'string' ? l['id'] : '';
    const fingerprint = typeof l['fingerprint'] === 'string' ? l['fingerprint'] : id;
    const operation = typeof l['operation'] === 'string' ? l['operation'] : '';
    const qtyRaw = l['qtyMicro'];
    const qtyMicro = typeof qtyRaw === 'string' ? qtyRaw : '0';
    const netForPay = readWireMoney(l['netForPay']);
    if (!id || !operation || !netForPay || parseIntStr(qtyMicro) === null) continue;
    lines.push({
      id,
      fingerprint,
      operation,
      qtyMicro,
      netForPay,
      ...(typeof l['buyerSegment'] === 'string' ? {buyerSegment: l['buyerSegment']} : {}),
      paymentStatus: typeof l['paymentStatus'] === 'string' ? l['paymentStatus'] : null,
      bankOrderDate: typeof l['bankOrderDate'] === 'string' ? l['bankOrderDate'] : null,
      originLineId: typeof l['originLineId'] === 'string' ? l['originLineId'] : null,
      documentRef: typeof l['documentRef'] === 'string' ? l['documentRef'] : null,
    });
  }

  const period = (data['period'] && typeof data['period'] === 'object'
    ? data['period']
    : null) as Record<string, unknown> | null;
  const orgId = typeof data['orgId'] === 'string' && data['orgId'].trim() ? data['orgId'].trim() : ctx.orgId;
  const permissionsVersion = typeof data['permissionsVersion'] === 'string' && data['permissionsVersion'].trim()
    ? data['permissionsVersion'].trim()
    : (typeof meta?.['policyEpoch'] === 'number' && Number.isInteger(meta['policyEpoch']) && meta['policyEpoch'] >= 0
      ? `p${meta['policyEpoch']}`
      : ctx.permissionsVersion);

  return {
    aggregateId,
    orgId,
    cabinetId: ctx.cabinetId,
    externalReportId: ctx.externalReportId,
    postingStatus,
    controlForPay,
    calculatedLinesNet,
    reconciliationDelta,
    documentId: typeof data['documentId'] === 'string' ? data['documentId'] : null,
    journalEntryId: typeof data['journalEntryId'] === 'string' ? data['journalEntryId'] : null,
    ...(typeof period?.['start'] === 'string' ? {periodStart: period['start']} : {}),
    ...(typeof period?.['end'] === 'string' ? {periodEnd: period['end']} : {}),
    pageAcknowledged: Boolean(data['pageAcknowledged']),
    nextCursor: typeof data['nextCursor'] === 'string' ? data['nextCursor'] : null,
    complete: Boolean(data['complete']),
    lines,
    payout: {expected, settled, residual, status: payoutStatus, evidence},
    ...(permissionsVersion ? {permissionsVersion} : {}),
    canRead: typeof data['canRead'] === 'boolean' ? data['canRead'] : ctx.canRead,
    canIngestStage: typeof data['canIngestStage'] === 'boolean' ? data['canIngestStage'] : ctx.canIngestStage,
    canPost: typeof data['canPost'] === 'boolean' ? data['canPost'] : ctx.canPost,
  };
}

export function computeSellerReconciliation(report: SellerReportSummary): SellerReportReconciliation | null {
  const ccy = report.controlForPay.currency;
  const settled = parseIntStr(report.payout.settled.minor);
  if (settled === null || report.payout.settled.currency !== ccy) return null;

  let sales = 0n;
  let returns = 0n;
  let commission = 0n;
  let services = 0n;
  let other = 0n;
  let transferExcluded = 0;

  for (const line of report.lines) {
    if (isTransferLine(line)) {
      transferExcluded += 1;
      continue;
    }
    if (line.netForPay.currency !== ccy) return null;
    const minor = parseIntStr(line.netForPay.minor);
    if (minor === null) return null;
    const op = line.operation.toUpperCase();
    if (op === 'SALE') sales += minor;
    else if (op === 'RETURN') returns += minor;
    else if (op === 'COMMISSION') commission += minor;
    else if (SERVICE_OPS.has(op)) services += minor;
    else other += minor;
  }

  const calculatedNet = sales + returns + commission + services + other;
  const payoutResidual = calculatedNet - settled;
  return {
    currency: ccy,
    salesMinor: sales.toString(),
    returnsMinor: returns.toString(),
    commissionMinor: commission.toString(),
    servicesMinor: services.toString(),
    otherNetMinor: other.toString(),
    calculatedNetMinor: calculatedNet.toString(),
    payoutSettledMinor: settled.toString(),
    payoutResidualMinor: payoutResidual.toString(),
    reportStatus: report.postingStatus,
    payoutStatus: report.payout.status,
    transferLinesExcluded: transferExcluded,
    complete: report.complete && report.pageAcknowledged,
  };
}

export function mergeSellerReports(
  existing: readonly SellerReportListItem[],
  incoming: readonly SellerReportListItem[],
): SellerReportListItem[] {
  const byId = new Map<string, SellerReportListItem>();
  for (const item of existing) byId.set(item.aggregateId, item);
  for (const item of incoming) byId.set(item.aggregateId, item);
  return [...byId.values()];
}

export function mergeSellerLines(
  existing: readonly SellerReportLine[],
  incoming: readonly SellerReportLine[],
): SellerReportLine[] {
  const byId = new Map<string, SellerReportLine>();
  for (const line of existing) byId.set(line.fingerprint || line.id, line);
  for (const line of incoming) byId.set(line.fingerprint || line.id, line);
  return [...byId.values()];
}

export function readWarehouseSellersRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {
  readonly section: string;
  readonly cabinetId: string;
  readonly reportId: string;
  readonly view: 'report' | 'payout';
} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawCab = (params.get('cab') ?? '').trim();
  const rawRep = (params.get('rep') ?? '').trim();
  const rawView = (params.get('sview') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    cabinetId: SAFE_ID_RE.test(rawCab) ? rawCab : '',
    reportId: SAFE_ID_RE.test(rawRep) ? rawRep : '',
    view: rawView === 'payout' ? 'payout' : 'report',
  };
}

export function writeWarehouseSellersRoute(
  next: {
    readonly section?: string;
    readonly cabinetId?: string;
    readonly reportId?: string;
    readonly view?: 'report' | 'payout' | '';
  },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const pairs: readonly [keyof typeof next, string][] = [
    ['section', 'section'],
    ['cabinetId', 'cab'],
    ['reportId', 'rep'],
    ['view', 'sview'],
  ];
  for (const [key, param] of pairs) {
    if (!(key in next)) continue;
    const raw = next[key] ?? '';
    const valid =
      key === 'section'
        ? SAFE_SECTION_RE.test(raw)
        : key === 'view'
          ? raw === 'report' || raw === 'payout'
          : SAFE_ID_RE.test(raw);
    const val = raw && valid ? raw : '';
    const prev = url.searchParams.get(param) ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set(param, val);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState(
      {
        afSellerSection: next.section ?? '',
        afSellerCab: next.cabinetId ?? '',
        afSellerRep: next.reportId ?? '',
        afSellerView: next.view ?? '',
      },
      '',
      target,
    );
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export const WarehouseSellersPanel = defineComponent({
  name: 'WarehouseSellersPanel',
  props: {
    status: {type: String as PropType<SellerReportStatus>, required: true},
    cabinetId: {type: String, required: true},
    allowedCabinets: {
      type: Array as PropType<readonly {readonly id: string; readonly label: string}[]>,
      required: true,
    },
    items: {type: Array as PropType<readonly SellerReportListItem[]>, required: true},
    selectedReport: {type: Object as PropType<SellerReportSummary | null>, default: null},
    detailStatus: {type: String as PropType<SellerReportStatus>, required: true},
    detailView: {type: String as PropType<'report' | 'payout'>, required: true},
    reconciliation: {type: Object as PropType<SellerReportReconciliation | null>, default: null},
    canRead: {type: Boolean, required: true},
    canIngestStage: {type: Boolean, required: true},
    canPost: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    detailError: {type: String, required: true},
    detailSupportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusReportId: {type: String, required: true},
    onSelectCabinet: {type: Function as PropType<(cabinetId: string) => void>, required: true},
    onCompareSales: {type: Function as PropType<(item: SellerReportListItem) => void>, required: true},
    onLoadMoreReports: {type: Function as PropType<() => void>, required: true},
    onLoadMoreLines: {type: Function as PropType<() => void>, required: true},
    onSwitchDetailView: {type: Function as PropType<(view: 'report' | 'payout') => void>, required: true},
    onChooseCabinet: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseReport: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const listElRef = ref<HTMLElement | null>(null);
    watch(
      () => [props.selectedReport?.externalReportId ?? '', props.focusReportId] as const,
      ([selectedId, focusId]) => {
        if (selectedId || !focusId) return;
        void nextTick(() => {
          const btn = listElRef.value?.querySelector<HTMLElement>(
            `[data-af-sellers-compare="${CSS.escape(focusId)}"]`,
          );
          btn?.focus();
        });
      },
    );

    return () => {
      const children = [
        h('header', {class: 'wms-sellers-header'}, [
          h('h2', {'data-af-sellers-heading': 'true', tabindex: -1}, 'Площадки'),
          h('p', {class: 'wms-sellers-meta'}, [
            `Экран: ${WAREHOUSE_SELLERS_SCREEN_ID}`,
            ' · ',
            `Права: чтение=${props.canRead ? 'да' : 'нет'}, загрузка=${props.canIngestStage ? 'да' : 'нет'}, проведение=${props.canPost ? 'да' : 'нет'}`,
            ' · ',
            WAREHOUSE_SELLERS_READONLY_NOTE,
          ]),
          h('div', {class: 'wms-sellers-controls'}, [
            props.allowedCabinets.length > 0
              ? h('label', {class: 'wms-cab-label'}, [
                  'Кабинет ',
                  h(
                    'select',
                    {
                      'data-af-sellers-cabinet-select': 'true',
                      value: props.cabinetId,
                      onChange: (ev: Event) => {
                        props.onSelectCabinet((ev.target as HTMLSelectElement).value);
                      },
                    },
                    [
                      h('option', {value: ''}, 'Все кабинеты'),
                      ...props.allowedCabinets.map(cab =>
                        h('option', {key: cab.id, value: cab.id}, cab.label),
                      ),
                    ],
                  ),
                ])
              : null,
            h(
              'button',
              {type: 'button', 'data-af-sellers-reload': 'true', onClick: () => props.onReload()},
              'Обновить отчёты',
            ),
            h(
              'button',
              {type: 'button', 'data-af-sellers-help': 'true', onClick: () => props.onOpenHelp()},
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-sellers-notice': 'true'}, props.notice));
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-sellers-unconfigured': 'true'}, [
            h('p', WAREHOUSE_SELLERS_SOURCE_UNCONFIGURED_MESSAGE),
          ]),
        );
        return h(
          'section',
          {
            class: 'wms-sellers-panel',
            'data-ui-element-id': 'sellers',
            'data-af-screen-id': WAREHOUSE_SELLERS_SCREEN_ID,
          },
          children,
        );
      }

      if (props.status === 'forbidden') {
        const refCode = safeOpaqueRef(props.supportRef);
        children.push(
          h('div', {role: 'alert', 'data-af-sellers-forbidden': 'true'}, [
            h('p', props.error || WAREHOUSE_SELLERS_FORBIDDEN_MESSAGE),
            refCode
              ? h('p', {'data-af-sellers-support-ref': refCode}, `Код обращения: ${refCode}`)
              : null,
          ]),
        );
        return h(
          'section',
          {
            class: 'wms-sellers-panel',
            'data-ui-element-id': 'sellers',
            'data-af-screen-id': WAREHOUSE_SELLERS_SCREEN_ID,
          },
          children,
        );
      }

      if (props.status === 'error') {
        const refCode = safeOpaqueRef(props.supportRef);
        children.push(
          h('div', {role: 'alert', 'data-af-sellers-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить отчёты продавца.'),
            refCode
              ? h('p', {'data-af-sellers-support-ref': refCode}, `Код обращения: ${refCode}`)
              : null,
          ]),
        );
      }

      if (props.status === 'loading') {
        children.push(
          h('p', {role: 'status', 'data-af-sellers-loading': 'true'}, 'Загрузка отчётов площадки...'),
        );
      } else if (props.status === 'empty' || (props.status === 'ok' && props.items.length === 0)) {
        children.push(
          h('div', {role: 'status', 'data-af-sellers-empty': 'true'}, [
            h('p', WAREHOUSE_SELLERS_EMPTY_MESSAGE),
            h(
              'button',
              {
                type: 'button',
                'data-af-sellers-empty-cta': 'true',
                onClick: () => props.onChooseCabinet(),
              },
              'Выбрать площадку и загрузить отчёт',
            ),
          ]),
        );
      } else if (props.items.length > 0) {
        children.push(
          h(
            'ul',
            {ref: listElRef, class: 'wms-sellers-list', 'data-af-sellers-list': 'true'},
            props.items.map(item =>
              h(
                'li',
                {
                  key: item.aggregateId,
                  'data-af-seller-report-row': item.externalReportId,
                  'data-af-cabinet-id': item.cabinetId,
                },
                [
                  h('span', `${item.cabinetLabel} · Отчёт ${item.externalReportId} · Статус отчёта: ${item.postingStatus} · Выплата: ${item.payoutStatus}`),
                  h(
                    'button',
                    {
                      type: 'button',
                      'data-af-sellers-compare': item.externalReportId,
                      'data-af-action-id': WAREHOUSE_SELLERS_ACTION_ID,
                      disabled: !props.canRead,
                      onClick: () => props.onCompareSales(item),
                    },
                    'Сверить отчёт',
                  ),
                ],
              ),
            ),
          ),
        );
        if (!props.complete && props.nextCursor) {
          children.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-sellers-load-more': 'true',
                disabled: props.status === 'loading_more',
                onClick: () => props.onLoadMoreReports(),
              },
              props.status === 'loading_more' ? 'Загрузка...' : 'Загрузить ещё отчёты',
            ),
          );
        }
      }

      if (props.selectedReport || props.detailStatus === 'forbidden' || props.detailStatus === 'error') {
        const rep = props.selectedReport;
        const recon = props.reconciliation;
        const detailErrRef = safeOpaqueRef(props.detailSupportRef);
        children.push(
          h(
            'aside',
            {
              class: 'wms-seller-detail',
              'data-af-sellers-detail': rep?.externalReportId ?? 'unavailable',
              'data-af-seller-detail-view': props.detailView,
            },
            [
              h('div', {class: 'wms-seller-detail-header'}, [
                h(
                  'h3',
                  {'data-af-seller-detail-heading': 'true'},
                  rep ? `Сверка отчёта ${rep.externalReportId}` : 'Сверка отчёта недоступна',
                ),
                rep
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-sellers-tab-report': 'true',
                        onClick: () => props.onSwitchDetailView('report'),
                      },
                      'Отчёт',
                    )
                  : null,
                rep
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-sellers-tab-payout': 'true',
                        onClick: () => props.onSwitchDetailView('payout'),
                      },
                      'Выплата',
                    )
                  : null,
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-sellers-close': 'true',
                    onClick: () => props.onCloseReport(),
                  },
                  'Закрыть сверку',
                ),
              ]),
              props.detailStatus === 'forbidden'
                ? h('div', {role: 'alert', 'data-af-sellers-detail-forbidden': 'true'}, [
                    h('p', props.detailError || WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE),
                    detailErrRef
                      ? h('p', {'data-af-sellers-detail-support-ref': detailErrRef}, `Код обращения: ${detailErrRef}`)
                      : null,
                  ])
                : null,
              props.detailStatus === 'error'
                ? h('div', {role: 'alert', 'data-af-sellers-detail-error': 'true'}, [
                    h('p', props.detailError || 'Не удалось прочитать отчёт площадки.'),
                    detailErrRef
                      ? h('p', {'data-af-sellers-detail-support-ref': detailErrRef}, `Код обращения: ${detailErrRef}`)
                      : null,
                  ])
                : null,
              rep && recon && props.detailStatus !== 'forbidden'
                ? h('dl', {'data-af-seller-reconciliation': 'true'}, [
                    h('dt', 'Статус отчёта'),
                    h('dd', {'data-af-seller-report-status': 'true'}, recon.reportStatus),
                    h('dt', 'Статус выплаты'),
                    h('dd', {'data-af-seller-payout-status': 'true'}, recon.payoutStatus),
                    h('dt', 'Итог отчёта'),
                    h(
                      'dd',
                      {'data-af-seller-report-net': 'true'},
                      recon.complete
                        ? `${recon.calculatedNetMinor} коп. ${recon.currency}`
                        : `Неполный отчёт (предварительно ${recon.calculatedNetMinor} коп. ${recon.currency})`,
                    ),
                    h('dt', 'Подтверждено выплат'),
                    h('dd', {'data-af-seller-payout-settled': 'true'}, `${recon.payoutSettledMinor} коп. ${recon.currency}`),
                    h('dt', 'Остаток к получению'),
                    h('dd', {'data-af-seller-payout-residual': 'true'}, `${recon.payoutResidualMinor} коп. ${recon.currency}`),
                    recon.transferLinesExcluded > 0
                      ? h('dd', {'data-af-seller-transfer-notice': 'true'}, `Передача на склад площадки (${recon.transferLinesExcluded}) не признана продажей.`)
                      : null,
                  ])
                : null,
              rep && props.detailStatus !== 'forbidden' && (!rep.complete || !rep.pageAcknowledged)
                ? h('p', {role: 'status', 'data-af-sellers-incomplete': 'true'}, WAREHOUSE_SELLERS_INCOMPLETE_NOTE)
                : null,
              rep && props.detailStatus !== 'forbidden' && props.detailView === 'report' && rep.lines.length > 0
                ? h(
                    'ul',
                    {'data-af-seller-lines': 'true'},
                    rep.lines.map(l =>
                      h('li', {key: l.id, 'data-af-seller-line': l.id, 'data-af-seller-op': l.operation}, [
                        `${l.operation} · ${l.netForPay.minor} коп. ${l.netForPay.currency}`,
                        isTransferLine(l) ? ' · не является продажей' : '',
                        l.documentRef ? ` · Основание: ${l.documentRef}` : '',
                      ]),
                    ),
                  )
                : null,
              rep && props.detailStatus !== 'forbidden' && props.detailView === 'payout'
                ? h('div', {'data-af-seller-payout-view': 'true'}, [
                    h('p', `Ожидаемая выплата: ${rep.payout.expected.minor} коп. ${rep.payout.expected.currency}`),
                    h('p', `Подтверждено: ${rep.payout.settled.minor} коп. ${rep.payout.settled.currency}`),
                    h('p', `Остаток: ${rep.payout.residual.minor} коп. ${rep.payout.residual.currency}`),
                    h('p', `Статус выплаты: ${rep.payout.status}`),
                  ])
                : null,
              rep && props.detailStatus !== 'forbidden' && (!rep.complete || !rep.pageAcknowledged) && rep.nextCursor
                ? h(
                    'button',
                    {
                      type: 'button',
                      'data-af-sellers-load-more-lines': 'true',
                      disabled: props.detailStatus === 'loading_more',
                      onClick: () => props.onLoadMoreLines(),
                    },
                    props.detailStatus === 'loading_more' ? 'Загрузка...' : 'Загрузить последнюю строку',
                  )
                : null,
            ],
          ),
        );
      }

      return h(
        'section',
        {
          class: 'wms-sellers-panel',
          'data-ui-element-id': 'sellers',
          'data-af-screen-id': WAREHOUSE_SELLERS_SCREEN_ID,
        },
        children,
      );
    };
  },
});
