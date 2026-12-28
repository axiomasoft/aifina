import type {WireMoney} from './warehouseStock';

/**
 * Pure domain-mirrored wire contracts, guards, and state helpers for late-document `D1`
 * date decisions, separate `P1` posting by decision reference, two-actor period reopening,
 * and `M1/M2` run comparison (`J13b`).
 *
 * Mirrors live Rust contracts:
 * - `crates/aifina-ledger/src/domain/periods/late_date_decision.rs`
 *   (`LateDateResolution` snake_case, `LateDocumentDateDecisionCommand/Receipt`,
 *   `LateDocumentComparisonView`, `groupConfirmed == false`)
 * - `crates/aifina-ledger/src/domain/periods/late_posting_receipt.rs`
 *   (`LateDocumentPostingByDecisionReceipt`)
 * - `crates/aifina-ledger/src/domain/periods/period_lock_state_machine.rs`
 *   (`OPEN`, `SOFT_CLOSED`, `HARD_CLOSED`, `BFO_APPROVED_SEALED`, two-actor reopen)
 * - `crates/aifina-ledger/src/domain/settlement/period_enums.rs` (`PeriodLockState`)
 *
 * Zero `number` arithmetic for money (strict `BigInt` + decimal string `{ minor, currency }`).
 */

export const MC_LATE_DATE_SCHEMA_V2 = '2';
export const MC_LATE_DATE_CMD = 'ledger.period.decide_late_date';
export const MC_LATE_POST_CMD = 'ledger.period.post_late_document_v2';
export const MC_REOPEN_CMD = 'ledger.period.reopen';
export const MC_RECLOSE_CMD = 'ledger.month_close.run';

export const MC_SEALED_BFO_MESSAGE =
  'Утверждённая отчётность (BFO_APPROVED_SEALED) исключает открытие периода и правку декабрём.';
export const MC_HARD_CLOSED_MESSAGE =
  'Жёстко закрытый период (HARD_CLOSED) не обходится решением D1.';
export const MC_SAME_ACTOR_REOPEN_MESSAGE =
  'Для открытия периода требуется второй независимый участник.';
export const MC_STALE_EPOCH_MESSAGE =
  'Устаревшая эпоха периода: обновите состояние перед открытием или решением D1.';
export const MC_SEPARATE_POST_KEY_MESSAGE =
  'Ключ проведения P1 должен отличаться от ключа решения D1.';
export const MC_DECISION_REQUIRED_MESSAGE =
  'Сначала запишите отдельное решение D1 (groupConfirmed=false).';
export const MC_SOURCE_REVOKED_MESSAGE =
  'Доступ к источнику отозван. Детали скрыты; после восстановления сверьте квитанцию без повторного запуска.';
export const MC_DECISION_FORBIDDEN_MESSAGE =
  'Недостаточно прав для этого действия.';
export const MC_NO_SILENT_REDIRECT_MESSAGE =
  'Перенос даты в январь оставляет декабрь неизменным; молчаливый перенос запрещён.';
export const MC_PREDECESSOR_DRIFT_MESSAGE =
  'Предшественник M1 устарел (конфликт активного запуска). Обновите историю перед C2.';
export const MC_READONLY_CLIENT_MESSAGE =
  'Несовместимая версия клиента: запись заблокирована (426), исторические квитанции и чтение доступны.';
export const MC_STEP_UNKNOWN_OUTCOME_MESSAGE =
  'Ответ прерван. Повторите шаг с исходным ключом или сверьте квитанцию.';
export const MC_TAMPERED_BODY_MESSAGE =
  'Тело запроса не совпадает с сохранённым отпечатком ключа намерения. Повтор отклонён.';

const SAFE_INT_RE = /^-?\d+$/;

export type McPeriodLockState =
  | 'OPEN'
  | 'SOFT_CLOSED'
  | 'HARD_CLOSED'
  | 'BFO_APPROVED_SEALED';

/** Canonical Rust `#[serde(rename_all = "snake_case")]` wire enum `LateDateResolution`. */
export type McLateDateResolution =
  | 'admit_original_period'
  | 'redirect_open_period'
  | 'require_reopen'
  | 'reject_to_methodologist';

export const VALID_LATE_DATE_RESOLUTIONS: readonly McLateDateResolution[] = [
  'admit_original_period',
  'redirect_open_period',
  'require_reopen',
  'reject_to_methodologist',
];

export type McDecisionStepKind = 'decisionD1' | 'postPart' | 'recloseC2' | 'reopenPeriod';

export type McDecisionStepStatus =
  | 'idle'
  | 'submitting'
  | 'committed'
  | 'unknown_outcome'
  | 'rejected'
  | 'read_only_client'
  | 'forbidden';

export type McDecisionPermissions = {
  readonly canReadSource: boolean;
  readonly canDecideDate: boolean;
  readonly canPostLateDoc: boolean;
  readonly canReopenPeriod: boolean;
  readonly canRerunClose: boolean;
  readonly readOnlyClient: boolean;
};

export type McLateDateOption = {
  readonly date: string;
  readonly period: string;
  readonly resolution: McLateDateResolution;
  readonly label: string;
  readonly allowed: boolean;
  readonly refusalReason?: string;
};

export type McDeferredComparison = {
  readonly localVersion: string;
  readonly confirmedVersion: string;
  readonly allowedNextAction: string;
  readonly stornoCreated: boolean;
};

export type McLatePartDetail = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly documentId: string;
  readonly externalPartKey: string;
  readonly economicDate: string;
  readonly receivedOn: string;
  readonly documentVersion: string;
  readonly amount: WireMoney;
  readonly periodState: McPeriodLockState;
  readonly periodEpoch: number;
  readonly policyVersion: string;
  readonly options: readonly McLateDateOption[];
  readonly refusalReason?: string;
  readonly deferredComparison?: McDeferredComparison;
  readonly acquiringReconciled?: boolean;
};

export type McDateDecisionReceipt = {
  readonly schemaVersion: string;
  readonly decisionId: string;
  readonly intentKey: string;
  readonly selectedDate: string;
  readonly targetPeriod: string;
  readonly policyVersion: string;
  readonly reason: string;
  readonly resolution: McLateDateResolution;
  readonly decisionDigest: string;
  readonly groupConfirmed: boolean;
  readonly postingGroupId?: string | null;
  readonly replayedWithoutNewDecision: boolean;
};

export type McLatePostingReceipt = {
  readonly schemaVersion: string;
  readonly postingIntentKey: string;
  readonly decisionId: string;
  readonly entryId: string;
  readonly postingGroupId: string;
  readonly occurredOn: string;
  readonly targetPeriod: string;
  readonly netAmount: WireMoney;
  readonly replayedWithoutNewPosting: boolean;
};

export type McRunComparison = {
  readonly orgId?: string;
  readonly m1RunId: string;
  readonly m2RunId: string;
  readonly m1Status: string;
  readonly m2Status: string;
  readonly m1Revenue: WireMoney;
  readonly m2Revenue: WireMoney;
  readonly budgetVersion?: string;
  readonly budgetPlan?: WireMoney;
  readonly m1Actual?: WireMoney;
  readonly m2Actual?: WireMoney;
  readonly m1BudgetVariance?: WireMoney;
  readonly m2BudgetVariance?: WireMoney;
  readonly bankLineSecondSale?: boolean;
  readonly linkedPartKey: string;
  readonly linkedDecisionId: string;
  readonly diffAuthor: string;
  readonly effectiveDate: string;
  readonly activeRunId: string;
  readonly m1ReversalCount: number;
  readonly sourceSaleReversed: boolean;
  readonly replayed: boolean;
};

export type McStepAttempt = {
  readonly step: McDecisionStepKind;
  readonly intentKey: string;
  readonly status: McDecisionStepStatus;
  readonly sendCount: number;
  readonly receiptId: string;
  readonly effects: number;
  readonly replayed: boolean;
  readonly errorCode: string;
  readonly note: string;
  readonly frozenBody?: Readonly<Record<string, unknown>>;
};

export type McLatePartRequest = {
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly sourceRunId: string;
  readonly externalPartKey: string;
  readonly clientVersion?: string;
};

export type McDecisionSubmitRequest = {
  readonly orgId: string;
  readonly intentKey: string;
  readonly clientVersion: string;
  readonly body: Readonly<Record<string, unknown>>;
};

export type McPostByDecisionRequest = {
  readonly orgId: string;
  readonly postingIntentKey: string;
  readonly clientVersion: string;
  readonly body: Readonly<Record<string, unknown>>;
};

export type McRecloseRequest = {
  readonly orgId: string;
  readonly intentKey: string;
  readonly clientVersion: string;
  readonly predecessorRunId: string;
  readonly body: Readonly<Record<string, unknown>>;
};

export type McReopenRequest = {
  readonly orgId: string;
  readonly intentKey: string;
  readonly clientVersion: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly currentState: McPeriodLockState;
  readonly currentEpoch: number;
  readonly expectedEpoch: number;
  readonly requesterActorId: string;
  readonly approverActorId: string;
  readonly reason: string;
};

export type McReopenReceipt = {
  readonly approvalId: string;
  readonly intentKey: string;
  readonly periodState: McPeriodLockState;
  readonly periodEpoch: number;
  readonly replayed: boolean;
};

export type McStepReceiptLookupRequest = {
  readonly orgId: string;
  readonly intentKey: string;
  readonly commandKey: string;
  readonly clientVersion: string;
};

export type McStepReceiptLookupResult = {
  readonly status: McDecisionStepStatus;
  readonly receiptId: string;
  readonly effects: number;
  readonly replayed: boolean;
  readonly errorCode: string;
  readonly note: string;
  readonly decision?: McDateDecisionReceipt;
  readonly posting?: McLatePostingReceipt;
  readonly comparison?: McRunComparison;
};

export function isValidLateDateResolution(raw: unknown): raw is McLateDateResolution {
  return (
    typeof raw === 'string' &&
    (VALID_LATE_DATE_RESOLUTIONS as readonly string[]).includes(raw)
  );
}

export function resolveDecisionPermissions(opts: {
  readonly role: string;
  readonly clientVersion: string;
  readonly canDecideDate?: boolean;
  readonly canPostLateDoc?: boolean;
  readonly canReopenPeriod?: boolean;
  readonly canRerunClose?: boolean;
}): McDecisionPermissions {
  const ver = opts.clientVersion.trim();
  const rw = ver === '1' || ver === '1.0';
  const ro = ver === '0.9';
  const canRead = (rw || ro) && (opts.role === 'chief_accountant' || opts.role === 'cfo');
  const isChief = opts.role === 'chief_accountant';
  const isCfo = opts.role === 'cfo';
  return {
    canReadSource: canRead,
    canDecideDate: rw && (opts.canDecideDate ?? (isChief || isCfo)),
    canPostLateDoc: rw && (opts.canPostLateDoc ?? (isChief || isCfo)),
    canReopenPeriod: rw && (opts.canReopenPeriod ?? isChief),
    canRerunClose: rw && (opts.canRerunClose ?? isCfo),
    readOnlyClient: ro || !rw,
  };
}

/** Exact `BigInt` difference `M2 - M1` (zero `number` float arithmetic). */
export function computeRevenueDelta(m1: WireMoney, m2: WireMoney): WireMoney | null {
  if (m1.currency !== m2.currency) return null;
  if (!SAFE_INT_RE.test(m1.minor) || !SAFE_INT_RE.test(m2.minor)) return null;
  return {
    minor: (BigInt(m2.minor) - BigInt(m1.minor)).toString(),
    currency: m1.currency,
  };
}

export type McValidationResult =
  | {readonly ok: true}
  | {readonly ok: false; readonly code: string; readonly message: string};

export function validateReopenGuard(opts: {
  readonly currentState: McPeriodLockState;
  readonly currentEpoch: number;
  readonly expectedEpoch: number;
  readonly requesterActorId: string;
  readonly approverActorId: string;
}): McValidationResult {
  if (opts.currentState === 'BFO_APPROVED_SEALED') {
    return {
      ok: false,
      code: 'aifina.ledger.sealed_bfo_immutable',
      message: MC_SEALED_BFO_MESSAGE,
    };
  }
  if (!opts.approverActorId.trim() || opts.requesterActorId === opts.approverActorId) {
    return {
      ok: false,
      code: 'aifina.ledger.invalid_period_transition',
      message: MC_SAME_ACTOR_REOPEN_MESSAGE,
    };
  }
  if (opts.currentEpoch < 1 || opts.currentEpoch !== opts.expectedEpoch) {
    return {
      ok: false,
      code: 'aifina.ledger.invalid_period_transition',
      message: MC_STALE_EPOCH_MESSAGE,
    };
  }
  return {ok: true};
}

export function validateD1Submission(opts: {
  readonly part: McLatePartDetail | null;
  readonly option: McLateDateOption | null;
  readonly reason: string;
  readonly permissions: McDecisionPermissions;
}): McValidationResult {
  if (opts.permissions.readOnlyClient) {
    return {
      ok: false,
      code: 'aifina.contract.incompatible_version',
      message: MC_READONLY_CLIENT_MESSAGE,
    };
  }
  if (!opts.permissions.canDecideDate) {
    return {
      ok: false,
      code: 'aifina.auth.permission_denied',
      message: MC_DECISION_FORBIDDEN_MESSAGE,
    };
  }
  if (!opts.part || !opts.option || !opts.reason.trim()) {
    return {
      ok: false,
      code: 'aifina.validation.invalid_payload',
      message: 'Выберите дату и укажите причину решения D1.',
    };
  }
  if (
    opts.part.periodState === 'BFO_APPROVED_SEALED' &&
    opts.option.resolution !== 'redirect_open_period'
  ) {
    return {
      ok: false,
      code: 'aifina.ledger.sealed_bfo_immutable',
      message: MC_SEALED_BFO_MESSAGE,
    };
  }
  if (
    opts.part.periodState === 'HARD_CLOSED' &&
    opts.option.resolution === 'admit_original_period'
  ) {
    return {
      ok: false,
      code: 'aifina.ledger.period_closed',
      message: MC_HARD_CLOSED_MESSAGE,
    };
  }
  return {ok: true};
}

export function buildD1CommandBody(opts: {
  readonly intentKey: string;
  readonly orgId: string;
  readonly actorId: string;
  readonly bookCode: string;
  readonly part: McLatePartDetail;
  readonly option: McLateDateOption;
  readonly reason: string;
}): Record<string, unknown> {
  return {
    schemaVersion: MC_LATE_DATE_SCHEMA_V2,
    intentKey: opts.intentKey,
    orgId: opts.orgId,
    actorId: opts.actorId,
    bookCode: opts.bookCode,
    documentId: opts.part.documentId,
    externalPartKey: opts.part.externalPartKey,
    economicDate: opts.part.economicDate,
    receivedOn: opts.part.receivedOn,
    selectedDate: opts.option.date,
    policyVersion: opts.part.policyVersion,
    reason: opts.reason.trim(),
    expectedPeriodEpoch: opts.part.periodEpoch,
    expectedDocumentVersion: opts.part.documentVersion,
    amount: {
      minor: opts.part.amount.minor,
      currency: opts.part.amount.currency,
    },
    resolution: opts.option.resolution,
  };
}

export function buildPostByDecisionBody(opts: {
  readonly postingIntentKey: string;
  readonly orgId: string;
  readonly actorId: string;
  readonly bookCode: string;
  readonly part: McLatePartDetail;
  readonly decision: McDateDecisionReceipt;
  readonly reason: string;
}): Record<string, unknown> {
  return {
    schemaVersion: MC_LATE_DATE_SCHEMA_V2,
    postingIntentKey: opts.postingIntentKey,
    orgId: opts.orgId,
    actorId: opts.actorId,
    bookCode: opts.bookCode,
    documentId: opts.part.documentId,
    externalPartKey: opts.part.externalPartKey,
    decisionId: opts.decision.decisionId,
    expectedDecisionDigest: opts.decision.decisionDigest,
    expectedPolicyVersion: opts.part.policyVersion,
    expectedPeriodEpoch: opts.part.periodEpoch,
    expectedDocumentVersion: opts.part.documentVersion,
    amount: {
      minor: opts.part.amount.minor,
      currency: opts.part.amount.currency,
    },
    reason: opts.reason.trim(),
    recheckToken: `recheck-${opts.postingIntentKey}`,
  };
}

export function buildRecloseC2Body(opts: {
  readonly intentKey: string;
  readonly orgId: string;
  readonly bookCode: string;
  readonly postingPeriod: string;
  readonly expectedPredecessorRunId: string;
  readonly partKey: string;
  readonly decisionId: string;
  readonly postingGroupId?: string;
}): Record<string, unknown> {
  return {
    schemaVersion: MC_LATE_DATE_SCHEMA_V2,
    intentKey: opts.intentKey,
    orgId: opts.orgId,
    bookCode: opts.bookCode,
    postingPeriod: opts.postingPeriod,
    expectedPredecessorRunId: opts.expectedPredecessorRunId,
    externalPartKey: opts.partKey,
    decisionId: opts.decisionId,
    ...(opts.postingGroupId ? {postingGroupId: opts.postingGroupId} : {}),
  };
}

export function commandKeyForStep(step: McDecisionStepKind): string {
  switch (step) {
    case 'decisionD1':
      return MC_LATE_DATE_CMD;
    case 'postPart':
      return MC_LATE_POST_CMD;
    case 'recloseC2':
      return MC_RECLOSE_CMD;
    case 'reopenPeriod':
      return MC_REOPEN_CMD;
  }
}

export function periodStateLabel(state: McPeriodLockState): string {
  switch (state) {
    case 'OPEN':
      return 'OPEN';
    case 'SOFT_CLOSED':
      return 'SOFT_CLOSED';
    case 'HARD_CLOSED':
      return 'HARD_CLOSED';
    case 'BFO_APPROVED_SEALED':
      return 'BFO_APPROVED_SEALED';
  }
}

export const ALL_DECISION_STEPS: readonly McDecisionStepKind[] = [
  'decisionD1',
  'postPart',
  'recloseC2',
  'reopenPeriod',
];
