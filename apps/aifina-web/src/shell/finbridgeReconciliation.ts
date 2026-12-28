import {safeOpaqueRef} from './accessGuard';
import {formatMoneyMinor} from '../money/wireMoney';
import {parseIntStr, type WireMoney} from './warehouseStock';

export const FINBRIDGE_RECON_SCREEN_ID = 'aifina.finbridge.reconciliation';
export const THREE_WAY_SCHEMA_VERSION = 'finbridge.three_way_recon.v1';
export const LEGACY_TWO_OF_THREE_SCHEMA = 'legacy.2of3';
export const LEGACY_TWO_OF_THREE_LABEL = 'Проверены две суммы из трёх';

export const FINBRIDGE_UNCONFIGURED_MESSAGE =
  'HTTP-маршрут чтения сверки finbridge.effects и назначения дел не подключён в aifina-api (сейчас зарегистрирован только POST /api/v1/seams/finbridge/wakeup). Показано состояние ожидания подключения источника.';
export const FINBRIDGE_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра сверки и оснований обмена (требуется seams.finbridge.read). Запросите доступ у администратора организации.';
export const FINBRIDGE_FOREIGN_SCOPE_MESSAGE =
  'Ответ другой организации, подписки или валюты отклонён. Текущая сверка не изменена.';
export const FINBRIDGE_EMPTY_MESSAGE =
  'По выбранной подписке, валюте и срезу H квитанций сверки и открытых расхождений не найдено.';
export const FINBRIDGE_MISSING_FACT_MESSAGE =
  'Запрошенное основание недоступно или скрыто правами. Автоподмена другой строкой запрещена.';
export const FINBRIDGE_B3_READONLY_NOTICE =
  'Режим сравнения B3: запись в рабочую базу и отправка ACK запрещены. Повторное чтение среза H не формирует проводок.';
export const FINBRIDGE_UNKNOWN_OUTCOME_MESSAGE =
  'Ответ после назначения дела потерян. Не отправляйте повторно новым ключом — проверьте исход команды по сохранённой попытке.';
export const FINBRIDGE_ASSIGN_FORBIDDEN_MESSAGE =
  'Недостаточно прав для назначения дела на разбор (требуется seams.finbridge.manage).';
export const FINBRIDGE_CURRENCY_MIX_MESSAGE =
  'Обнаружено смешение валют. Суммирование разных валют запрещено; выберите одну валюту среза.';
export const FINBRIDGE_OLD_CLIENT_READONLY_MESSAGE =
  'Режим совместимости: показана прежняя квитанция с проверкой двух сумм из трёх. Переход по ней запрещён.';

export const QUARANTINE_REASONS = [
  'UNKNOWN_SCHEMA_VERSION',
  'MISSING_ORIGINAL_FACT_REF',
  'PAYLOAD_CONFLICT_SAME_FACT_REF',
  'VAT_HINT_MISMATCH',
] as const;

export type QuarantineReasonCode = (typeof QUARANTINE_REASONS)[number];

export const QUARANTINE_REASON_LABELS: Record<string, string> = {
  UNKNOWN_SCHEMA_VERSION: 'Подтверждена будущая версия',
  MISSING_ORIGINAL_FACT_REF: 'Нет исходного факта',
  PAYLOAD_CONFLICT_SAME_FACT_REF: 'Тот же ключ с другой экономикой',
  VAT_HINT_MISMATCH: 'Подсказка НДС противоречит правилу',
  DIGEST_MISMATCH: 'Несоответствие контрольной суммы',
  UNMAPPED_ORG: 'Организация не сопоставлена',
};

export const RESPONSIBLE_ROLE_LABELS: Record<string, string> = {
  integrator: 'Интегратор',
  accountant: 'Бухгалтер',
  source_owner: 'Владелец источника',
  methodologist: 'Методолог',
  chief_accountant: 'Главбух',
};

export const EXPOSURE_KIND_LABELS: Record<string, string> = {
  OVER_CAPTURE: 'Превышение списания (over_capture)',
  OVER_REFUND: 'Превышение возврата (over_refund)',
  DISCREPANCY_SHORTAGE: 'Недостача / спорное основание (−)',
  DISCREPANCY_EXCESS: 'Излишек / спорное основание (+)',
};

export function responsibleRoleForReason(reason: string): string {
  switch (reason) {
    case 'UNKNOWN_SCHEMA_VERSION':
      return 'integrator';
    case 'MISSING_ORIGINAL_FACT_REF':
      return 'accountant';
    case 'PAYLOAD_CONFLICT_SAME_FACT_REF':
      return 'source_owner';
    case 'VAT_HINT_MISMATCH':
      return 'methodologist';
    default:
      return '';
  }
}

export type ThreeWayStatusCode =
  | 'INCOMPLETE_TWO_OF_THREE'
  | 'UNVERIFIED_RULE_PENDING'
  | 'VERIFIED'
  | 'DRIFT_DETECTED';

export type FinBridgeTab = 'overview' | 'exposures' | 'openings' | 'receipts';
export type FinBridgeLoadStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'ready'
  | 'empty'
  | 'forbidden'
  | 'error';

export type FinBridgeExposureBasis = {
  readonly sourceFactRef: string;
  readonly cursor: string;
  readonly kind: string;
  readonly account: string;
  readonly amount: string;
};

export type FinBridgeAdjustment = {
  readonly sourceFactRef: string;
  readonly cursor: string;
  readonly debitAccount: string;
  readonly creditAccount: string;
  readonly side: string;
  readonly amount: string;
  readonly exposureKind: string;
};

export type FinBridgeDonorExposure = {
  readonly sourceFactRef: string;
  readonly kind: string;
  readonly amount: string;
};

export type FinBridgeExposureDiff = {
  readonly sourceFactRef: string;
  readonly kind: string;
  readonly localAmount: string;
  readonly donorAmount: string;
  readonly delta: string;
};

/** Exact wire projection of Rust `ThreeWayReceiptRecord` (checkpoint.rs) and legacy 2/3 sentinel. */
export type FinBridgeThreeWayReceipt = {
  readonly schemaVersion: string;
  readonly ruleVersion: string;
  readonly methodologistApproved: boolean;
  readonly currency: string;
  readonly cutoffCursor: string;
  readonly effectVersion: string;
  readonly deltaReceivables: string;
  readonly deltaUnappliedCash: string;
  readonly deltaExposures: string | null;
  readonly localOpenExposuresTotal: string;
  readonly donorOpenExposuresTotal: string | null;
  readonly itemizedChecked: boolean;
  readonly localExposures: readonly FinBridgeExposureBasis[];
  readonly adjustments: readonly FinBridgeAdjustment[];
  readonly donorExposures: readonly FinBridgeDonorExposure[] | null;
  readonly exposureDiffs: readonly FinBridgeExposureDiff[];
  readonly status: ThreeWayStatusCode;
  readonly completenessLabel: string;
  readonly cutoverAllowed: boolean;
  readonly checkedAtUtcMs: string;
  readonly authenticated: boolean;
  readonly legacyTwoOfThree: boolean;
  readonly reconId?: string | undefined;
};

export type FinBridgeCheckpointSummary = {
  readonly id?: string | undefined;
  readonly authenticated: boolean;
  readonly currency: string;
  readonly openAr: string;
  readonly unappliedCash: string;
  readonly exposure: string;
  readonly glAr: string;
  readonly netFx: string;
  readonly glCash: string;
  readonly quarantineAr: string;
  readonly quarantineCash: string;
  readonly delta6201: string;
  readonly delta6202: string;
  readonly checkedMs: string;
};

export type FinBridgeOpeningItem = {
  readonly id: string;
  readonly sourceFactRef: string;
  readonly cursor: string;
  readonly quarantineReasonCode: string;
  readonly responsibleRole: string;
  readonly currency: string;
  readonly arDeltaMinor: string;
  readonly cashDeltaMinor: string;
  readonly deltaBasisSummary: string;
  readonly caseId?: string | undefined;
  readonly assignedTo?: string | undefined;
  readonly status?: string | undefined;
  readonly attemptRef?: string | undefined;
};

export type FinBridgeEffectsSnapshot = {
  readonly orgId: string;
  readonly streamId: string;
  readonly currency: string;
  readonly cutoffCursor: string;
  readonly effectVersion: string;
  readonly processed: string;
  readonly pending: string;
  readonly confirmed: string;
  readonly lag: string;
  readonly knownTail: string;
  readonly complete: boolean;
  readonly syncStatus: string | null;
  readonly ownerId?: string | undefined;
  readonly ownerGeneration?: string | undefined;
  readonly checkpoint: FinBridgeCheckpointSummary | null;
  readonly threeWay: FinBridgeThreeWayReceipt | null;
  readonly openings: readonly FinBridgeOpeningItem[];
  readonly receipts: readonly FinBridgeThreeWayReceipt[];
  readonly permissionsVersion?: string | undefined;
  readonly canRead: boolean;
  readonly canManage: boolean;
  readonly acksSent: string;
  readonly workingWrites: string;
  readonly sourceMode: 'b3_readonly';
  readonly correctiveFactsAfterCutoff?: readonly {
    readonly sourceFactRef: string;
    readonly cursor: string;
    readonly summary: string;
  }[] | undefined;
};

export type FinBridgeEffectsRequest = {
  readonly orgId: string;
  readonly streamId: string;
  readonly currency: string;
  readonly cursor?: string | undefined;
  readonly effectVersion?: string | undefined;
  readonly quarantineReason?: string | undefined;
};

export type FinBridgeAssignCaseRequest = {
  readonly orgId: string;
  readonly streamId: string;
  readonly sourceFactRef: string;
  readonly cutoffCursor: string;
  readonly assignee: string;
  readonly note: string;
  readonly idempotencyKey: string;
  readonly kind?: string | undefined;
};

export type FinBridgeAssignCaseResult = {
  readonly orgId: string;
  readonly streamId: string;
  readonly sourceFactRef: string;
  readonly caseId: string;
  readonly cmdReceiptId: string;
  readonly attemptKey: string;
  readonly assignee: string;
  readonly effects: string;
  readonly idempotencyReplayed: boolean;
};

export type FinBridgeActionLookupRequest = {
  readonly orgId: string;
  readonly attemptKey: string;
  readonly sourceFactRef: string;
};

export type FinBridgeActionLookupResult = {
  readonly found: boolean;
  readonly status: 'accepted' | 'unknown_outcome' | 'rejected_no_effect';
  readonly orgId?: string | undefined;
  readonly sourceFactRef?: string | undefined;
  readonly attemptKey: string;
  readonly caseId?: string | undefined;
  readonly cmdReceiptId?: string | undefined;
  readonly assignee?: string | undefined;
  readonly effects?: string | undefined;
  readonly message?: string | undefined;
};

export type FinBridgePendingAttempt = {
  readonly scopeKey: string;
  readonly orgId: string;
  readonly streamId: string;
  readonly sourceFactRef: string;
  readonly cutoffCursor: string;
  readonly assignee: string;
  readonly note: string;
  readonly idempotencyKey: string;
  readonly status: 'submitting' | 'unknown_outcome' | 'accepted' | 'rejected_no_effect';
  readonly caseId?: string | undefined;
  readonly cmdReceiptId?: string | undefined;
  readonly effects?: string | undefined;
  readonly message: string;
  readonly supportRef?: string | undefined;
};

export type FinBridgeDraftAssignment = {
  assignee: string;
  note: string;
};

export type FinBridgeRouteState = {
  readonly section: string;
  readonly fbView: string;
  readonly streamId: string;
  readonly currency: string;
  readonly cursor: string;
  readonly effectVersion: string;
  readonly reason: string;
  readonly factRef: string;
  readonly tab: FinBridgeTab;
  readonly query: string;
};

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_CURRENCY_RE = /^[A-Z]{3}$/;
const SAFE_CURSOR_RE = /^\d{1,19}$/;

export function scopeKeyForFact(orgId: string, streamId: string, sourceFactRef: string): string {
  return `${orgId}:${streamId}:${sourceFactRef}`;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function readDecimalString(value: unknown, fallback: string | null = null): string | null {
  if (typeof value === 'string') {
    const trimmed = value.trim();
    if (parseIntStr(trimmed) !== null) return trimmed;
  }
  return fallback;
}

function readRequiredDecimal(value: unknown, field: string): string {
  const parsed = readDecimalString(value);
  if (parsed === null) {
    throw new Error(`Invalid integer string for ${field}`);
  }
  return parsed;
}

function readString(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value.trim() : fallback;
}

function normalizeStatusCode(raw: string): ThreeWayStatusCode {
  switch (raw) {
    case 'VERIFIED':
      return 'VERIFIED';
    case 'DRIFT_DETECTED':
      return 'DRIFT_DETECTED';
    case 'UNVERIFIED_RULE_PENDING':
      return 'UNVERIFIED_RULE_PENDING';
    default:
      return 'INCOMPLETE_TWO_OF_THREE';
  }
}

export function labelForThreeWayStatus(status: ThreeWayStatusCode): string {
  switch (status) {
    case 'INCOMPLETE_TWO_OF_THREE':
      return LEGACY_TWO_OF_THREE_LABEL;
    case 'UNVERIFIED_RULE_PENDING':
      return 'Не проверено';
    case 'VERIFIED':
      return 'Сверено';
    case 'DRIFT_DETECTED':
      return 'Есть расхождения';
  }
}

export function formatSignedMinor(minorStr: string, currency: string): string {
  const parsed = parseIntStr(minorStr);
  if (parsed === null) return '—';
  const safeCur = SAFE_CURRENCY_RE.test(currency) ? currency : 'RUB';
  const wire: WireMoney = {minor: parsed.toString(), currency: safeCur};
  if (parsed > 0n) {
    return `+${formatMoneyMinor(wire)}`;
  }
  return formatMoneyMinor(wire);
}

export function formatSignedKopecks(minorStr: string): string {
  const parsed = parseIntStr(minorStr);
  if (parsed === null) return '—';
  if (parsed > 0n) return `+${parsed.toString()}`;
  if (parsed < 0n) return `−${(-parsed).toString()}`;
  return '0';
}

/**
 * Computes `local - donor` using BigInt without ever converting money to JS `number`.
 */
export function subtractMinor(localStr: string, donorStr: string): string | null {
  const a = parseIntStr(localStr);
  const b = parseIntStr(donorStr);
  if (a === null || b === null) return null;
  return (a - b).toString();
}

/**
 * Parses a versioned Rust `ThreeWayReceiptRecord` or `legacy.2of3` JSON object.
 * Re-checks invariants independently so a mislabeled payload can never mark cutover allowed.
 */
export function parseThreeWayReceipt(
  raw: unknown,
  opts: {
    readonly expectedCurrency: string;
    readonly authenticated: boolean;
    readonly fallbackCursor?: string | undefined;
    readonly fallbackVersion?: string | undefined;
    readonly reconId?: string | undefined;
  },
): {ok: true; receipt: FinBridgeThreeWayReceipt} | {ok: false; reason: string} {
  if (!isRecord(raw)) {
    return {ok: false, reason: 'Квитанция сверки имеет неверный формат.'};
  }
  const schemaVersion = readString(raw['schemaVersion'], LEGACY_TWO_OF_THREE_SCHEMA);
  const isLegacy =
    schemaVersion === LEGACY_TWO_OF_THREE_SCHEMA ||
    raw['status'] === 'INCOMPLETE_TWO_OF_THREE' ||
    raw['deltaExposures'] === null;

  const rawCurrency = readString(raw['currency'], opts.expectedCurrency).toUpperCase();
  if (opts.expectedCurrency && rawCurrency && rawCurrency !== opts.expectedCurrency) {
    return {ok: false, reason: FINBRIDGE_CURRENCY_MIX_MESSAGE};
  }

  let deltaReceivables: string;
  let deltaUnappliedCash: string;
  let deltaExposures: string | null;
  let localOpenExposuresTotal: string;
  let donorOpenExposuresTotal: string | null;
  let cutoffCursor: string;
  let effectVersion: string;
  let checkedAtUtcMs: string;

  try {
    deltaReceivables = readDecimalString(raw['deltaReceivables'], '0') ?? '0';
    deltaUnappliedCash = readDecimalString(raw['deltaUnappliedCash'], '0') ?? '0';
    deltaExposures =
      raw['deltaExposures'] === null || raw['deltaExposures'] === undefined
        ? null
        : readRequiredDecimal(raw['deltaExposures'], 'deltaExposures');
    localOpenExposuresTotal = readDecimalString(raw['localOpenExposuresTotal'], '0') ?? '0';
    donorOpenExposuresTotal =
      raw['donorOpenExposuresTotal'] === null || raw['donorOpenExposuresTotal'] === undefined
        ? null
        : readRequiredDecimal(raw['donorOpenExposuresTotal'], 'donorOpenExposuresTotal');
    cutoffCursor = readDecimalString(raw['cutoffCursor'], opts.fallbackCursor ?? '0') ?? '0';
    effectVersion = readDecimalString(raw['effectVersion'], opts.fallbackVersion ?? '0') ?? '0';
    checkedAtUtcMs = readDecimalString(raw['checkedAtUtcMs'], '0') ?? '0';
  } catch {
    return {ok: false, reason: 'Некорректные целочисленные суммы в квитанции сверки.'};
  }

  const localExposures: FinBridgeExposureBasis[] = [];
  if (Array.isArray(raw['localExposures'])) {
    for (const item of raw['localExposures']) {
      if (!isRecord(item)) continue;
      const sourceFactRef = readString(item['sourceFactRef']);
      const amount = readDecimalString(item['amount']);
      if (!sourceFactRef || amount === null) continue;
      localExposures.push({
        sourceFactRef,
        cursor: readDecimalString(item['cursor'], cutoffCursor) ?? cutoffCursor,
        kind: readString(item['kind'], 'DISCREPANCY_EXCESS'),
        account: readString(item['account'], '76.09'),
        amount,
      });
    }
  }

  const adjustments: FinBridgeAdjustment[] = [];
  if (Array.isArray(raw['adjustments'])) {
    for (const item of raw['adjustments']) {
      if (!isRecord(item)) continue;
      const sourceFactRef = readString(item['sourceFactRef']);
      const amount = readDecimalString(item['amount']);
      if (!sourceFactRef || amount === null) continue;
      adjustments.push({
        sourceFactRef,
        cursor: readDecimalString(item['cursor'], cutoffCursor) ?? cutoffCursor,
        debitAccount: readString(item['debitAccount']),
        creditAccount: readString(item['creditAccount']),
        side: readString(item['side']),
        amount,
        exposureKind: readString(item['exposureKind']),
      });
    }
  }

  let donorExposures: FinBridgeDonorExposure[] | null = null;
  if (Array.isArray(raw['donorExposures'])) {
    donorExposures = [];
    for (const item of raw['donorExposures']) {
      if (!isRecord(item)) continue;
      const sourceFactRef = readString(item['sourceFactRef']);
      const amount = readDecimalString(item['amount']);
      if (!sourceFactRef || amount === null) continue;
      donorExposures.push({
        sourceFactRef,
        kind: readString(item['kind'], 'DISCREPANCY_EXCESS'),
        amount,
      });
    }
  }

  const exposureDiffs: FinBridgeExposureDiff[] = [];
  if (Array.isArray(raw['exposureDiffs'])) {
    for (const item of raw['exposureDiffs']) {
      if (!isRecord(item)) continue;
      const sourceFactRef = readString(item['sourceFactRef']);
      const localAmount = readDecimalString(item['localAmount']);
      const donorAmount = readDecimalString(item['donorAmount']);
      const delta = readDecimalString(item['delta']);
      if (!sourceFactRef || localAmount === null || donorAmount === null || delta === null) continue;
      exposureDiffs.push({
        sourceFactRef,
        kind: readString(item['kind'], 'DISCREPANCY_EXCESS'),
        localAmount,
        donorAmount,
        delta,
      });
    }
  }

  const itemizedChecked = raw['itemizedChecked'] === true;
  const methodologistApproved = raw['methodologistApproved'] === true;
  const rawStatus = normalizeStatusCode(readString(raw['status'], 'INCOMPLETE_TWO_OF_THREE'));

  const hasNonZeroDelta =
    parseIntStr(deltaReceivables) !== 0n ||
    parseIntStr(deltaUnappliedCash) !== 0n ||
    (deltaExposures !== null && parseIntStr(deltaExposures) !== 0n);
  const hasItemDiffs = exposureDiffs.some(d => parseIntStr(d.delta) !== 0n);

  // Independently derive status so even an erroneous server flag cannot hide drift or authorize legacy 2/3.
  let status: ThreeWayStatusCode;
  if (isLegacy) {
    status = 'INCOMPLETE_TWO_OF_THREE';
  } else if (hasNonZeroDelta || hasItemDiffs || rawStatus === 'DRIFT_DETECTED') {
    status = 'DRIFT_DETECTED';
  } else if (!methodologistApproved || rawStatus === 'UNVERIFIED_RULE_PENDING') {
    status = 'UNVERIFIED_RULE_PENDING';
  } else if (!opts.authenticated) {
    status = 'UNVERIFIED_RULE_PENDING';
  } else {
    status = rawStatus;
  }

  const cutoverAllowed =
    !isLegacy &&
    status === 'VERIFIED' &&
    raw['cutoverAllowed'] === true &&
    methodologistApproved &&
    opts.authenticated &&
    !hasNonZeroDelta &&
    !hasItemDiffs &&
    deltaExposures === '0';

  const completenessLabel = isLegacy
    ? LEGACY_TWO_OF_THREE_LABEL
    : labelForThreeWayStatus(status);

  return {
    ok: true,
    receipt: {
      schemaVersion,
      ruleVersion: readString(raw['ruleVersion'], isLegacy ? 'legacy' : 'unversioned'),
      methodologistApproved,
      currency: rawCurrency || opts.expectedCurrency,
      cutoffCursor,
      effectVersion,
      deltaReceivables,
      deltaUnappliedCash,
      deltaExposures,
      localOpenExposuresTotal,
      donorOpenExposuresTotal,
      itemizedChecked,
      localExposures,
      adjustments,
      donorExposures,
      exposureDiffs,
      status,
      completenessLabel,
      cutoverAllowed,
      checkedAtUtcMs,
      authenticated: opts.authenticated,
      legacyTwoOfThree: isLegacy,
      ...(opts.reconId ? {reconId: opts.reconId} : {}),
    },
  };
}

function parseCheckpoint(raw: unknown, expectedCurrency: string): FinBridgeCheckpointSummary | null {
  if (!isRecord(raw)) return null;
  const currency = readString(raw['currency'], expectedCurrency).toUpperCase();
  return {
    ...(typeof raw['id'] === 'string' && raw['id'] ? {id: raw['id']} : {}),
    authenticated: raw['authenticated'] === '1' || raw['authenticated'] === true,
    currency,
    openAr: readDecimalString(raw['open_ar'], '0') ?? '0',
    unappliedCash: readDecimalString(raw['unapplied_cash'], '0') ?? '0',
    exposure: readDecimalString(raw['exposure'], '0') ?? '0',
    glAr: readDecimalString(raw['gl_ar'], '0') ?? '0',
    netFx: readDecimalString(raw['net_fx'], '0') ?? '0',
    glCash: readDecimalString(raw['gl_cash'], '0') ?? '0',
    quarantineAr: readDecimalString(raw['quarantine_ar'], '0') ?? '0',
    quarantineCash: readDecimalString(raw['quarantine_cash'], '0') ?? '0',
    delta6201: readDecimalString(raw['delta_6201'], '0') ?? '0',
    delta6202: readDecimalString(raw['delta_6202'], '0') ?? '0',
    checkedMs: readDecimalString(raw['checked_ms'], '0') ?? '0',
  };
}

function parseOpenings(raw: unknown, expectedCurrency: string): FinBridgeOpeningItem[] {
  if (!Array.isArray(raw)) return [];
  const items: FinBridgeOpeningItem[] = [];
  for (const row of raw) {
    if (!isRecord(row)) continue;
    const id = readString(row['id']);
    const sourceFactRef = readString(row['source_fact_ref'] ?? row['sourceFactRef']);
    if (!id && !sourceFactRef) continue;
    const reason = readString(
      row['quarantine_reason_code'] ?? row['quarantineReasonCode'],
      'UNKNOWN_SCHEMA_VERSION',
    );
    const responsibleRole =
      readString(row['responsible_role'] ?? row['responsibleRole']) ||
      responsibleRoleForReason(reason);
    items.push({
      id: id || sourceFactRef,
      sourceFactRef: sourceFactRef || id,
      cursor: readDecimalString(row['cursor_seq'] ?? row['cursor'], '0') ?? '0',
      quarantineReasonCode: reason,
      responsibleRole,
      currency: readString(row['currency'], expectedCurrency).toUpperCase(),
      arDeltaMinor: readDecimalString(row['ar_delta_minor'] ?? row['arDeltaMinor'], '0') ?? '0',
      cashDeltaMinor: readDecimalString(row['cash_delta_minor'] ?? row['cashDeltaMinor'], '0') ?? '0',
      deltaBasisSummary: readString(row['delta_basis_jcs'] ?? row['deltaBasisSummary']),
      ...(typeof row['caseId'] === 'string' && row['caseId'] ? {caseId: row['caseId']} : {}),
      ...(typeof row['assignedTo'] === 'string' && row['assignedTo'] ? {assignedTo: row['assignedTo']} : {}),
      ...(typeof row['status'] === 'string' && row['status'] ? {status: row['status']} : {}),
      ...(typeof row['attemptRef'] === 'string' && row['attemptRef'] ? {attemptRef: row['attemptRef']} : {}),
    });
  }
  return items;
}

/**
 * Parses the real `finbridge.effects` QueryPage payload (as returned by `read.rs`),
 * wrapped either directly or in `{ data }`.
 */
export function parseFinBridgeEffectsPayload(
  raw: unknown,
  expected: {
    readonly orgId: string;
    readonly streamId: string;
    readonly currency: string;
    readonly canRead: boolean;
    readonly canManage: boolean;
    readonly permissionsVersion?: string | undefined;
  },
): {ok: true; snapshot: FinBridgeEffectsSnapshot} | {ok: false; status: number; message: string} {
  if (!expected.canRead) {
    return {ok: false, status: 403, message: FINBRIDGE_FORBIDDEN_MESSAGE};
  }
  if (!isRecord(raw)) {
    return {ok: false, status: 502, message: 'Некорректный ответ finbridge.effects.'};
  }
  const data = isRecord(raw['data']) ? raw['data'] : raw;
  const orgId = readString(data['orgId'], expected.orgId);
  const streamId = readString(data['streamId'], expected.streamId);
  if (expected.orgId && orgId && orgId !== expected.orgId) {
    return {ok: false, status: 403, message: FINBRIDGE_FOREIGN_SCOPE_MESSAGE};
  }
  if (expected.streamId && streamId && streamId !== expected.streamId) {
    return {ok: false, status: 403, message: FINBRIDGE_FOREIGN_SCOPE_MESSAGE};
  }

  const currency = readString(data['currency'], expected.currency).toUpperCase();
  if (expected.currency && currency && currency !== expected.currency.toUpperCase()) {
    return {ok: false, status: 422, message: FINBRIDGE_CURRENCY_MIX_MESSAGE};
  }

  const cutoffRec = isRecord(data['cutoff']) ? data['cutoff'] : null;
  const cutoffCursor =
    readDecimalString(cutoffRec?.['cursor'] ?? data['cutoffCursor'] ?? data['processed'], '0') ?? '0';
  const effectVersion =
    readDecimalString(
      cutoffRec?.['effectVersion'] ?? data['effectVersion'],
      '0',
    ) ?? '0';

  const processed = readDecimalString(data['processed'], cutoffCursor) ?? cutoffCursor;
  const pending = readDecimalString(data['pending'], '0') ?? '0';
  const confirmed = readDecimalString(data['confirmed'], '0') ?? '0';
  const lag = readDecimalString(data['lag'], '0') ?? '0';
  const knownTail = readDecimalString(data['knownTail'], processed) ?? processed;
  const complete =
    data['complete'] === false
      ? false
      : (parseIntStr(lag) ?? 0n) === 0n;

  const checkpoint = parseCheckpoint(data['checkpoint'], expected.currency);
  if (checkpoint && checkpoint.currency && checkpoint.currency !== expected.currency.toUpperCase()) {
    return {ok: false, status: 422, message: FINBRIDGE_CURRENCY_MIX_MESSAGE};
  }

  const negateDecimalStr = (raw: string): string => {
    const parsed = parseIntStr(raw);
    if (parsed === null) return raw;
    return (parsed === 0n ? 0n : -parsed).toString();
  };

  const authenticated = checkpoint ? checkpoint.authenticated : false;
  let threeWay: FinBridgeThreeWayReceipt | null = null;
  if (isRecord(data['threeWay'])) {
    const parsedTw = parseThreeWayReceipt(data['threeWay'], {
      expectedCurrency: expected.currency.toUpperCase(),
      authenticated,
      fallbackCursor: cutoffCursor,
      fallbackVersion: effectVersion,
      reconId: checkpoint?.id,
    });
    if (!parsedTw.ok) {
      return {ok: false, status: 422, message: parsedTw.reason};
    }
    // Preserve checkpoint deltas if legacy 2/3 JSON didn't repeat them (negate donor-local to local-donor).
    if (parsedTw.receipt.legacyTwoOfThree && checkpoint) {
      threeWay = {
        ...parsedTw.receipt,
        deltaReceivables: negateDecimalStr(checkpoint.delta6201),
        deltaUnappliedCash: negateDecimalStr(checkpoint.delta6202),
      };
    } else {
      threeWay = parsedTw.receipt;
    }
  } else if (checkpoint) {
    threeWay = {
      schemaVersion: LEGACY_TWO_OF_THREE_SCHEMA,
      ruleVersion: 'legacy',
      methodologistApproved: false,
      currency: checkpoint.currency || expected.currency.toUpperCase(),
      cutoffCursor,
      effectVersion,
      deltaReceivables: negateDecimalStr(checkpoint.delta6201),
      deltaUnappliedCash: negateDecimalStr(checkpoint.delta6202),
      deltaExposures: null,
      localOpenExposuresTotal: '0',
      donorOpenExposuresTotal: null,
      itemizedChecked: false,
      localExposures: [],
      adjustments: [],
      donorExposures: null,
      exposureDiffs: [],
      status: 'INCOMPLETE_TWO_OF_THREE',
      completenessLabel: LEGACY_TWO_OF_THREE_LABEL,
      cutoverAllowed: false,
      checkedAtUtcMs: checkpoint.checkedMs,
      authenticated: checkpoint.authenticated,
      legacyTwoOfThree: true,
      ...(checkpoint.id ? {reconId: checkpoint.id} : {}),
    };
  }

  const receipts: FinBridgeThreeWayReceipt[] = [];
  if (Array.isArray(data['receipts'])) {
    for (const r of data['receipts']) {
      if (!isRecord(r)) continue;
      const parsed = parseThreeWayReceipt(r, {
        expectedCurrency: expected.currency.toUpperCase(),
        authenticated: r['authenticated'] === true || r['authenticated'] === '1' || authenticated,
        fallbackCursor: cutoffCursor,
        fallbackVersion: effectVersion,
        reconId: typeof r['reconId'] === 'string' ? r['reconId'] : undefined,
      });
      if (parsed.ok) receipts.push(parsed.receipt);
    }
  }
  if (receipts.length === 0 && threeWay) {
    receipts.push(threeWay);
  }

  const openings = parseOpenings(data['openings'], expected.currency.toUpperCase());
  const ownerLease = isRecord(data['ownerLease']) ? data['ownerLease'] : null;
  const ownerId = ownerLease
    ? (typeof ownerLease['owner'] === 'string' && ownerLease['owner'].trim()
      ? ownerLease['owner']
      : (typeof ownerLease['ownerId'] === 'string' && ownerLease['ownerId'].trim()
        ? ownerLease['ownerId']
        : undefined))
    : undefined;
  const ownerGeneration = ownerLease
    ? (typeof ownerLease['generation'] === 'number' && Number.isSafeInteger(ownerLease['generation']) && ownerLease['generation'] >= 0
      ? String(ownerLease['generation'])
      : (readDecimalString(ownerLease['generation']) ?? undefined))
    : undefined;

  const correctiveFactsAfterCutoff: {sourceFactRef: string; cursor: string; summary: string}[] = [];
  if (Array.isArray(data['correctiveFactsAfterCutoff'])) {
    const cutoffBig = parseIntStr(cutoffCursor) ?? 0n;
    for (const row of data['correctiveFactsAfterCutoff']) {
      if (!isRecord(row)) continue;
      const ref = readString(row['sourceFactRef']);
      const cur = readDecimalString(row['cursor']);
      if (!ref || cur === null) continue;
      const curBig = parseIntStr(cur);
      if (curBig !== null && curBig > cutoffBig) {
        correctiveFactsAfterCutoff.push({
          sourceFactRef: ref,
          cursor: cur,
          summary: readString(row['summary']),
        });
      }
    }
  }

  return {
    ok: true,
    snapshot: {
      orgId,
      streamId,
      currency: expected.currency.toUpperCase(),
      cutoffCursor,
      effectVersion,
      processed,
      pending,
      confirmed,
      lag,
      knownTail,
      complete,
      syncStatus: typeof data['syncStatus'] === 'string' ? data['syncStatus'] : null,
      ...(ownerId !== undefined ? {ownerId} : {}),
      ...(ownerGeneration !== undefined ? {ownerGeneration} : {}),
      checkpoint,
      threeWay,
      openings,
      receipts,
      ...(expected.permissionsVersion ? {permissionsVersion: expected.permissionsVersion} : {}),
      canRead: expected.canRead,
      canManage: expected.canManage,
      acksSent: '0',
      workingWrites: '0',
      sourceMode: 'b3_readonly',
      ...(correctiveFactsAfterCutoff.length > 0 ? {correctiveFactsAfterCutoff} : {}),
    },
  };
}

export type FinBridgeVerdict = {
  readonly status: ThreeWayStatusCode | 'INCOMPLETE_LAG';
  readonly label: string;
  readonly cutoverAllowed: boolean;
  readonly disputedCount: number;
};

/**
 * Computes the UI reconciliation verdict strictly from the snapshot.
 * Zero aggregate delta NEVER hides non-zero itemized diffs, and lag/incompleteness
 * ALWAYS revokes "Сверено".
 */
export function evaluateFinBridgeVerdict(snapshot: FinBridgeEffectsSnapshot): FinBridgeVerdict {
  const tw = snapshot.threeWay;
  if (!tw) {
    return {
      status: 'INCOMPLETE_LAG',
      label: 'Не проверено',
      cutoverAllowed: false,
      disputedCount: snapshot.openings.length,
    };
  }
  const diffCount = tw.exposureDiffs.filter(d => parseIntStr(d.delta) !== 0n).length;
  const disputedCount = diffCount > 0 ? diffCount : snapshot.openings.length;

  if (tw.legacyTwoOfThree) {
    return {
      status: 'INCOMPLETE_TWO_OF_THREE',
      label: LEGACY_TWO_OF_THREE_LABEL,
      cutoverAllowed: false,
      disputedCount,
    };
  }

  const hasDeltaDrift =
    parseIntStr(tw.deltaReceivables) !== 0n ||
    parseIntStr(tw.deltaUnappliedCash) !== 0n ||
    (tw.deltaExposures !== null && parseIntStr(tw.deltaExposures) !== 0n) ||
    diffCount > 0;

  if (hasDeltaDrift || tw.status === 'DRIFT_DETECTED') {
    return {
      status: 'DRIFT_DETECTED',
      label: 'Есть расхождения',
      cutoverAllowed: false,
      disputedCount,
    };
  }

  const lagVal = parseIntStr(snapshot.lag) ?? 0n;
  if (!snapshot.complete || lagVal > 0n) {
    return {
      status: 'INCOMPLETE_LAG',
      label: 'Срез неполный (есть отставание)',
      cutoverAllowed: false,
      disputedCount,
    };
  }

  if (!tw.methodologistApproved || tw.status === 'UNVERIFIED_RULE_PENDING') {
    return {
      status: 'UNVERIFIED_RULE_PENDING',
      label: 'Не проверено',
      cutoverAllowed: false,
      disputedCount,
    };
  }

  return {
    status: 'VERIFIED',
    label: 'Сверено',
    cutoverAllowed: tw.cutoverAllowed && snapshot.complete && lagVal === 0n,
    disputedCount: 0,
  };
}

export function filterFinBridgeOpenings(
  openings: readonly FinBridgeOpeningItem[],
  reasonFilter: string,
  searchQuery: string,
): FinBridgeOpeningItem[] {
  const q = searchQuery.trim().toLowerCase();
  return openings.filter(item => {
    if (reasonFilter && reasonFilter !== 'all' && item.quarantineReasonCode !== reasonFilter) {
      return false;
    }
    if (!q) return true;
    return (
      item.sourceFactRef.toLowerCase().includes(q) ||
      item.quarantineReasonCode.toLowerCase().includes(q) ||
      (QUARANTINE_REASON_LABELS[item.quarantineReasonCode] ?? '').toLowerCase().includes(q) ||
      item.responsibleRole.toLowerCase().includes(q) ||
      (item.assignedTo ?? '').toLowerCase().includes(q) ||
      item.cursor.includes(q)
    );
  });
}

export function filterFinBridgeDiffs(
  diffs: readonly FinBridgeExposureDiff[],
  searchQuery: string,
): FinBridgeExposureDiff[] {
  const q = searchQuery.trim().toLowerCase();
  if (!q) return [...diffs];
  return diffs.filter(
    item =>
      item.sourceFactRef.toLowerCase().includes(q) ||
      item.kind.toLowerCase().includes(q) ||
      (EXPOSURE_KIND_LABELS[item.kind] ?? '').toLowerCase().includes(q),
  );
}

export function makeFinBridgeIdempotencyKey(): string {
  const raw =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID().replaceAll('-', '')
      : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 12)}`;
  return `fb_assign_${raw}`.slice(0, 64);
}

export function readFinBridgeRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): FinBridgeRouteState {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawView = (params.get('fbView') ?? '').trim();
  const rawSub = (params.get('fbSub') ?? '').trim();
  const rawCur = (params.get('fbCur') ?? '').trim().toUpperCase();
  const rawCursor = (params.get('fbCursor') ?? '').trim();
  const rawVer = (params.get('fbVer') ?? '').trim();
  const rawReason = (params.get('fbReason') ?? '').trim();
  const rawFact = (params.get('fbFact') ?? '').trim();
  const rawTab = (params.get('fbTab') ?? '').trim();
  const rawQuery = (params.get('fbQ') ?? '').trim().slice(0, 120);

  const tab: FinBridgeTab =
    rawTab === 'exposures' || rawTab === 'openings' || rawTab === 'receipts'
      ? rawTab
      : 'overview';

  return {
    section: SAFE_ID_RE.test(rawSection) ? rawSection : '',
    fbView: rawView === 'billium_recon' ? rawView : '',
    streamId: SAFE_ID_RE.test(rawSub) ? rawSub : '',
    currency: SAFE_CURRENCY_RE.test(rawCur) ? rawCur : 'RUB',
    cursor: SAFE_CURSOR_RE.test(rawCursor) ? rawCursor : '',
    effectVersion: SAFE_CURSOR_RE.test(rawVer) ? rawVer : '',
    reason: SAFE_ID_RE.test(rawReason) ? rawReason : '',
    factRef: safeOpaqueRef(rawFact) ? rawFact : '',
    tab,
    query: rawQuery,
  };
}

export function writeFinBridgeRoute(
  patch: Partial<{
    readonly section: string;
    readonly fbView: string;
    readonly streamId: string;
    readonly currency: string;
    readonly cursor: string;
    readonly effectVersion: string;
    readonly reason: string;
    readonly factRef: string;
    readonly tab: FinBridgeTab | '';
    readonly query: string;
  }>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const apply = (param: string, value: string | undefined) => {
    if (value === undefined) return;
    const prev = url.searchParams.get(param) ?? '';
    if (prev === value) return;
    if (value) url.searchParams.set(param, value);
    else url.searchParams.delete(param);
    changed = true;
  };
  apply('section', patch.section);
  apply('fbView', patch.fbView);
  apply('fbSub', patch.streamId);
  apply('fbCur', patch.currency);
  apply('fbCursor', patch.cursor);
  apply('fbVer', patch.effectVersion);
  apply('fbReason', patch.reason);
  apply('fbFact', patch.factRef);
  apply('fbTab', patch.tab);
  apply('fbQ', patch.query);
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState({afFinBridge: patch.factRef ?? patch.fbView ?? ''}, '', target);
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}
