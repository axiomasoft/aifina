import {safeOpaqueRef} from './accessGuard';
import type {WireMoney} from './warehouseStock';

export const MONTH_CLOSE_CONSENT_SCHEMA_V2 = '2';
export const MONTH_CLOSE_STALE_POLICY_MESSAGE =
  'Версия политики или среза изменилась. Прежнее согласие недействительно — пересмотрите состав и подтвердите заново.';
export const MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE =
  'Присутствует блокирующая причина. Даже с принятым предупреждением MC-36 запуск закрытия запрещён.';
export const MONTH_CLOSE_WRITE_DISABLED_MESSAGE =
  'Приём новых запусков закрытия временно отключён (503). Доступны сверка прежней квитанции по исходному ключу и чтение истории.';
export const MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE =
  'Несовместимая версия клиента: запись заблокирована (426), исторические квитанции и чтение доступны.';
export const MONTH_CLOSE_UNKNOWN_OUTCOME_MESSAGE =
  'Ответ после отправки потерян. Не запускайте повторно новым ключом — проверьте исход по сохранённому ключу намерения.';
export const MONTH_CLOSE_TAMPERED_BODY_MESSAGE =
  'Тело запроса не совпадает с сохранённым отпечатком ключа намерения. Повтор отклонён.';
export const MONTH_CLOSE_RECONCILE_CHANGED_MESSAGE =
  'Изменился результат сверки при равном финансовом отпечатке. Устаревшее действие остановлено до быстрого возврата.';
export const MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE =
  'Запрошенный запуск закрытия не найден в истории этой книги и периода. Активный запуск не подставляется.';
export const MONTH_CLOSE_FOREIGN_CONSENT_MESSAGE =
  'Ответ другой компании или роли отклонён. Текущая история и квитанция не изменены.';

const SAFE_INT_RE = /^-?\d+$/;

export type McConsentRoleCaps = {
  readonly canViewReadiness: boolean;
  readonly canAckWarning: boolean;
  readonly canConfirmSoftClose: boolean;
  readonly canViewDetail: boolean;
  readonly readOnlyReason?: string;
};

export type McWarningAck = {
  readonly ruleCode: string;
  readonly authorId: string;
  readonly policyVersion: string;
  readonly reason: string;
  readonly acknowledgedAt?: string;
};

export type McBudgetSlice = {
  readonly budgetVersion: string;
  readonly planAmount: WireMoney;
  readonly actualAmount: WireMoney;
  readonly nextPeriodPlan?: WireMoney;
  readonly nextPeriodLabel?: string;
};

export type McConsentDraft = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly expectedPolicyVersion: string;
  readonly expectedReconciliationDigest: string;
  readonly expectedFinancialFingerprint: string;
  readonly expectedPredecessorRunId?: string;
  readonly budget: McBudgetSlice;
  readonly warningAcks: readonly McWarningAck[];
  readonly hasBlockingFinding: boolean;
  readonly clientContractVersion?: string;
};

export type McRunOriginStatus = 'CONFIRMED_V2' | 'LEGACY_V1_UNKNOWN';
export type McRunStatus = 'SUCCEEDED' | 'SUPERSEDED' | 'FAILED';

export type McRunRecord = {
  readonly id: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly status: McRunStatus;
  readonly supersededRunId?: string | null;
  readonly originStatus: McRunOriginStatus;
  readonly schemaVersion: number;
  readonly originConfirmed: boolean;
  readonly refreshRequired: boolean;
  readonly detailAllowed: boolean;
  readonly authorId?: string;
  readonly intentKey?: string;
  readonly permissionEpoch?: number;
  readonly policyVersion?: string;
  readonly periodLockEpoch?: number;
  readonly budgetVersion?: string;
  readonly budgetVariance?: WireMoney;
  readonly readinessSnapshotDigest?: string;
  readonly outcomeKind?: string;
  readonly financialFingerprint?: string;
  readonly reconciliationDigest?: string;
  readonly reversalCount?: number;
  readonly emittedEntryIds?: readonly string[];
  readonly recordedAtMs?: number;
};

export type McRunRequestPayload = {
  readonly schemaVersion: '2';
  readonly intentKey: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly expectedPolicyVersion: string;
  readonly expectedReconciliationDigest: string;
  readonly expectedFinancialFingerprint: string;
  readonly supersededRunId?: string;
  readonly budget: {
    readonly budgetVersion: string;
    readonly planAmount: WireMoney;
    readonly actualAmount: WireMoney;
  };
  readonly warningAcks: readonly McWarningAck[];
  readonly requireSoftCloseRole: boolean;
  readonly clientContractVersion?: string;
};

export type McRunSubmitResponse = {
  readonly closeRunId: string;
  readonly supersededRunId?: string | null;
  readonly intentKey: string;
  readonly cmdReceiptId: string;
  readonly status: McRunStatus;
  readonly outcome: string;
  readonly idempotencyReplayed: boolean;
  readonly budgetVariance?: WireMoney;
  readonly emittedEntryIds: readonly string[];
  readonly reversalCount?: number;
  readonly policyVersion?: string;
};

export type McActionAttemptOutcome =
  | 'idle'
  | 'submitting'
  | 'committed'
  | 'unknown_outcome'
  | 'rejected'
  | 'write_disabled'
  | 'read_only_client'
  | 'forbidden';

export type McPendingAttemptState = {
  readonly intentKey: string;
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly policyVersion: string;
  readonly reconciliationDigest: string;
  readonly financialFingerprint: string;
  readonly budgetVersion: string;
  readonly outcome: McActionAttemptOutcome;
  readonly closeRunId?: string;
  readonly cmdReceiptId?: string;
  readonly idempotencyReplayed?: boolean;
  readonly budgetVariance?: WireMoney;
  readonly reversalCount?: number;
  readonly emittedEntryIds?: readonly string[];
  readonly message: string;
  readonly supportRef?: string;
};

export type MonthCloseRunsRequest = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly closeRunId?: string;
};

export type MonthCloseActionLookupRequest = {
  readonly orgId: string;
  readonly intentKey: string;
  readonly intentDigest?: string;
  readonly role?: string;
};

export type MonthCloseActionLookupResult = {
  readonly found: boolean;
  readonly status: McRunStatus | 'UNKNOWN' | 'REJECTED';
  readonly closeRunId?: string;
  readonly cmdReceiptId?: string;
  readonly intentKey: string;
  readonly idempotencyReplayed?: boolean;
  readonly budgetVariance?: WireMoney;
  readonly reversalCount?: number;
  readonly message?: string;
};

export function computeBudgetVariance(budget: McBudgetSlice): WireMoney | null {
  if (budget.planAmount.currency !== budget.actualAmount.currency) return null;
  if (!SAFE_INT_RE.test(budget.planAmount.minor) || !SAFE_INT_RE.test(budget.actualAmount.minor)) {
    return null;
  }
  const diff = BigInt(budget.actualAmount.minor) - BigInt(budget.planAmount.minor);
  return {
    minor: diff.toString(),
    currency: budget.actualAmount.currency,
  };
}

export function resolveRoleCapabilities(
  role: string,
  clientContractVersion = '1.0',
): McConsentRoleCaps {
  const isReadOnlyClient = clientContractVersion.trim() === '0.9';
  const baseCaps: McConsentRoleCaps = (() => {
    switch (role) {
      case 'cfo':
        return {
          canViewReadiness: true,
          canAckWarning: true,
          canConfirmSoftClose: true,
          canViewDetail: true,
        };
      case 'chief_accountant':
        return {
          canViewReadiness: true,
          canAckWarning: true,
          canConfirmSoftClose: false,
          canViewDetail: true,
          readOnlyReason: 'Главбух проверяет готовность и принимает предупреждения; мягкое закрытие выполняет CFO.',
        };
      case 'owner':
        return {
          canViewReadiness: true,
          canAckWarning: false,
          canConfirmSoftClose: true,
          canViewDetail: true,
        };
      default:
        return {
          canViewReadiness: false,
          canAckWarning: false,
          canConfirmSoftClose: false,
          canViewDetail: false,
          readOnlyReason: 'Текущая роль не имеет права запускать закрытие месяца.',
        };
    }
  })();
  if (isReadOnlyClient) {
    return {
      ...baseCaps,
      canAckWarning: false,
      canConfirmSoftClose: false,
      readOnlyReason: MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
    };
  }
  return baseCaps;
}

export type ConsentPrecheckResult =
  | {readonly ok: true}
  | {readonly ok: false; readonly code: string; readonly message: string};

export function validateConsentBeforeSubmit(
  draft: McConsentDraft,
  live: {
    readonly policyVersion: string;
    readonly reconciliationDigest: string;
    readonly financialFingerprint: string;
    readonly hasBlockingFinding: boolean;
    readonly activeRunId?: string | null;
  },
  caps: McConsentRoleCaps,
): ConsentPrecheckResult {
  if (draft.clientContractVersion === '0.9') {
    return {
      ok: false,
      code: 'aifina.contract.incompatible_version',
      message: MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
    };
  }
  if (!caps.canConfirmSoftClose) {
    return {
      ok: false,
      code: 'aifina.authz.permission_denied',
      message: caps.readOnlyReason ?? 'Роль не допускается к запуску закрытия месяца.',
    };
  }
  if (draft.hasBlockingFinding || live.hasBlockingFinding) {
    return {
      ok: false,
      code: 'aifina.ledger.close_blocked',
      message: MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE,
    };
  }
  if (draft.expectedPolicyVersion !== live.policyVersion) {
    return {
      ok: false,
      code: 'aifina.ledger.policy_version_stale',
      message: `${MONTH_CLOSE_STALE_POLICY_MESSAGE} (ожидалась ${draft.expectedPolicyVersion}, активна ${live.policyVersion})`,
    };
  }
  if (
    draft.expectedFinancialFingerprint === live.financialFingerprint &&
    draft.expectedReconciliationDigest !== live.reconciliationDigest
  ) {
    return {
      ok: false,
      code: 'aifina.ledger.reconciliation_changed',
      message: MONTH_CLOSE_RECONCILE_CHANGED_MESSAGE,
    };
  }
  if (
    draft.expectedReconciliationDigest !== live.reconciliationDigest ||
    draft.expectedFinancialFingerprint !== live.financialFingerprint
  ) {
    return {
      ok: false,
      code: 'aifina.ledger.slice_changed',
      message: MONTH_CLOSE_STALE_POLICY_MESSAGE,
    };
  }
  if (
    draft.expectedPredecessorRunId &&
    live.activeRunId &&
    draft.expectedPredecessorRunId !== live.activeRunId
  ) {
    return {
      ok: false,
      code: 'aifina.ledger.predecessor_stale',
      message: `Устаревший предшественник ${draft.expectedPredecessorRunId}: активный запуск ${live.activeRunId}.`,
    };
  }
  return {ok: true};
}

export function buildMonthCloseRunPayload(
  intentKey: string,
  draft: McConsentDraft,
): McRunRequestPayload {
  return {
    schemaVersion: MONTH_CLOSE_CONSENT_SCHEMA_V2,
    intentKey,
    bookCode: draft.bookCode,
    postingPeriod: draft.postingPeriod,
    expectedPolicyVersion: draft.expectedPolicyVersion,
    expectedReconciliationDigest: draft.expectedReconciliationDigest,
    expectedFinancialFingerprint: draft.expectedFinancialFingerprint,
    ...(draft.expectedPredecessorRunId ? {supersededRunId: draft.expectedPredecessorRunId} : {}),
    budget: {
      budgetVersion: draft.budget.budgetVersion,
      planAmount: draft.budget.planAmount,
      actualAmount: draft.budget.actualAmount,
    },
    warningAcks: draft.warningAcks,
    requireSoftCloseRole: true,
    ...(draft.clientContractVersion ? {clientContractVersion: draft.clientContractVersion} : {}),
  };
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

export function parseMonthCloseRunsPayload(
  raw: unknown,
  ctx: {readonly orgId: string; readonly bookCode: string; readonly postingPeriod: string},
): {readonly ok: true; readonly runs: readonly McRunRecord[]} | {readonly ok: false; readonly status: number; readonly message: string} {
  const root = asRecord(raw);
  const envData = root && asRecord(root['data']) ? (root['data'] as Record<string, unknown>) : root;
  if (!envData) return {ok: false, status: 500, message: 'Некорректный ответ истории запусков.'};
  const respOrg = typeof envData['orgId'] === 'string' ? envData['orgId'] : ctx.orgId;
  if (ctx.orgId && respOrg && respOrg !== ctx.orgId) {
    return {ok: false, status: 403, message: MONTH_CLOSE_FOREIGN_CONSENT_MESSAGE};
  }
  const rawRuns = Array.isArray(envData['runs']) ? envData['runs'] : [];
  const runs: McRunRecord[] = [];
  for (const item of rawRuns) {
    const r = asRecord(item);
    if (!r || typeof r['id'] !== 'string') continue;
    const rawOrigin = r['originStatus'];
    const originStatus: McRunOriginStatus =
      rawOrigin === 'CONFIRMED_V2' ? 'CONFIRMED_V2' : 'LEGACY_V1_UNKNOWN';
    const rawStatus = r['status'];
    const status: McRunStatus =
      rawStatus === 'SUPERSEDED'
        ? 'SUPERSEDED'
        : rawStatus === 'FAILED'
          ? 'FAILED'
          : 'SUCCEEDED';
    const budgetVariance = readWireMoney(r['budgetVariance']);
    const schemaVersion = typeof r['schemaVersion'] === 'number' ? r['schemaVersion'] : originStatus === 'CONFIRMED_V2' ? 2 : 1;
    const originConfirmed = typeof r['originConfirmed'] === 'boolean' ? r['originConfirmed'] : originStatus === 'CONFIRMED_V2';
    const refreshRequired = typeof r['refreshRequired'] === 'boolean' ? r['refreshRequired'] : !originConfirmed;
    const detailAllowed = typeof r['detailAllowed'] === 'boolean' ? r['detailAllowed'] : originConfirmed;
    const intentKey = typeof r['intentKey'] === 'string' ? safeOpaqueRef(r['intentKey']) : '';
    const emittedEntryIds = Array.isArray(r['emittedEntryIds'])
      ? r['emittedEntryIds'].filter((id): id is string => typeof id === 'string')
      : undefined;
    runs.push({
      id: r['id'],
      bookCode: typeof r['bookCode'] === 'string' ? r['bookCode'] : ctx.bookCode,
      postingPeriod:
        typeof r['postingPeriod'] === 'string' ? r['postingPeriod'] : ctx.postingPeriod,
      status,
      ...(r['supersededRunId'] !== undefined
        ? {supersededRunId: typeof r['supersededRunId'] === 'string' ? r['supersededRunId'] : null}
        : {}),
      originStatus,
      schemaVersion,
      originConfirmed,
      refreshRequired,
      detailAllowed,
      ...(typeof r['authorId'] === 'string' ? {authorId: r['authorId']} : {}),
      ...(intentKey ? {intentKey} : {}),
      ...(typeof r['permissionEpoch'] === 'number' ? {permissionEpoch: r['permissionEpoch']} : {}),
      ...(typeof r['policyVersion'] === 'string' ? {policyVersion: r['policyVersion']} : {}),
      ...(typeof r['periodLockEpoch'] === 'number' ? {periodLockEpoch: r['periodLockEpoch']} : {}),
      ...(typeof r['budgetVersion'] === 'string' ? {budgetVersion: r['budgetVersion']} : {}),
      ...(budgetVariance ? {budgetVariance} : {}),
      ...(typeof r['readinessSnapshotDigest'] === 'string'
        ? {readinessSnapshotDigest: r['readinessSnapshotDigest']}
        : {}),
      ...(typeof r['outcomeKind'] === 'string' ? {outcomeKind: r['outcomeKind']} : {}),
      ...(typeof r['financialFingerprint'] === 'string'
        ? {financialFingerprint: r['financialFingerprint']}
        : {}),
      ...(typeof r['reconciliationDigest'] === 'string'
        ? {reconciliationDigest: r['reconciliationDigest']}
        : {}),
      ...(typeof r['reversalCount'] === 'number' ? {reversalCount: r['reversalCount']} : {}),
      ...(emittedEntryIds ? {emittedEntryIds} : {}),
      ...(typeof r['recordedAtMs'] === 'number' ? {recordedAtMs: r['recordedAtMs']} : {}),
    });
  }
  return {ok: true, runs};
}

export function parseRunSubmitResponse(
  raw: unknown,
  fallbackIntentKey: string,
  headerReplayed = false,
): McRunSubmitResponse | null {
  const root = asRecord(raw);
  const meta = root && asRecord(root['meta']) ? (root['meta'] as Record<string, unknown>) : {};
  const data = root && asRecord(root['data']) ? (root['data'] as Record<string, unknown>) : root;
  if (!data) return null;
  const closeRunId = typeof data['closeRunId'] === 'string' ? data['closeRunId'] : '';
  if (!closeRunId) return null;
  const cmdReceiptId =
    typeof meta['cmdReceiptId'] === 'string'
      ? meta['cmdReceiptId']
      : typeof data['cmdReceiptId'] === 'string'
        ? data['cmdReceiptId']
        : '';
  const intentKey =
    typeof data['intentKey'] === 'string' && data['intentKey'] ? data['intentKey'] : fallbackIntentKey;
  const status: McRunStatus =
    data['status'] === 'SUPERSEDED'
      ? 'SUPERSEDED'
      : data['status'] === 'FAILED'
        ? 'FAILED'
        : 'SUCCEEDED';
  const budgetVariance = readWireMoney(data['budgetVariance']);
  const emittedEntryIds = Array.isArray(data['emittedEntryIds'])
    ? data['emittedEntryIds'].filter((id): id is string => typeof id === 'string')
    : [];
  const replayed = headerReplayed || meta['idempotencyReplayed'] === true || data['idempotencyReplayed'] === true;
  return {
    closeRunId,
    ...(data['supersededRunId'] !== undefined
      ? {supersededRunId: typeof data['supersededRunId'] === 'string' ? data['supersededRunId'] : null}
      : {}),
    intentKey,
    cmdReceiptId,
    status,
    outcome: typeof data['outcome'] === 'string' ? data['outcome'] : 'EXECUTED_FRESH',
    idempotencyReplayed: replayed,
    ...(budgetVariance ? {budgetVariance} : {}),
    emittedEntryIds,
    ...(typeof data['reversalCount'] === 'number' ? {reversalCount: data['reversalCount']} : {}),
    ...(typeof data['policyVersion'] === 'string' ? {policyVersion: data['policyVersion']} : {}),
  };
}
