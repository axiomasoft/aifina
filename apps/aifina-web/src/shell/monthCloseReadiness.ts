import {safeOpaqueRef} from './accessGuard';
import type {WireMoney} from './warehouseStock';

export const MONTH_CLOSE_SCREEN_ID = 'aifina.ledger.month_close';
export const FINDING_REF_SCHEMA_V2 = '2';
export const LEDGER_PRECHECK_CATALOG = 'ledger_precheck';
export const LEDGER_PRECHECK_REVISION = 'mc-36-l1';
export const COPILOT_ANALYTICS_CATALOG = 'analytics_copilot';
export const COPILOT_ANALYTICS_REVISION = 'mc-36-a1';
export const LEDGER_TO_COPILOT_TRANSLATION_VERSION = 'l1-to-a1.v1';

export const MONTH_CLOSE_UNCONFIGURED_MESSAGE =
  'Источник проверки готовности закрытия месяца не подключён.';
export const MONTH_CLOSE_FORBIDDEN_MESSAGE =
  'Недостаточно прав для чтения проверки готовности закрытия месяца.';
export const MONTH_CLOSE_FOREIGN_ORG_MESSAGE =
  'Ответ другой компании отклонён. Текущая проверка не изменена.';
export const MONTH_CLOSE_SCOPE_MISMATCH_MESSAGE =
  'Ответ другого периода или книги отклонён. Обновите проверку для выбранного среза.';
export const MONTH_CLOSE_EMPTY_MESSAGE =
  'Для выбранной книги и периода препятствий к закрытию не найдено.';
export const MONTH_CLOSE_SOURCE_UNAVAILABLE_EMPTY_MESSAGE =
  'Невозможно подтвердить отсутствие препятствий: один или несколько источников недоступны.';
export const MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE =
  'Запрошенное основание недоступно или скрыто правами. Автоподмена не выполняется.';
export const MONTH_CLOSE_EXPORT_REVOKED_MESSAGE =
  'Доступ отозван во время выгрузки. Частичный файл не сформирован и не сохранён.';
export const MONTH_CLOSE_READONLY_NOTE =
  'Проверка готовности работает только на чтение: текст подсказки и переход к основанию не создают проводок и не закрывают месяц.';

export const KNOWN_CATALOG_REVISIONS: readonly (readonly [string, string])[] = [
  [LEDGER_PRECHECK_CATALOG, LEDGER_PRECHECK_REVISION],
  [COPILOT_ANALYTICS_CATALOG, COPILOT_ANALYTICS_REVISION],
];

export const LEDGER_TO_COPILOT_MAP: readonly (readonly [string, string, string])[] = [
  ['MC-01', 'MC-02', 'ledger.account.entries'],
  ['MC-07', 'MC-08', 'ledger.ar.advances'],
  ['MC-08', 'MC-09', 'ledger.ap.advances'],
  ['MC-12', 'MC-01', 'ledger.period.reconciliation'],
  ['MC-18', 'MC-07', 'ledger.bank.statement_gap'],
  ['MC-24', 'MC-04', 'ledger.transit.items'],
  ['MC-29', 'MC-30', 'ledger.fx.rates'],
];

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;
const SAFE_INT_RE = /^-?\d+$/;

export type McFindingSeverity = 'BLOCKING' | 'WARNING';
export type McFindingSourceKind = 'LEDGER_PRECHECK' | 'COPILOT_PREDICATE' | 'SIGNED_PACK_RULE';
export type McSourceFilter = 'all' | 'ledger' | 'copilot' | 'unmapped';
export type McTab = 'readiness' | 'consent' | 'history' | 'decision';
export type McReadinessStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'ready'
  | 'empty'
  | 'forbidden'
  | 'error';
export type McDrilldownStatus = 'none' | 'loading' | 'open' | 'missing' | 'forbidden' | 'error';
export type McExportStatus = 'idle' | 'exporting' | 'complete' | 'revoked' | 'error';

export type McBookOption = {
  readonly code: string;
  readonly title: string;
};

export type McFindingOriginKey = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly checkVersion: string;
  readonly catalog: string;
  readonly revision: string;
  readonly sourceCode: string;
  readonly objectKind: string;
  readonly objectId: string;
};

export type McFindingTranslation = {
  readonly targetCatalog: string;
  readonly targetRevision: string;
  readonly displayCode: string;
  readonly translationVersion: string;
};

export type McFindingRefV2 = {
  readonly schemaVersion: string;
  readonly origin: McFindingOriginKey;
  readonly translation?: McFindingTranslation;
  readonly severity: McFindingSeverity;
  readonly source: McFindingSourceKind;
  readonly actionRoute: string;
};

export type McCandidateItem = {
  readonly id: string;
  readonly label: string;
  readonly kind: string;
  readonly version?: string;
  readonly value?: WireMoney;
  readonly position?: number;
  readonly docId?: string;
  readonly summary?: string;
};

export type McSourceError = {
  readonly sourceKey: string;
  readonly label: string;
  readonly ownerRole: string;
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly blocksClose: boolean;
  readonly requestId?: string;
};

export type McFindingItem = {
  readonly ruleCode: string;
  readonly displayCode: string;
  readonly objectRef: string;
  readonly message: string;
  readonly severity: McFindingSeverity;
  readonly sourceLabel: string;
  readonly ownerRole: string;
  readonly itemCount: number;
  readonly findingRef?: McFindingRefV2;
  readonly originConfirmed: boolean;
  readonly autoFixAllowed: boolean;
  readonly refreshRequired: boolean;
  readonly unmappedLedgerBlocker: boolean;
  readonly readonlyReason?: string;
  readonly sliceTag?: string;
  readonly value?: WireMoney;
  readonly expectedValue?: WireMoney;
  readonly listPosition?: number;
  readonly listLength?: number;
  readonly candidates: readonly McCandidateItem[];
  readonly decisionPrompt?: string;
  readonly resolved?: boolean;
};

export type McReadinessSnapshot = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly bookTitle: string;
  readonly postingPeriod: string;
  readonly checkVersion: string;
  readonly policyVersion?: string;
  readonly reconciliationDigest?: string;
  readonly financialFingerprint?: string;
  readonly sliceId?: string;
  readonly permissionsVersion?: string;
  readonly passed: boolean;
  readonly effectivePassed: boolean;
  readonly legacyV1: boolean;
  readonly findings: readonly McFindingItem[];
  readonly unmappedLedgerBlockers: readonly McFindingItem[];
  readonly sourceErrors: readonly McSourceError[];
  readonly activeBatchNotice?: string;
  readonly asOf?: string;
};

export type McDrilldownDetail = {
  readonly findingKey: string;
  readonly orgId?: string;
  readonly originConfirmed: boolean;
  readonly sourceCode: string;
  readonly displayCode: string;
  readonly objectKind: string;
  readonly objectId: string;
  readonly actionRoute: string;
  readonly title: string;
  readonly subtitle?: string;
  readonly ownerRole?: string;
  readonly itemCount?: number;
  readonly selectedCandidateId?: string;
  readonly primaryDocId?: string;
  readonly primaryDocLabel?: string;
  readonly listPosition?: number;
  readonly listLength?: number;
  readonly candidates: readonly McCandidateItem[];
  readonly readonlyOnly: boolean;
  readonly value?: WireMoney;
};

export type McExportArtifact = {
  readonly format: 'pdf' | 'xlsx';
  readonly sliceVersion: string;
  readonly rowCount: number;
  readonly includesLastRow: boolean;
  readonly fileName: string;
  readonly valueSummary?: WireMoney;
};

export type MonthCloseReadinessRequest = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly checkVersion?: string;
};

export type MonthCloseDrilldownRequest = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly findingKey: string;
  readonly actionRoute: string;
  readonly objectKind: string;
  readonly objectId: string;
  readonly candidateId?: string;
  readonly position?: number;
  readonly originConfirmed?: boolean;
  readonly sourceCode?: string;
  readonly displayCode?: string;
  readonly checkVersion?: string;
};

export type MonthCloseExportRequest = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly checkVersion: string;
  readonly format: 'pdf' | 'xlsx';
  readonly currency?: string;
  readonly pinnedWatermark?: string;
};

export type MonthCloseRouteState = {
  readonly section: string;
  readonly book: string;
  readonly period: string;
  readonly tab: McTab;
  readonly filter: McSourceFilter;
  readonly query: string;
  readonly findingKey: string;
  readonly pos: number | null;
  readonly runId: string;
  readonly partKey: string;
};

export type McRefValidationResult =
  | {readonly ok: true; readonly ref: McFindingRefV2}
  | {readonly ok: false; readonly status: number; readonly code: string; readonly message: string};

export function isKnownCatalogRevision(catalog: string, revision: string): boolean {
  return KNOWN_CATALOG_REVISIONS.some(([c, r]) => c === catalog && r === revision);
}

export function lookupLedgerTranslation(
  sourceCode: string,
): {readonly displayCode: string; readonly actionRoute: string} | null {
  const pair = LEDGER_TO_COPILOT_MAP.find(([src]) => src === sourceCode);
  return pair ? {displayCode: pair[1], actionRoute: pair[2]} : null;
}

export function validateFindingRefV2(
  ref: McFindingRefV2,
  expectedOrg: string,
  expectedBook: string,
  expectedPeriod: string,
): McRefValidationResult {
  if (ref.schemaVersion !== FINDING_REF_SCHEMA_V2) {
    return {
      ok: false,
      status: 422,
      code: 'aifina.ledger.unsupported_finding_version',
      message: `Ожидалась версия контракта v2, получена «${ref.schemaVersion || 'пусто'}». Доступен только просмотр.`,
    };
  }
  if (expectedOrg && ref.origin.orgId !== expectedOrg) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  if (
    (expectedBook && ref.origin.bookCode !== expectedBook) ||
    (expectedPeriod && ref.origin.postingPeriod !== expectedPeriod)
  ) {
    return {
      ok: false,
      status: 409,
      code: 'aifina.ledger.finding_context_mismatch',
      message: MONTH_CLOSE_SCOPE_MISMATCH_MESSAGE,
    };
  }
  if (!isKnownCatalogRevision(ref.origin.catalog, ref.origin.revision)) {
    return {
      ok: false,
      status: 422,
      code: 'aifina.ledger.unknown_finding_catalog',
      message: `Неизвестная редакция каталога ${ref.origin.catalog}@${ref.origin.revision}. Исправление наугад заблокировано.`,
    };
  }
  if (ref.translation) {
    if (ref.origin.catalog !== LEDGER_PRECHECK_CATALOG) {
      return {
        ok: false,
        status: 422,
        code: 'aifina.ledger.invalid_finding_translation',
        message: 'Самостоятельное правило помощника не может нести таблицу перевода книги.',
      };
    }
    const mapped = lookupLedgerTranslation(ref.origin.sourceCode);
    if (
      !mapped ||
      mapped.displayCode !== ref.translation.displayCode ||
      ref.translation.targetCatalog !== COPILOT_ANALYTICS_CATALOG ||
      ref.translation.targetRevision !== COPILOT_ANALYTICS_REVISION ||
      ref.translation.translationVersion !== LEDGER_TO_COPILOT_TRANSLATION_VERSION
    ) {
      return {
        ok: false,
        status: 422,
        code: 'aifina.ledger.invalid_finding_translation',
        message: `Некорректное сопоставление кода ${ref.origin.sourceCode} → ${ref.translation.displayCode}.`,
      };
    }
  }
  return {ok: true, ref};
}

export function findingRowKey(item: McFindingItem): string {
  if (item.findingRef) {
    const o = item.findingRef.origin;
    return [
      o.catalog,
      o.revision,
      o.sourceCode,
      item.displayCode,
      o.objectKind,
      o.objectId,
      o.checkVersion,
    ].join('|');
  }
  return ['legacy_v1', 'unknown', item.ruleCode, item.displayCode, 'object', item.objectRef].join('|');
}

export function formatMoneyDiffMinor(actual: WireMoney, expected: WireMoney): string | null {
  if (actual.currency !== expected.currency) return null;
  if (!SAFE_INT_RE.test(actual.minor) || !SAFE_INT_RE.test(expected.minor)) return null;
  const diff = BigInt(actual.minor) - BigInt(expected.minor);
  return `${diff.toString()} ${actual.currency}`;
}

export function filterFindings(
  snapshot: McReadinessSnapshot,
  sourceFilter: McSourceFilter,
  queryText: string,
): readonly McFindingItem[] {
  const all = [...snapshot.findings, ...snapshot.unmappedLedgerBlockers];
  const needle = queryText.trim().toLowerCase();
  return all.filter(item => {
    if (sourceFilter === 'ledger') {
      const isLedger = item.findingRef?.source === 'LEDGER_PRECHECK' || item.unmappedLedgerBlocker;
      if (!isLedger) return false;
    } else if (sourceFilter === 'copilot') {
      const isCopilot =
        item.findingRef?.source === 'COPILOT_PREDICATE' ||
        item.findingRef?.source === 'SIGNED_PACK_RULE';
      if (!isCopilot) return false;
    } else if (sourceFilter === 'unmapped') {
      if (!item.unmappedLedgerBlocker) return false;
    }
    if (!needle) return true;
    const hay = [
      item.ruleCode,
      item.displayCode,
      item.objectRef,
      item.message,
      item.sourceLabel,
      item.ownerRole,
      item.findingRef?.origin.sourceCode ?? '',
      item.findingRef?.origin.objectId ?? '',
      item.findingRef?.origin.objectKind ?? '',
    ]
      .join(' ')
      .toLowerCase();
    return hay.includes(needle);
  });
}

export function summarizeReadinessCounts(snapshot: McReadinessSnapshot): {
  readonly blockingCount: number;
  readonly warningCount: number;
  readonly unmappedCount: number;
  readonly sourceErrorCount: number;
  readonly canProceedToClose: boolean;
} {
  const all = [...snapshot.findings, ...snapshot.unmappedLedgerBlockers];
  let blockingCount = 0;
  let warningCount = 0;
  for (const f of all) {
    if (f.severity === 'BLOCKING') blockingCount++;
    else warningCount++;
  }
  const unmappedCount = snapshot.unmappedLedgerBlockers.length;
  const sourceErrorCount = snapshot.sourceErrors.length;
  const hasBlockingSourceError = snapshot.sourceErrors.some(e => e.blocksClose);
  const canProceedToClose =
    snapshot.effectivePassed &&
    !snapshot.legacyV1 &&
    blockingCount === 0 &&
    unmappedCount === 0 &&
    !hasBlockingSourceError;
  return {blockingCount, warningCount, unmappedCount, sourceErrorCount, canProceedToClose};
}

function asRecord(v: unknown): Record<string, unknown> | null {
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

function readWireMoney(v: unknown): WireMoney | undefined {
  const rec = asRecord(v);
  if (!rec) return undefined;
  const minor = rec['minor'];
  const currency = rec['currency'];
  if (typeof minor !== 'string' || !SAFE_INT_RE.test(minor)) return undefined;
  if (typeof currency !== 'string' || !/^[A-Z]{3}$/.test(currency)) return undefined;
  return {minor, currency};
}

function parseFindingRef(raw: unknown): McFindingRefV2 | undefined {
  const rec = asRecord(raw);
  if (!rec) return undefined;
  const originRec = asRecord(rec['origin']);
  if (!originRec) return undefined;
  const schemaVersion = typeof rec['schemaVersion'] === 'string' ? rec['schemaVersion'] : '';
  const severity = rec['severity'] === 'WARNING' ? 'WARNING' : 'BLOCKING';
  const rawSource = rec['source'];
  const source: McFindingSourceKind =
    rawSource === 'COPILOT_PREDICATE'
      ? 'COPILOT_PREDICATE'
      : rawSource === 'SIGNED_PACK_RULE'
        ? 'SIGNED_PACK_RULE'
        : 'LEDGER_PRECHECK';
  const actionRoute = typeof rec['actionRoute'] === 'string' ? rec['actionRoute'] : '';
  const trRec = asRecord(rec['translation']);
  const translation: McFindingTranslation | undefined = trRec
    ? {
        targetCatalog: typeof trRec['targetCatalog'] === 'string' ? trRec['targetCatalog'] : '',
        targetRevision: typeof trRec['targetRevision'] === 'string' ? trRec['targetRevision'] : '',
        displayCode: typeof trRec['displayCode'] === 'string' ? trRec['displayCode'] : '',
        translationVersion:
          typeof trRec['translationVersion'] === 'string' ? trRec['translationVersion'] : '',
      }
    : undefined;
  return {
    schemaVersion,
    origin: {
      orgId: typeof originRec['orgId'] === 'string' ? originRec['orgId'] : '',
      bookCode: typeof originRec['bookCode'] === 'string' ? originRec['bookCode'] : '',
      postingPeriod:
        typeof originRec['postingPeriod'] === 'string' ? originRec['postingPeriod'] : '',
      checkVersion: typeof originRec['checkVersion'] === 'string' ? originRec['checkVersion'] : '',
      catalog: typeof originRec['catalog'] === 'string' ? originRec['catalog'] : '',
      revision: typeof originRec['revision'] === 'string' ? originRec['revision'] : '',
      sourceCode: typeof originRec['sourceCode'] === 'string' ? originRec['sourceCode'] : '',
      objectKind: typeof originRec['objectKind'] === 'string' ? originRec['objectKind'] : '',
      objectId: typeof originRec['objectId'] === 'string' ? originRec['objectId'] : '',
    },
    ...(translation ? {translation} : {}),
    severity,
    source,
    actionRoute,
  };
}

function defaultOwnerForSource(source: McFindingSourceKind | null, code: string): string {
  if (code === 'MC-21') return 'Оператор сверки / FinBridge';
  if (source === 'SIGNED_PACK_RULE') return 'Методолог / налоговый пакет';
  if (source === 'COPILOT_PREDICATE') return 'Аналитика / помощник закрытия';
  return 'Главбух / книга учёта';
}

function defaultSourceLabel(source: McFindingSourceKind | null, ref?: McFindingRefV2): string {
  if (!ref) return 'Старый ответ v1 (происхождение не подтверждено)';
  if (source === 'LEDGER_PRECHECK') {
    return ref.translation
      ? `Книга (${ref.origin.revision}) → Помощник (${ref.translation.targetRevision})`
      : `Книга (${ref.origin.revision})`;
  }
  if (source === 'SIGNED_PACK_RULE') return `Налоговый пакет (${ref.origin.revision})`;
  return `Помощник (${ref.origin.revision})`;
}

export function normalizeFindingItem(
  raw: unknown,
  ctx: {readonly orgId: string; readonly bookCode: string; readonly postingPeriod: string},
  forcedUnmapped = false,
): {readonly item: McFindingItem | null; readonly rejectedStatus?: number; readonly rejectedMessage?: string} {
  const rec = asRecord(raw);
  if (!rec) return {item: null};
  const rawRuleCode =
    typeof rec['ruleCode'] === 'string' && rec['ruleCode']
      ? rec['ruleCode']
      : rec['rule_code'];
  const ruleCode = typeof rawRuleCode === 'string' ? rawRuleCode : '';
  const rawObjectRef =
    typeof rec['objectRef'] === 'string' && rec['objectRef']
      ? rec['objectRef']
      : rec['object_ref'];
  const objectRef = typeof rawObjectRef === 'string' ? rawObjectRef : '';
  const message = typeof rec['message'] === 'string' ? rec['message'] : '';
  const severity: McFindingSeverity = rec['severity'] === 'WARNING' ? 'WARNING' : 'BLOCKING';
  const ref = parseFindingRef(rec['findingRef'] ?? rec['finding_ref']);
  const candidatesRaw = Array.isArray(rec['candidates']) ? rec['candidates'] : [];
  const candidates: McCandidateItem[] = [];
  for (const c of candidatesRaw) {
    const cr = asRecord(c);
    if (!cr || typeof cr['id'] !== 'string') continue;
    const val = readWireMoney(cr['value']);
    candidates.push({
      id: cr['id'],
      label: typeof cr['label'] === 'string' ? cr['label'] : cr['id'],
      kind: typeof cr['kind'] === 'string' ? cr['kind'] : 'document',
      ...(typeof cr['version'] === 'string' ? {version: cr['version']} : {}),
      ...(val ? {value: val} : {}),
      ...(typeof cr['position'] === 'number' ? {position: cr['position']} : {}),
      ...(typeof cr['docId'] === 'string' ? {docId: cr['docId']} : {}),
      ...(typeof cr['summary'] === 'string' ? {summary: cr['summary']} : {}),
    });
  }
  const value = readWireMoney(rec['value']);
  const expectedValue = readWireMoney(rec['expectedValue']);
  const itemCount =
    typeof rec['itemCount'] === 'number' && Number.isFinite(rec['itemCount']) && rec['itemCount'] > 0
      ? Math.floor(rec['itemCount'])
      : Math.max(1, candidates.length || 1);
  const ownerRole =
    typeof rec['ownerRole'] === 'string' && rec['ownerRole'].trim()
      ? rec['ownerRole'].trim()
      : defaultOwnerForSource(ref?.source ?? null, ruleCode);
  const sliceTag = typeof rec['sliceTag'] === 'string' ? rec['sliceTag'] : undefined;
  const decisionPrompt = typeof rec['decisionPrompt'] === 'string' ? rec['decisionPrompt'] : undefined;
  const listPosition = typeof rec['listPosition'] === 'number' ? rec['listPosition'] : undefined;
  const listLength = typeof rec['listLength'] === 'number' ? rec['listLength'] : undefined;

  if (!ref) {
    return {
      item: {
        ruleCode,
        displayCode: ruleCode,
        objectRef,
        message,
        severity,
        sourceLabel: defaultSourceLabel(null),
        ownerRole,
        itemCount,
        originConfirmed: false,
        autoFixAllowed: false,
        refreshRequired: true,
        unmappedLedgerBlocker: forcedUnmapped,
        readonlyReason: 'Ответ без версии контракта v2: доступен только для чтения в своей области.',
        ...(sliceTag ? {sliceTag} : {}),
        ...(value ? {value} : {}),
        ...(expectedValue ? {expectedValue} : {}),
        ...(listPosition !== undefined ? {listPosition} : {}),
        ...(listLength !== undefined ? {listLength} : {}),
        candidates,
        ...(decisionPrompt ? {decisionPrompt} : {}),
      },
    };
  }

  const validation = validateFindingRefV2(ref, ctx.orgId, ctx.bookCode, ctx.postingPeriod);
  if (!validation.ok) {
    if (validation.status === 403 || validation.status === 409) {
      return {item: null, rejectedStatus: validation.status, rejectedMessage: validation.message};
    }
    return {
      item: {
        ruleCode: ref.origin.sourceCode || ruleCode,
        displayCode: ref.translation?.displayCode || ruleCode,
        objectRef: ref.origin.objectId || objectRef,
        message,
        severity,
        sourceLabel: `${ref.origin.catalog}@${ref.origin.revision} (неизвестная редакция)`,
        ownerRole,
        itemCount,
        findingRef: ref,
        originConfirmed: false,
        autoFixAllowed: false,
        refreshRequired: true,
        unmappedLedgerBlocker: forcedUnmapped || !ref.translation,
        readonlyReason: validation.message,
        ...(sliceTag ? {sliceTag} : {}),
        ...(value ? {value} : {}),
        ...(expectedValue ? {expectedValue} : {}),
        ...(listPosition !== undefined ? {listPosition} : {}),
        ...(listLength !== undefined ? {listLength} : {}),
        candidates,
        ...(decisionPrompt ? {decisionPrompt} : {}),
      },
    };
  }

  const unmapped =
    forcedUnmapped ||
    (ref.source === 'LEDGER_PRECHECK' && !ref.translation && severity === 'BLOCKING');
  return {
    item: {
      ruleCode: ref.origin.sourceCode,
      displayCode: ref.translation?.displayCode ?? ruleCode,
      objectRef: ref.origin.objectId || objectRef,
      message,
      severity,
      sourceLabel: defaultSourceLabel(ref.source, ref),
      ownerRole,
      itemCount,
      findingRef: ref,
      originConfirmed: true,
      autoFixAllowed: false,
      refreshRequired: false,
      unmappedLedgerBlocker: unmapped,
      ...(sliceTag ? {sliceTag} : {}),
      ...(value ? {value} : {}),
      ...(expectedValue ? {expectedValue} : {}),
      ...(listPosition !== undefined ? {listPosition} : {}),
      ...(listLength !== undefined ? {listLength} : {}),
      candidates,
      ...(decisionPrompt ? {decisionPrompt} : {}),
    },
  };
}

export function parsePreflightPayload(
  raw: unknown,
  ctx: {readonly orgId: string; readonly bookCode: string; readonly postingPeriod: string},
): {readonly ok: true; readonly snapshot: McReadinessSnapshot} | {readonly ok: false; readonly status: number; readonly message: string} {
  const root = asRecord(raw);
  const envData = root && asRecord(root['data']) ? (root['data'] as Record<string, unknown>) : root;
  if (!envData) {
    return {ok: false, status: 500, message: 'Некорректный ответ проверки готовности.'};
  }
  const respOrg = typeof envData['orgId'] === 'string' ? envData['orgId'] : ctx.orgId;
  if (ctx.orgId && respOrg && respOrg !== ctx.orgId) {
    return {ok: false, status: 403, message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE};
  }
  const respBook = typeof envData['bookCode'] === 'string' ? envData['bookCode'] : ctx.bookCode;
  const respPeriod =
    typeof envData['postingPeriod'] === 'string' ? envData['postingPeriod'] : ctx.postingPeriod;
  if (
    (ctx.bookCode && respBook !== ctx.bookCode) ||
    (ctx.postingPeriod && respPeriod !== ctx.postingPeriod)
  ) {
    return {ok: false, status: 409, message: MONTH_CLOSE_SCOPE_MISMATCH_MESSAGE};
  }
  const findings: McFindingItem[] = [];
  const rawFindings = Array.isArray(envData['findings']) ? envData['findings'] : [];
  for (const rf of rawFindings) {
    const res = normalizeFindingItem(rf, ctx, false);
    if (res.rejectedStatus === 403 || res.rejectedStatus === 409) {
      return {
        ok: false,
        status: res.rejectedStatus,
        message: res.rejectedMessage ?? MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
      };
    }
    if (res.item) findings.push(res.item);
  }
  const unmappedLedgerBlockers: McFindingItem[] = [];
  const rawUnmapped = Array.isArray(envData['unmappedLedgerBlockers'])
    ? envData['unmappedLedgerBlockers']
    : [];
  for (const ru of rawUnmapped) {
    const res = normalizeFindingItem(ru, ctx, true);
    if (res.rejectedStatus === 403 || res.rejectedStatus === 409) {
      return {
        ok: false,
        status: res.rejectedStatus,
        message: res.rejectedMessage ?? MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
      };
    }
    if (res.item) unmappedLedgerBlockers.push(res.item);
  }
  const sourceErrors: McSourceError[] = [];
  const rawErrors = Array.isArray(envData['sourceErrors']) ? envData['sourceErrors'] : [];
  for (const se of rawErrors) {
    const sr = asRecord(se);
    if (!sr) continue;
    const reqId = typeof sr['requestId'] === 'string' ? safeOpaqueRef(sr['requestId']) : '';
    sourceErrors.push({
      sourceKey: typeof sr['sourceKey'] === 'string' ? sr['sourceKey'] : 'unknown',
      label: typeof sr['label'] === 'string' ? sr['label'] : 'Внешний источник',
      ownerRole: typeof sr['ownerRole'] === 'string' ? sr['ownerRole'] : 'Администратор источника',
      status: typeof sr['status'] === 'number' ? sr['status'] : 503,
      code: typeof sr['code'] === 'string' ? sr['code'] : 'aifina.source.unavailable',
      message: typeof sr['message'] === 'string' ? sr['message'] : 'Источник временно недоступен.',
      blocksClose: sr['blocksClose'] !== false,
      ...(reqId ? {requestId: reqId} : {}),
    });
  }
  const legacyV1 =
    envData['legacyV1'] === true ||
    findings.some(f => !f.originConfirmed) ||
    unmappedLedgerBlockers.some(f => !f.originConfirmed);
  const passed = envData['passed'] === true;
  const hasBlockingSourceError = sourceErrors.some(e => e.blocksClose);
  const effectivePassed =
    typeof envData['effectivePassed'] === 'boolean'
      ? envData['effectivePassed'] && unmappedLedgerBlockers.length === 0 && !hasBlockingSourceError
      : passed && unmappedLedgerBlockers.length === 0 && !hasBlockingSourceError;
  const bookTitle =
    typeof envData['bookTitle'] === 'string' && envData['bookTitle'].trim()
      ? envData['bookTitle'].trim()
      : respBook;
  const checkVersion =
    typeof envData['checkVersion'] === 'string' && envData['checkVersion'].trim()
      ? envData['checkVersion'].trim()
      : 'v1-unversioned';
  return {
    ok: true,
    snapshot: {
      orgId: respOrg,
      bookCode: respBook,
      bookTitle,
      postingPeriod: respPeriod,
      checkVersion,
      ...(typeof envData['policyVersion'] === 'string' ? {policyVersion: envData['policyVersion']} : {}),
      ...(typeof (envData['reconciliationDigest'] ?? envData['readinessSnapshotDigest']) === 'string'
        ? {reconciliationDigest: (envData['reconciliationDigest'] ?? envData['readinessSnapshotDigest']) as string}
        : {}),
      ...(typeof envData['financialFingerprint'] === 'string'
        ? {financialFingerprint: envData['financialFingerprint']}
        : {}),
      ...(typeof envData['sliceId'] === 'string' ? {sliceId: envData['sliceId']} : {}),
      ...(typeof envData['permissionsVersion'] === 'string'
        ? {permissionsVersion: envData['permissionsVersion']}
        : {}),
      passed,
      effectivePassed,
      legacyV1,
      findings,
      unmappedLedgerBlockers,
      sourceErrors,
      ...(typeof envData['activeBatchNotice'] === 'string'
        ? {activeBatchNotice: envData['activeBatchNotice']}
        : {}),
      ...(typeof envData['asOf'] === 'string' ? {asOf: envData['asOf']} : {}),
    },
  };
}

export function readMonthCloseRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): MonthCloseRouteState {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const section = SAFE_SECTION_RE.test(rawSection) ? rawSection : '';
  const rawBook = (params.get('book') ?? '').trim();
  const book = SAFE_ID_RE.test(rawBook) ? rawBook : '';
  const rawPeriod = (params.get('period') ?? '').trim();
  const period = SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '';
  const rawTab = (params.get('mcTab') ?? '').trim();
  const tab: McTab =
    rawTab === 'consent' || rawTab === 'history' || rawTab === 'decision'
      ? rawTab
      : 'readiness';
  const rawFilter = (params.get('mcFilter') ?? '').trim();
  const filter: McSourceFilter =
    rawFilter === 'ledger' || rawFilter === 'copilot' || rawFilter === 'unmapped'
      ? rawFilter
      : 'all';
  const rawQuery = (params.get('mcQ') ?? '').trim().slice(0, 120);
  const rawFinding = (params.get('mcFinding') ?? '').trim().slice(0, 240);
  const rawPos = (params.get('mcPos') ?? '').trim();
  const posNum = /^\d{1,6}$/.test(rawPos) ? Number.parseInt(rawPos, 10) : null;
  const rawRun = (params.get('mcRun') ?? '').trim();
  const runId = SAFE_ID_RE.test(rawRun) ? rawRun : '';
  const rawPart = (params.get('mcPart') ?? '').trim();
  const partKey = SAFE_ID_RE.test(rawPart) ? rawPart : '';
  return {
    section,
    book,
    period,
    tab,
    filter,
    query: rawQuery,
    findingKey: rawFinding,
    pos: posNum,
    runId,
    partKey,
  };
}

export function writeMonthCloseRoute(
  next: Partial<MonthCloseRouteState>,
  mode: 'replace' | 'push' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const setParam = (key: string, val: string) => {
    const prev = url.searchParams.get(key) ?? '';
    if (val === prev) return;
    if (val) url.searchParams.set(key, val);
    else url.searchParams.delete(key);
    changed = true;
  };
  if ('section' in next) setParam('section', next.section && SAFE_SECTION_RE.test(next.section) ? next.section : '');
  if ('book' in next) setParam('book', next.book && SAFE_ID_RE.test(next.book) ? next.book : '');
  if ('period' in next) setParam('period', next.period && SAFE_PERIOD_RE.test(next.period) ? next.period : '');
  if ('tab' in next) setParam('mcTab', next.tab && next.tab !== 'readiness' ? next.tab : '');
  if ('filter' in next) setParam('mcFilter', next.filter && next.filter !== 'all' ? next.filter : '');
  if ('query' in next) setParam('mcQ', (next.query ?? '').trim().slice(0, 120));
  if ('findingKey' in next) setParam('mcFinding', (next.findingKey ?? '').trim().slice(0, 240));
  if ('pos' in next) setParam('mcPos', next.pos !== null && next.pos !== undefined && next.pos >= 0 ? String(next.pos) : '');
  if ('runId' in next) setParam('mcRun', next.runId && SAFE_ID_RE.test(next.runId) ? next.runId : '');
  if ('partKey' in next) setParam('mcPart', next.partKey && SAFE_ID_RE.test(next.partKey) ? next.partKey : '');
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') window.history.pushState({afMonthClose: next.findingKey ?? ''}, '', target);
    else window.history.replaceState(window.history.state, '', target);
  }
}
