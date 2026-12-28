// Type-safe client contract for `/api/v1/partner/clients/{clientOrgId}/handover` (POST, I38/I39)
// and `/api/v1/partner/clients/{clientOrgId}/handover/status` (GET, I43a, `partner.handover.status.v1`).
// Zero `any`, zero `number` for monetary amounts, never sends client-side `isVerifiedEio`.

export const HANDOVER_INTENT = 'TERMINATE_PARTNER_HANDOVER';
export const HANDOVER_STATUS_SCHEMA = 'partner.handover.status.v1';

export type ActiveEngagementView = {
  readonly partnerFirmId: string;
  readonly grantId: string;
  readonly engagementEpoch: number;
  readonly partnerTitle?: string | undefined;
  readonly scopeSummary?: string | undefined;
  readonly payerLabel?: string | undefined;
};

export type HandoverCommandReceiptView = {
  readonly receiptId: string;
  readonly idempotencyKey: string;
  readonly commandType: string;
  readonly status: string;
  readonly statusCode?: number | undefined;
};

export type HandoverProgressView = {
  readonly handoverId: string;
  readonly idempotencyKey: string;
  readonly intent: string;
  readonly partnerFirmId: string;
  readonly revokedGrantId: string;
  readonly oldEngagementEpoch: number;
  readonly newEngagementEpoch: number;
  readonly status: string;
  readonly legacyStatusNote?: string | undefined;
  readonly isHistoricalOnly: boolean;
  readonly podRevoked: boolean;
  readonly kekRewrappedFlag: boolean;
  readonly directAxlicId?: string | undefined;
};

export type HandoverStepView = {
  readonly stepName: string;
  readonly dbStatus: string;
  readonly effectiveStatus: string;
  readonly receiptConfirmed: boolean;
  readonly externalReceiptRequired: boolean;
  readonly attemptCount: number;
  readonly detail?: string | undefined;
};

export type UnavailableStepView = {
  readonly step: string;
  readonly reasonCode: string;
  readonly detail: string;
};

export type HandoverLicenseBasisView = {
  readonly graceBasisStatus: string;
  readonly basisStartedAtSecs?: number | undefined;
  readonly graceUntilSecs?: number | undefined;
  readonly grantGraceSecs?: number | undefined;
  readonly paidThroughSecs?: number | undefined;
  readonly grantGraceMismatch: boolean;
  readonly directAxlicId?: string | undefined;
  readonly termVerified: boolean;
};

export type MchdRevocationView = {
  readonly taskId: string;
  readonly status: string;
  readonly externalConfirmed: boolean;
};

export type HandoverStatusResponse = {
  readonly schema: string;
  readonly orgId: string;
  readonly state: 'NO_ACTIVE_ENGAGEMENT' | 'ACTIVE_ENGAGEMENT' | 'HANDOVER_FOUND' | 'NOT_FOUND';
  readonly activeEngagement?: ActiveEngagementView | undefined;
  readonly handover?: HandoverProgressView | undefined;
  readonly commandReceipt?: HandoverCommandReceiptView | undefined;
  readonly steps: readonly HandoverStepView[];
  readonly unavailableSteps: readonly UnavailableStepView[];
  readonly licenseBasis?: HandoverLicenseBasisView | undefined;
  readonly mchdRevocation?: MchdRevocationView | undefined;
  readonly externalPending: boolean;
  readonly lastConfirmedStep?: string | undefined;
  readonly lastConfirmedOperation?: string | undefined;
  readonly nextSafeAction: string;
  readonly supportChannel?: string | undefined;
  readonly serviceNotice: 'support_channel_available' | 'support_unavailable_no_sla';
  readonly archiveAccessSeparate: boolean;
  readonly archivePath: string;
  readonly checkedAtSecs: number;
};

export type HandoverConfirmInput = {
  readonly idempotencyKey: string;
  readonly confirmedByOwner: true;
  readonly intent: typeof HANDOVER_INTENT;
  readonly expectedPartnerFirmId: string;
  readonly expectedGrantId: string;
  readonly expectedEngagementEpoch: number;
};

export type HandoverExecuteResult = {
  readonly handoverId: string;
  readonly orgId: string;
  readonly partnerFirmId: string;
  readonly newEngagementEpoch: number;
  readonly mchdRevokeTaskId: string;
  readonly mchdTaskStatus: string;
  readonly directAxlicId: string;
  readonly directAxlicMode: string;
  readonly graceUntilSecs: number;
  readonly podRevoked: boolean;
  readonly kekRewrapped: boolean;
  readonly status: string;
};

export type HandoverProblem = {
  readonly status: number;
  readonly code: string;
  readonly detail: string;
  readonly phase?: string | undefined;
  readonly commandDispatched?: boolean | undefined;
  readonly unavailableStep?: string | undefined;
  readonly lastConfirmedStep?: string | undefined;
  readonly supportChannel?: string | undefined;
  readonly serviceNotice?: string | undefined;
  readonly nextSafeAction?: string | undefined;
  readonly idempotencyKey?: string | undefined;
};

export class PartnerHandoverHttpError extends Error {
  readonly problem: HandoverProblem;

  constructor(problem: HandoverProblem) {
    super(problem.detail);
    this.name = 'PartnerHandoverHttpError';
    this.problem = problem;
  }
}

export type PartnerHandoverTransport = {
  getStatus(
    orgId: string,
    query: {readonly idempotencyKey?: string | undefined; readonly handoverId?: string | undefined},
    signal: AbortSignal,
  ): Promise<HandoverStatusResponse>;
  executeHandover(
    orgId: string,
    input: HandoverConfirmInput,
    signal: AbortSignal,
  ): Promise<HandoverExecuteResult>;
};

export type SavedHandoverAttempt = {
  readonly idempotencyKey: string;
  readonly handoverId: string;
  readonly expectedPartnerFirmId: string;
  readonly expectedGrantId: string;
  readonly expectedEngagementEpoch: number;
  readonly phase: 'dispatching' | 'unknown_outcome' | 'confirmed' | 'rejected';
};

const STORAGE_PREFIX = 'aifina.partner_handover.attempt.v1:';
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/;

export function readSavedHandoverAttempt(orgId: string): SavedHandoverAttempt | null {
  if (!orgId || typeof window === 'undefined') return null;
  try {
    const raw = window.sessionStorage.getItem(`${STORAGE_PREFIX}${orgId}`);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return null;
    const rec = parsed as Record<string, unknown>;
    const idempotencyKey = typeof rec['idempotencyKey'] === 'string' && SAFE_ID_RE.test(rec['idempotencyKey'])
      ? rec['idempotencyKey']
      : '';
    const handoverId = typeof rec['handoverId'] === 'string' && SAFE_ID_RE.test(rec['handoverId'])
      ? rec['handoverId']
      : '';
    const expectedPartnerFirmId = typeof rec['expectedPartnerFirmId'] === 'string'
      ? rec['expectedPartnerFirmId'].slice(0, 128)
      : '';
    const expectedGrantId = typeof rec['expectedGrantId'] === 'string'
      ? rec['expectedGrantId'].slice(0, 128)
      : '';
    const expectedEngagementEpoch = typeof rec['expectedEngagementEpoch'] === 'number'
      && Number.isInteger(rec['expectedEngagementEpoch'])
      ? rec['expectedEngagementEpoch']
      : 0;
    const rawPhase = rec['phase'];
    const phase =
      rawPhase === 'dispatching'
      || rawPhase === 'unknown_outcome'
      || rawPhase === 'confirmed'
      || rawPhase === 'rejected'
        ? rawPhase
        : 'unknown_outcome';
    if (!idempotencyKey && !handoverId) return null;
    return {
      idempotencyKey,
      handoverId,
      expectedPartnerFirmId,
      expectedGrantId,
      expectedEngagementEpoch,
      phase,
    };
  } catch {
    return null;
  }
}

export function writeSavedHandoverAttempt(orgId: string, value: SavedHandoverAttempt | null): void {
  if (!orgId || typeof window === 'undefined') return;
  try {
    const key = `${STORAGE_PREFIX}${orgId}`;
    if (!value || (!value.idempotencyKey && !value.handoverId)) {
      window.sessionStorage.removeItem(key);
      return;
    }
    window.sessionStorage.setItem(key, JSON.stringify({
      idempotencyKey: value.idempotencyKey,
      handoverId: value.handoverId,
      expectedPartnerFirmId: value.expectedPartnerFirmId,
      expectedGrantId: value.expectedGrantId,
      expectedEngagementEpoch: value.expectedEngagementEpoch,
      phase: value.phase,
    }));
  } catch {
    // Ignore storage quota errors cleanly.
  }
}

let seq = 0;

/** Generates an `Idempotency-Key` matching `aifina-api` Barrier 6 (`16..=128` printable ASCII). */
export function makeHandoverIdempotencyKey(prefix = 'handover'): string {
  const safePrefix = prefix.replace(/[^A-Za-z0-9._:-]/g, '-').slice(0, 48) || 'handover';
  const suffix =
    typeof globalThis.crypto !== 'undefined' && typeof globalThis.crypto.randomUUID === 'function'
      ? globalThis.crypto.randomUUID()
      : `${Date.now().toString(36)}-${(++seq).toString(36)}`;
  const key = `${safePrefix}-${suffix}`.slice(0, 128);
  return key.length >= 16 ? key : key.padEnd(16, '0');
}

async function parseHandoverProblem(resp: Response): Promise<HandoverProblem> {
  try {
    const data: unknown = await resp.json();
    if (data && typeof data === 'object') {
      const rec = data as Record<string, unknown>;
      return {
        status: resp.status,
        code: typeof rec['code'] === 'string' ? rec['code'] : `http.${resp.status}`,
        detail: typeof rec['detail'] === 'string' ? rec['detail'] : 'Запрос передачи обслуживания отклонён.',
        phase: typeof rec['phase'] === 'string' ? rec['phase'] : undefined,
        commandDispatched: typeof rec['commandDispatched'] === 'boolean' ? rec['commandDispatched'] : undefined,
        unavailableStep: typeof rec['unavailableStep'] === 'string' ? rec['unavailableStep'] : undefined,
        lastConfirmedStep: typeof rec['lastConfirmedStep'] === 'string' ? rec['lastConfirmedStep'] : undefined,
        supportChannel: typeof rec['supportChannel'] === 'string' ? rec['supportChannel'] : undefined,
        serviceNotice: typeof rec['serviceNotice'] === 'string' ? rec['serviceNotice'] : undefined,
        nextSafeAction: typeof rec['nextSafeAction'] === 'string' ? rec['nextSafeAction'] : undefined,
        idempotencyKey: typeof rec['idempotencyKey'] === 'string' ? rec['idempotencyKey'] : undefined,
      };
    }
  } catch {
    // Fallback below.
  }
  return {
    status: resp.status,
    code: `http.${resp.status}`,
    detail: 'Служба передачи обслуживания недоступна.',
    serviceNotice: 'support_unavailable_no_sla',
  };
}

export type HttpPartnerHandoverTransportOptions = {
  readonly baseUrl?: string | undefined;
  readonly fetchImpl?: typeof fetch | undefined;
};

/** Default HTTP adapter wired to exact `I38`/`I39`/`I43a` endpoints. */
export function createHttpPartnerHandoverTransport(
  options: HttpPartnerHandoverTransportOptions = {},
): PartnerHandoverTransport {
  const base = options.baseUrl ?? '/api/v1/partner/clients';
  const doFetch: typeof fetch = (input, init) => (options.fetchImpl ?? globalThis.fetch)(input, init);
  return {
    async getStatus(orgId, query, signal) {
      const params = new URLSearchParams();
      if (query.idempotencyKey) params.set('idempotencyKey', query.idempotencyKey);
      if (query.handoverId) params.set('handoverId', query.handoverId);
      const qs = params.toString();
      const url = `${base}/${encodeURIComponent(orgId)}/handover/status${qs ? `?${qs}` : ''}`;
      const resp = await doFetch(url, {method: 'GET', signal});
      if (!resp.ok) throw new PartnerHandoverHttpError(await parseHandoverProblem(resp));
      return (await resp.json()) as HandoverStatusResponse;
    },
    async executeHandover(orgId, input, signal) {
      const url = `${base}/${encodeURIComponent(orgId)}/handover`;
      // Deliberately omit any client-side `isVerifiedEio`: server verifies owner + EGRUL EIO.
      const resp = await doFetch(url, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'Idempotency-Key': input.idempotencyKey,
        },
        body: JSON.stringify({
          confirmedByOwner: true,
          intent: HANDOVER_INTENT,
          expectedPartnerFirmId: input.expectedPartnerFirmId,
          expectedGrantId: input.expectedGrantId,
          expectedEngagementEpoch: input.expectedEngagementEpoch,
        }),
        signal,
      });
      if (!resp.ok) throw new PartnerHandoverHttpError(await parseHandoverProblem(resp));
      return (await resp.json()) as HandoverExecuteResult;
    },
  };
}

export const httpPartnerHandoverTransport: PartnerHandoverTransport =
  createHttpPartnerHandoverTransport();

export function formatUtcSecs(secs?: number | undefined): string {
  if (typeof secs !== 'number' || !Number.isFinite(secs)) return '—';
  return new Date(secs * 1000).toISOString().replace('.000Z', 'Z');
}

export function stepLabelRu(stepName: string): string {
  switch (stepName) {
    case 'POD_REVOKE':
      return 'Отзыв сеансов и разрешений в рабочей базе';
    case 'KEK_REWRAP':
      return 'Смена защиты данных (ключ организации)';
    case 'DIRECT_AXLIC_ISSUE':
      return 'Выдача прямого доступа (лицензия)';
    case 'MCHD_REVOKE':
      return 'Внешний отзыв доверенности (МЧД)';
    default:
      return stepName;
  }
}

export function effectiveStatusLabelRu(status: string): string {
  switch (status) {
    case 'CONFIRMED':
      return 'Подтверждено';
    case 'COMPLETED':
      return 'Записано в базе';
    case 'PENDING':
      return 'Ожидает выполнения';
    case 'AWAITING_EXECUTOR_RECEIPT':
      return 'Отметка в базе есть, квитанция исполнителя не получена';
    case 'AWAITING_EXTERNAL_CONFIRMATION':
      return 'Ожидает внешнего подтверждения';
    case 'SUSPENDED_NO_BASIS':
      return 'Приостановлено: нет основания при отключённой подписке';
    case 'HOLD_VERIFY_TERM':
      return 'Удержано: проверить срок';
    case 'NEEDS_RECONCILE':
      return 'Требуется сверка документа и журнала';
    default:
      return status;
  }
}
