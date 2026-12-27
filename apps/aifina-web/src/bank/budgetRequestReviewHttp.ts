import {
  parseMoneyDto,
  type CurrencyCode,
  type MoneyDto,
} from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseWireJson } from '../money/wireMoney';
import type {
  BudgetLineSnapshot,
  BudgetReviewTransportPort,
  LimitPolicy,
  PaymentRequestReviewItem,
  ReplacementComparison,
  ReviewHistoryEntry,
  ReviewProblem,
  ReviewScope,
} from './budgetRequestReview';

export interface TreasuryReviewHttpOptions {
  readonly fetchImpl?: (path: string, init?: RequestInit) => Promise<Response>;
  readonly getHumanProofToken?: () => string | null;
  readonly getLimitId?: () => string;
}

const DEFAULT_CURRENCY = 'RUB' as CurrencyCode;
const CROCKFORD_BASE32 = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

function generatePrefixedUlid(prefix: string): string {
  let time = BigInt(Date.now());
  const chars = new Array<string>(26);
  for (let i = 9; i >= 0; i -= 1) {
    chars[i] = CROCKFORD_BASE32[Number(time & 31n)] ?? '0';
    time >>= 5n;
  }
  const randomBytes = new Uint8Array(10);
  globalThis.crypto.getRandomValues(randomBytes);
  let rand = 0n;
  for (const byte of randomBytes) {
    rand = (rand << 8n) | BigInt(byte);
  }
  for (let i = 25; i >= 10; i -= 1) {
    chars[i] = CROCKFORD_BASE32[Number(rand & 31n)] ?? '0';
    rand >>= 5n;
  }
  return `${prefix}_${chars.join('')}`;
}

function asRecord(val: unknown): Record<string, unknown> | null {
  return typeof val === 'object' && val !== null && !Array.isArray(val)
    ? (val as Record<string, unknown>)
    : null;
}

function asString(val: unknown, fallback = ''): string {
  return typeof val === 'string' ? val : fallback;
}

function asInt(val: unknown, fallback = 1): number {
  return typeof val === 'number' && Number.isSafeInteger(val) && val >= 0 ? val : fallback;
}

function parsePolicy(raw: unknown): LimitPolicy {
  return raw === 'BLOCKING_ESCALATE' ? 'BLOCKING_ESCALATE' : 'SIGNAL';
}

function mapHttpProblem(status: number, body: Record<string, unknown> | null, supportRef: string): ReviewProblem {
  const code = asString(body?.['code'], `http_${status}`);
  const detail = asString(body?.['detail'] ?? body?.['message'], `Ошибка HTTP ${status}`);
  const ref = asString(body?.['correlationId'] ?? body?.['supportRef'], supportRef);
  return {
    status,
    code,
    message: detail,
    retryable: status === 0 || status === 502 || status === 503 || status === 504,
    ...(ref ? { supportRef: ref } : {}),
  };
}

function parseBudgetLine(raw: unknown): BudgetLineSnapshot | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  try {
    const limit = parseMoneyDto(rec['limit']);
    const reserved = parseMoneyDto(rec['reserved']);
    const consumed = parseMoneyDto(rec['consumed']);
    const limitId = asString(rec['id'] ?? rec['limitId']);
    if (!limitId) return null;
    return {
      limitId,
      revisionNo: asInt(rec['revisionNo'] ?? rec['activeRevisionNo'], 1),
      currency: limit.currency,
      limit,
      reserved,
      consumed,
      policy: parsePolicy(rec['policy']),
    };
  } catch {
    return null;
  }
}

function defaultBudgetLine(limitId: string): BudgetLineSnapshot {
  const zero: MoneyDto = { minor: '0' as MoneyDto['minor'], currency: DEFAULT_CURRENCY };
  return {
    limitId,
    revisionNo: 1,
    currency: DEFAULT_CURRENCY,
    limit: zero,
    reserved: zero,
    consumed: zero,
    policy: 'SIGNAL',
  };
}

function mapServerStatusToReviewState(status: string): PaymentRequestReviewItem['state'] {
  switch (status) {
    case 'SIGNALLED':
      return 'SIGNALLED';
    case 'ESCALATED_CFO':
      return 'ESCALATED_CFO';
    case 'CANCELLED':
    case 'CANCELLED_FOR_REPLACEMENT':
      return 'CANCELLED_FOR_REPLACEMENT';
    case 'REJECTED_WITH_REASON':
      return 'REJECTED_WITH_REASON';
    case 'BEC_HOLD':
      return 'BEC_HOLD';
    case 'APPROVED_IN_CALENDAR':
    case 'RE_REVIEW_APPROVED':
      return 'RE_REVIEW_APPROVED';
    default:
      return 'WITHIN_LIMIT';
  }
}

async function readEnvelopeJson(res: Response): Promise<{
  data: unknown;
  raw: Record<string, unknown> | null;
  supportRef: string;
}> {
  const supportRef = readRequestId(res);
  if (!isJsonContentType(res.headers.get('content-type'))) {
    throw {
      status: res.status || 502,
      code: 'aifina.transport.unexpected_content_type',
      message: 'Сервер вернул неожиданный формат ответа.',
      retryable: res.status >= 500 || res.status === 0,
      ...(supportRef ? { supportRef } : {}),
    } satisfies ReviewProblem;
  }
  const text = await res.text();
  const parsed = asRecord(parseWireJson(text));
  if (!res.ok) {
    throw mapHttpProblem(res.status, parsed, supportRef);
  }
  return {
    data: parsed && 'data' in parsed ? parsed['data'] : parsed,
    raw: parsed,
    supportRef,
  };
}

function applyReceiptToItem(
  scope: ReviewScope,
  fallbackRequestId: string,
  attemptKey: string,
  fallbackAmount: MoneyDto,
  fallbackAccount: string,
  receipt: Record<string, unknown>,
  budget: BudgetLineSnapshot,
): PaymentRequestReviewItem {
  const requestId = asString(receipt['aggregateId'] ?? receipt['requestId'], fallbackRequestId);
  const statusStr = asString(receipt['status'] ?? receipt['newStatus'], 'WITHIN_LIMIT');
  const state = mapServerStatusToReviewState(statusStr);
  const overAmount = (() => {
    try {
      return parseMoneyDto(receipt['overAmount']);
    } catch {
      return { minor: '0' as MoneyDto['minor'], currency: fallbackAmount.currency };
    }
  })();
  const warning = asString(receipt['warning']);
  const order = receipt['order'] === 'draft' ? `ord_${requestId}` : null;
  const reason = asString(receipt['reason']);
  const nextApprover = asString(receipt['nextApproverRole']);
  return {
    requestId,
    orgId: scope.orgId,
    attemptKey,
    intentDigest: asString(receipt['intentDigest'], `${requestId}:${attemptKey}`),
    initiatorId: asString(receipt['initiatorId']),
    payeeId: asString(receipt['payeeId']),
    payeeName: asString(receipt['payeeName'], 'Получатель'),
    payeeAccount: fallbackAccount,
    payeeVerified: state !== 'BEC_HOLD',
    becQuarantineHold: state === 'BEC_HOLD',
    amount: fallbackAmount,
    limitId: budget.limitId,
    budgetRevisionNo: asInt(receipt['budgetRevisionNo'], budget.revisionNo),
    policy: budget.policy,
    state,
    holdReason:
      state === 'BEC_HOLD'
        ? 'BEC_ACCOUNT_QUARANTINED'
        : state === 'ESCALATED_CFO'
          ? 'BUDGET_LIMIT_EXCEEDED'
          : 'NONE',
    overrun: overAmount,
    nextApproverRole: nextApprover || (state === 'ESCALATED_CFO' ? 'Финдиректор' : null),
    approverContact: 'cfo-desk@internal',
    decisionReason: reason || null,
    warningCode: warning || null,
    localOrderId: order,
    transmittedToBank: false,
    debitedMinor: '0',
    approvalId: state === 'SIGNALLED' || state === 'RE_REVIEW_APPROVED' ? `apr_${attemptKey}` : null,
    invalidatedApprovalId: null,
    replacedByRequestId: asString(receipt['newRequestId']) || null,
    linkedPreviousRequestId: asString(receipt['linkedPreviousRequestId']) || null,
    revision: asInt(receipt['revision'], 1),
    policyEpoch: scope.policyEpoch,
  };
}

function mapHistoryAction(raw: string): ReviewHistoryEntry['action'] {
  switch (raw) {
    case 'treasury.payment_request.approve':
    case 'approve':
      return 'approve';
    case 'treasury.payment_request.reject_escalation':
    case 'reject':
      return 'reject';
    case 'treasury.payment_request.re_review':
    case 're_review':
      return 're_review';
    case 'treasury.payment_request.cancel_and_replace':
    case 'treasury.payment_request.replace':
    case 'cancel_replace':
      return 'cancel_replace';
    default:
      return 'initial_check';
  }
}

function mapHoldReason(
  rawHold: string,
  state: PaymentRequestReviewItem['state'],
  becQuarantineHold: boolean,
): PaymentRequestReviewItem['holdReason'] {
  if (rawHold === 'BEC_ACCOUNT_QUARANTINED' || becQuarantineHold || state === 'BEC_HOLD') {
    return 'BEC_ACCOUNT_QUARANTINED';
  }
  if (rawHold === 'BUDGET_LIMIT_EXCEEDED' || state === 'ESCALATED_CFO') {
    return 'BUDGET_LIMIT_EXCEEDED';
  }
  return 'NONE';
}

/**
 * Real HTTP adapter for `BudgetReviewTransportPort` targeting `aifina-api` treasury routes
 * (`/api/v1/treasury/bdds-limits`, `/api/v1/treasury/approval-queue`, `/api/v1/treasury/requests/{reqId}/*`)
 * and B38/B46b recovery route (`/api/v1/actions/{attemptKey}/result`).
 */
export function createBudgetRequestReviewHttpTransport(
  opts: TreasuryReviewHttpOptions = {},
): BudgetReviewTransportPort {
  const send = opts.fetchImpl ?? ((path: string, init?: RequestInit) => bff.request(path, init));
  let lastBudget: BudgetLineSnapshot = defaultBudgetLine(opts.getLimitId?.() ?? 'lim_default');
  let lastItems = new Map<string, PaymentRequestReviewItem>();

  function baseHeaders(scope: ReviewScope, extra: Record<string, string> = {}): Record<string, string> {
    return {
      Accept: 'application/json',
      'X-Aifina-Org-Id': scope.orgId,
      'X-Aifina-Client-Version': '1',
      ...extra,
    };
  }

  async function doFetch(path: string, init: RequestInit): Promise<Response> {
    try {
      return await send(path, init);
    } catch (err) {
      if (err instanceof HttpProblem) {
        throw {
          status: err.status,
          code: err.code,
          message: err.message,
          retryable: err.retryable || err.status === 0 || err.status === 502 || err.status === 503 || err.status === 504,
          ...(err.requestId ? { supportRef: err.requestId } : {}),
        } satisfies ReviewProblem;
      }
      throw {
        status: 0,
        code: 'aifina.network.unavailable',
        message: err instanceof Error ? err.message : 'Сетевой сбой при обращении к серверу',
        retryable: true,
      } satisfies ReviewProblem;
    }
  }

  async function fetchApprovalQueue(scope: ReviewScope): Promise<{
    budget: BudgetLineSnapshot;
    items: PaymentRequestReviewItem[];
    history: ReviewHistoryEntry[];
  }> {
    const limitsRes = await doFetch('/api/v1/treasury/bdds-limits', {
      method: 'GET',
      headers: baseHeaders(scope),
    });
    const limitsEnv = await readEnvelopeJson(limitsRes);
    const limitRows = Array.isArray(limitsEnv.data) ? limitsEnv.data : [];
    const targetLimitId = opts.getLimitId?.();
    const parsedLimits = limitRows
      .map(parseBudgetLine)
      .filter((x): x is BudgetLineSnapshot => x !== null);
    let selectedBudget =
      (targetLimitId ? parsedLimits.find(l => l.limitId === targetLimitId) : parsedLimits[0]) ??
      lastBudget;

    const queueRes = await doFetch('/api/v1/treasury/approval-queue', {
      method: 'GET',
      headers: baseHeaders(scope),
    });
    const queueEnv = await readEnvelopeJson(queueRes);
    const queueObj = asRecord(queueEnv.data) ?? {};
    const queueOrg = asString(queueObj['orgId'], scope.orgId);
    if (queueOrg && queueOrg !== scope.orgId) {
      throw {
        status: 403,
        code: 'aifina.auth.forbidden',
        message: 'Очередь согласования относится к другой организации.',
        retryable: false,
        ...(queueEnv.supportRef ? { supportRef: queueEnv.supportRef } : {}),
      } satisfies ReviewProblem;
    }
    const queueEpoch = asInt(queueObj['policyEpoch'], scope.policyEpoch);
    const activeBudgetRevRaw = queueObj['activeBudgetRevisionNo'];
    const activeBudgetRev =
      typeof activeBudgetRevRaw === 'number' && Number.isSafeInteger(activeBudgetRevRaw) && activeBudgetRevRaw > 0
        ? activeBudgetRevRaw
        : selectedBudget.revisionNo;
    const rawRequests = Array.isArray(queueObj['requests']) ? queueObj['requests'] : [];
    const nextItems: PaymentRequestReviewItem[] = [];
    for (const rawReq of rawRequests) {
      const req = asRecord(rawReq);
      if (!req) continue;
      const reqOrg = asString(req['orgId'], queueOrg);
      if (reqOrg !== scope.orgId) continue;
      const reqId = asString(req['requestId'] ?? req['id']);
      if (!reqId) continue;
      let amount: MoneyDto;
      try {
        amount = parseMoneyDto(req['amount']);
      } catch {
        continue;
      }
      const reqLimitId = asString(req['limitId'], selectedBudget.limitId);
      if (parsedLimits.length === 0 && nextItems.length === 0) {
        try {
          const limAmt = parseMoneyDto(req['limitAmount']);
          const resAmt = parseMoneyDto(req['reservedBefore']);
          selectedBudget = {
            limitId: reqLimitId,
            revisionNo: activeBudgetRev,
            currency: limAmt.currency,
            limit: limAmt,
            reserved: resAmt,
            consumed: { minor: '0' as MoneyDto['minor'], currency: limAmt.currency },
            policy: parsePolicy(req['policy']),
          };
        } catch {
          // Keep selectedBudget fallback if request omits limit math
        }
      }
      const overrun = (() => {
        try {
          return parseMoneyDto(req['overrunAmount']);
        } catch {
          return { minor: '0' as MoneyDto['minor'], currency: amount.currency };
        }
      })();
      const serverStateRaw = asString(req['state'], 'DRAFT');
      const state = mapServerStatusToReviewState(serverStateRaw);
      const payeeVerified = req['payeeVerified'] !== false && state !== 'BEC_HOLD';
      const becQuarantineHold = state === 'BEC_HOLD' || !payeeVerified;
      const holdReason = mapHoldReason(asString(req['holdReason']), state, becQuarantineHold);
      const orderState = asString(req['orderState'], 'none');
      const prev = lastItems.get(reqId);
      const reqRevRaw = req['budgetRevisionNo'];
      const budgetRevisionNo =
        typeof reqRevRaw === 'number' && Number.isSafeInteger(reqRevRaw) && reqRevRaw > 0
          ? reqRevRaw
          : selectedBudget.revisionNo;
      const paymentState = asString(req['paymentState'], 'unconfirmed');
      nextItems.push({
        requestId: reqId,
        orgId: scope.orgId,
        attemptKey: prev?.attemptKey ?? `queue_${reqId}`,
        intentDigest: prev?.intentDigest ?? `queue:${reqId}:${amount.minor}:${amount.currency}`,
        initiatorId: asString(req['initiatorId'], prev?.initiatorId ?? ''),
        payeeId: asString(req['payeeId'], prev?.payeeId ?? ''),
        payeeName: asString(req['payeeName'], prev?.payeeName ?? 'Получатель'),
        payeeAccount: asString(req['payeeAccount'], prev?.payeeAccount ?? ''),
        payeeVerified,
        becQuarantineHold,
        amount,
        limitId: reqLimitId,
        budgetRevisionNo,
        policy: parsePolicy(req['policy'] ?? selectedBudget.policy),
        state,
        holdReason,
        overrun,
        nextApproverRole:
          asString(req['nextApproverRole']) || (state === 'ESCALATED_CFO' ? 'Финдиректор' : null),
        approverContact: prev?.approverContact ?? 'cfo-desk@internal',
        decisionReason: prev?.decisionReason ?? null,
        warningCode: state === 'SIGNALLED' ? (prev?.warningCode ?? 'budget_overrun_signalled') : (prev?.warningCode ?? null),
        localOrderId: orderState && orderState !== 'none' ? `ord_${reqId}` : null,
        transmittedToBank: paymentState === 'paid' || paymentState === 'partial',
        debitedMinor: prev?.debitedMinor ?? '0',
        approvalId:
          state === 'SIGNALLED' || state === 'RE_REVIEW_APPROVED'
            ? (prev?.approvalId ?? `apr_${reqId}`)
            : null,
        invalidatedApprovalId: prev?.invalidatedApprovalId ?? null,
        replacedByRequestId: prev?.replacedByRequestId ?? null,
        linkedPreviousRequestId: prev?.linkedPreviousRequestId ?? null,
        revision: asInt(req['requestRevisionNo'], prev?.revision ?? 1),
        policyEpoch: queueEpoch,
      });
    }
    const rawHistory = Array.isArray(queueObj['history']) ? queueObj['history'] : [];
    const history: ReviewHistoryEntry[] = [];
    for (const rawEntry of rawHistory) {
      const h = asRecord(rawEntry);
      if (!h) continue;
      const requestId = asString(h['requestId']);
      if (!requestId) continue;
      const state = mapServerStatusToReviewState(asString(h['outcome'] ?? h['state'], 'DRAFT'));
      const actorRole = asString(h['actorRole']);
      history.push({
        attemptKey: asString(h['attemptKey']),
        requestId,
        action: mapHistoryAction(asString(h['action'])),
        state,
        holdReason: mapHoldReason(asString(h['holdReason']), state, state === 'BEC_HOLD'),
        actorId: asString(h['actorId'], actorRole),
        actorRole,
        budgetRevisionNo: asInt(h['budgetRevisionNo'], selectedBudget.revisionNo),
        reason: asString(h['reason']) || null,
        policyEpoch: asInt(h['policyEpoch'], queueEpoch),
      });
    }
    lastBudget = selectedBudget;
    const map = new Map<string, PaymentRequestReviewItem>();
    for (const item of nextItems) map.set(item.requestId, item);
    lastItems = map;
    return { budget: selectedBudget, items: nextItems, history };
  }

  return {
    async listQueue(scope) {
      const { budget, items, history } = await fetchApprovalQueue(scope);
      return { queue: items, history, budget, replacements: [] };
    },

    async approveRequest(scope, input) {
      const proof = opts.getHumanProofToken?.();
      const body: Record<string, unknown> = {
        budgetRevisionNo: input.expectedBudgetRevisionNo,
        ...(proof ? { humanProofToken: proof } : {}),
      };
      const res = await doFetch(`/api/v1/treasury/requests/${encodeURIComponent(input.requestId)}/approve`, {
        method: 'POST',
        headers: baseHeaders(scope, {
          'Content-Type': 'application/json',
          'Idempotency-Key': input.attemptKey,
          ...(proof ? { 'X-Human-Actor-Proof': proof } : {}),
        }),
        body: JSON.stringify(body),
      });
      const env = await readEnvelopeJson(res);
      const receipt = asRecord(env.data) ?? {};
      let nextBudget = lastBudget;
      try {
        const reservedAfter = parseMoneyDto(receipt['reservedAfter']);
        nextBudget = { ...lastBudget, reserved: reservedAfter };
        lastBudget = nextBudget;
      } catch {
        // Keep lastBudget if receipt omits reservedAfter
      }
      const item = applyReceiptToItem(
        scope,
        input.requestId,
        input.attemptKey,
        input.amount,
        input.payeeAccount,
        receipt,
        nextBudget,
      );
      lastItems.set(item.requestId, item);
      const historyEntry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: item.requestId,
        action: 'approve',
        state: item.state,
        holdReason: item.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: item.budgetRevisionNo,
        reason: item.decisionReason,
        policyEpoch: scope.policyEpoch,
      };
      return { item, budget: nextBudget, historyEntry };
    },

    async reReviewRequest(scope, input) {
      const proof = opts.getHumanProofToken?.();
      const res = await doFetch(`/api/v1/treasury/requests/${encodeURIComponent(input.requestId)}/re-review`, {
        method: 'POST',
        headers: baseHeaders(scope, {
          'Content-Type': 'application/json',
          'Idempotency-Key': input.attemptKey,
          ...(proof ? { 'X-Human-Actor-Proof': proof } : {}),
        }),
        body: JSON.stringify({
          attemptKey: input.attemptKey,
          budgetRevisionNo: input.expectedBudgetRevisionNo,
          amount: input.amount,
          payeeAccount: input.payeeAccount,
        }),
      });
      const env = await readEnvelopeJson(res);
      const receipt = asRecord(env.data) ?? {};
      let nextBudget = lastBudget;
      try {
        const reservedAfter = parseMoneyDto(receipt['reservedAfter']);
        nextBudget = {
          ...lastBudget,
          revisionNo: asInt(receipt['budgetRevisionNo'], lastBudget.revisionNo),
          reserved: reservedAfter,
        };
        lastBudget = nextBudget;
      } catch {
        // Keep lastBudget
      }
      const item = applyReceiptToItem(
        scope,
        input.requestId,
        input.attemptKey,
        input.amount,
        input.payeeAccount,
        receipt,
        nextBudget,
      );
      lastItems.set(item.requestId, item);
      const historyEntry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: item.requestId,
        action: 're_review',
        state: item.state,
        holdReason: item.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: item.budgetRevisionNo,
        reason: item.decisionReason,
        policyEpoch: scope.policyEpoch,
      };
      return { item, budget: nextBudget, historyEntry };
    },

    async rejectRequest(scope, input) {
      const proof = opts.getHumanProofToken?.();
      const res = await doFetch(
        `/api/v1/treasury/requests/${encodeURIComponent(input.requestId)}/reject-escalation`,
        {
          method: 'POST',
          headers: baseHeaders(scope, {
            'Content-Type': 'application/json',
            'Idempotency-Key': input.attemptKey,
            ...(proof ? { 'X-Human-Actor-Proof': proof } : {}),
          }),
          body: JSON.stringify({
            attemptKey: input.attemptKey,
            reason: input.reason,
          }),
        },
      );
      const env = await readEnvelopeJson(res);
      const receipt = asRecord(env.data) ?? {};
      const prev = lastItems.get(input.requestId);
      const item = applyReceiptToItem(
        scope,
        input.requestId,
        input.attemptKey,
        prev?.amount ?? { minor: '0' as MoneyDto['minor'], currency: lastBudget.currency },
        prev?.payeeAccount ?? '',
        { ...receipt, status: 'REJECTED_WITH_REASON' },
        lastBudget,
      );
      lastItems.set(item.requestId, item);
      const historyEntry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: item.requestId,
        action: 'reject',
        state: item.state,
        holdReason: item.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: item.budgetRevisionNo,
        reason: input.reason,
        policyEpoch: scope.policyEpoch,
      };
      return { item, budget: lastBudget, historyEntry };
    },

    async recoverByAttemptKey(scope, attemptKey) {
      const res = await doFetch(`/api/v1/actions/${encodeURIComponent(attemptKey)}/result`, {
        method: 'GET',
        headers: baseHeaders(scope),
      });
      if (res.status === 404) {
        return { item: null, budget: lastBudget, history: [] };
      }
      const env = await readEnvelopeJson(res);
      const rec = asRecord(env.data);
      if (!rec) {
        return { item: null, budget: lastBudget, history: [] };
      }
      const recOrg = asString(rec['orgId'], scope.orgId);
      if (recOrg !== scope.orgId) {
        throw {
          status: 403,
          code: 'aifina.auth.forbidden',
          message: 'Ключ попытки относится к другой организации.',
          retryable: false,
          ...(env.supportRef ? { supportRef: env.supportRef } : {}),
        } satisfies ReviewProblem;
      }
      const resultObj = asRecord(rec['result']) ?? asRecord(rec['receipt']) ?? rec;
      const requestId = asString(resultObj['aggregateId'] ?? rec['objectId']);
      if (!requestId) {
        return { item: null, budget: lastBudget, history: [] };
      }
      const prev = lastItems.get(requestId);
      const amount = prev?.amount ?? { minor: '0' as MoneyDto['minor'], currency: lastBudget.currency };
      const item = applyReceiptToItem(
        scope,
        requestId,
        attemptKey,
        amount,
        prev?.payeeAccount ?? '',
        resultObj,
        lastBudget,
      );
      lastItems.set(item.requestId, item);
      const entry: ReviewHistoryEntry = {
        attemptKey,
        requestId,
        action: 'approve',
        state: item.state,
        holdReason: item.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: item.budgetRevisionNo,
        reason: item.decisionReason,
        policyEpoch: scope.policyEpoch,
      };
      return { item, budget: lastBudget, history: [entry] };
    },

    async replaceRequest(scope, input) {
      const proof = opts.getHumanProofToken?.();
      const prev = lastItems.get(input.sourceRequestId);
      const newRequestId = generatePrefixedUlid('pay');
      const res = await doFetch(
        `/api/v1/treasury/requests/${encodeURIComponent(input.sourceRequestId)}/replace`,
        {
          method: 'POST',
          headers: baseHeaders(scope, {
            'Content-Type': 'application/json',
            'Idempotency-Key': input.attemptKey,
            ...(proof ? { 'X-Human-Actor-Proof': proof } : {}),
          }),
          body: JSON.stringify({
            attemptKey: input.attemptKey,
            newRequestId,
            expectedRevision: prev?.revision ?? 1,
            priorApprovalId: prev?.approvalId ?? '',
            newAmount: input.newAmount,
            newPayeeId: input.newPayeeId,
            newPayeeAccount: input.newPayeeAccount,
            payeeVerified: input.payeeVerified,
            becQuarantineHold: !input.payeeVerified,
            reason: input.reason,
          }),
        },
      );
      const env = await readEnvelopeJson(res);
      const receipt = asRecord(env.data) ?? {};
      const lineage = asRecord(receipt['lineage']) ?? {};
      let nextBudget = lastBudget;
      try {
        nextBudget = { ...lastBudget, reserved: parseMoneyDto(receipt['reservedAfter']) };
        lastBudget = nextBudget;
      } catch {
        // Keep lastBudget
      }
      const releasedAmount = (() => {
        try {
          return parseMoneyDto(receipt['releasedAmount']);
        } catch {
          return { minor: '0' as MoneyDto['minor'], currency: input.newAmount.currency };
        }
      })();
      const createdId = asString(receipt['newRequestId'], newRequestId);
      const newState = asString(receipt['newState'], input.payeeVerified ? 'DRAFT' : 'BEC_HOLD');
      const replacement = applyReceiptToItem(
        scope,
        createdId,
        input.attemptKey,
        input.newAmount,
        input.newPayeeAccount,
        {
          ...receipt,
          aggregateId: createdId,
          status: newState,
          linkedPreviousRequestId: input.sourceRequestId,
          reason: input.reason,
        },
        nextBudget,
      );
      lastItems.set(replacement.requestId, replacement);
      const comparison: ReplacementComparison = {
        sourceRequestId: input.sourceRequestId,
        newRequestId: createdId,
        oldAmount: prev?.amount ?? input.newAmount,
        newAmount: input.newAmount,
        oldPayeeAccount: prev?.payeeAccount ?? '',
        newPayeeAccount: input.newPayeeAccount,
        invalidatedApprovalId: asString(lineage['priorApprovalId'], prev?.approvalId ?? 'none'),
        releasedAmount,
        requiresNewApproval: true,
        becHeld: !input.payeeVerified || newState === 'BEC_HOLD',
      };
      const historyEntry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: createdId,
        action: 'cancel_replace',
        state: replacement.state,
        holdReason: replacement.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: replacement.budgetRevisionNo,
        reason: input.reason,
        policyEpoch: scope.policyEpoch,
      };
      return { replacement, comparison, budget: nextBudget, historyEntry };
    },
  };
}
