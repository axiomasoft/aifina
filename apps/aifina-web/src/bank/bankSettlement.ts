import { type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseWireJson } from '../money/wireMoney';
import {
  isScopeMatching,
  type HistoryConflictState,
  type ScopeSignature,
} from './bankHistory';

export type StatementSettlementStatus = 'POSTED_SETTLED' | 'PENDING_HOLD' | 'EXPIRED_HOLD';

export interface SettlementMovementFact {
  readonly txId: string;
  readonly orgId: string;
  readonly accountId: string;
  readonly bookingDate: string;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
  readonly status: StatementSettlementStatus;
  readonly counterpartyInn: string;
  readonly externalEntryId: string;
  readonly providerTxIdMutable: boolean;
  readonly version: number;
  readonly lastAuthor: string;
  readonly category: string;
  readonly periodClosed: boolean;
  readonly hasServiceBasis: boolean;
  readonly serviceBasisRef?: string | null;
  readonly isRentPurpose: boolean;
  readonly allocatedRequestId?: string | null;
}

export interface PaymentRequestBasis {
  readonly requestId: string;
  readonly limitId: string;
  readonly payerAccountId: string;
  readonly payeeId: string;
  readonly payeeAccount: string;
  readonly payeeInn: string;
  readonly plannedDay: string;
  readonly orderState: 'DRAFT' | 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK' | string;
  readonly orderDocumentDate: string;
  readonly externalDraftId: string;
  readonly amount: MoneyDto;
  readonly paid: MoneyDto;
  readonly requestReserved: MoneyDto;
  readonly executionReserved: MoneyDto;
  readonly executed: MoneyDto;
  readonly state: 'APPROVED_IN_CALENDAR' | 'PARTIALLY_PAID' | 'PAID' | string;
  readonly version: number;
}

/**
 * Matches JSON returned by `crates/aifina-treasury/src/adapters/sql/treasury_requests/lifecycle.rs`
 * lines 248-259 (`treasury.payment_request.settle`).
 */
export interface SettleOutcomeDto {
  readonly aggregateId: string;
  readonly status: string;
  readonly paid: MoneyDto;
  readonly outstanding: MoneyDto;
  readonly statementRef: string | null;
  readonly replayed: boolean;
  readonly requestReserved: MoneyDto;
  readonly executionReserved: MoneyDto;
  readonly executed: MoneyDto;
}

/**
 * Calendar outflow projection matching `PaymentRequestService::calendar_outflow`
 * (`crates/aifina-treasury/src/payment_request.rs:159-183`): `cash = paid - amount` (negative outflow).
 */
export interface CalendarRequestProjection {
  readonly requestId: string;
  readonly plannedDay: string;
  readonly accountId: string;
  readonly cashOutflowMinor: string;
  readonly currency: CurrencyCode;
  readonly outstandingMinor: string;
}

export interface UnsavedSettlementProposal {
  readonly requestId: string;
  readonly category: string;
  readonly matchTarget: string;
  readonly attemptedAmount?: MoneyDto | null;
}

export type SettlementActionStatus =
  | 'idle'
  | 'matching'
  | 'confirmed'
  | 'replayed'
  | 'unknown_outcome'
  | 'blocked_preflight'
  | 'conflict'
  | 'period_closed'
  | 'forbidden'
  | 'error';

export interface SettlementAttemptState {
  readonly txId: string;
  readonly requestId: string | null;
  readonly orgId: string;
  readonly idempotencyKey: string;
  readonly expectedVersion: number;
  readonly status: SettlementActionStatus;
  readonly confidentTotal: boolean;
  readonly separatedAsServiceFact: boolean;
  readonly serviceBasisRef: string | null;
  readonly lastConfirmedVersion: number | null;
  readonly lastConfirmedAuthor: string | null;
  readonly lastConfirmedCategory: string | null;
  readonly outcome: SettleOutcomeDto | null;
  readonly calendarProjection: CalendarRequestProjection | null;
  readonly conflict: HistoryConflictState | null;
  readonly unsavedProposal: UnsavedSettlementProposal | null;
  readonly errorCode: string | null;
  readonly errorMessage: string | null;
  readonly recoveryMs: number | null;
}

export interface SettlementAccessSnapshot {
  readonly scope: ScopeSignature;
  readonly canRead: boolean;
  readonly canSettle: boolean;
  readonly periodClosed: boolean;
}

export interface BankSettlementClient {
  refreshMovementAndRequest(
    txId: string,
    requestId: string,
    scope: ScopeSignature,
    signal?: AbortSignal,
  ): Promise<{
    movement: SettlementMovementFact;
    request: PaymentRequestBasis;
    access: SettlementAccessSnapshot;
  } | null>;

  settleDebit(
    requestId: string,
    txId: string,
    idempotencyKey: string,
    signal?: AbortSignal,
  ): Promise<SettleOutcomeDto>;

  lookupByIntentKey(
    idempotencyKey: string,
    scope: ScopeSignature,
    signal?: AbortSignal,
  ): Promise<{ outcome: SettleOutcomeDto; txId: string; requestId: string } | null>;
}

export const SETTLE_ROLLBACK_NOTICE =
  'Новые сопоставления с заявками временно отключены. Расшифровка заявки и поиск по ключу сохранены.';
export const SETTLE_UNKNOWN_OUTCOME_NOTICE =
  'Ответ о зачёте списания потерян. Не повторяйте другим ключом — найдите распределение по ключу из истории.';
export const SETTLE_MISSING_SERVICE_BASIS_NOTICE =
  'Основание услуги отсутствует — автоматическое погашение и уверенный итог остановлены.';
export const SETTLE_HOLD_REJECTED_NOTICE =
  'Удержание (hold) не может погашать заявку и резерв.';
export const SETTLE_EXCEEDS_REMAINING_NOTICE =
  'Сумма списания превышает остаток заявки. Заявка не изменена.';
export const SETTLE_ALREADY_ALLOCATED_NOTICE =
  'Списание уже распределено на другую заявку. Повторное использование запрещено.';
export const SETTLE_INN_MATCH_CONFIRM_NOTICE =
  'ИНН совпадает, но назначение строки не подтверждает аренду. Выбор аренды остановлен до явного подтверждения.';
export const SETTLE_CLOSED_PERIOD_NOTICE =
  'Период закрыт — пересмотр сопоставления запрещён.';
export const SETTLE_FORBIDDEN_NOTICE =
  'Недостаточно полномочий казначея. Данные скрыты.';

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null;
}

function readStatus(err: unknown): number {
  if (err instanceof HttpProblem) return err.status;
  if (isRecord(err) && typeof err['status'] === 'number') return err['status'];
  return 0;
}

function readCode(err: unknown): string {
  if (err instanceof HttpProblem) return err.code;
  if (isRecord(err) && typeof err['code'] === 'string') return err['code'];
  return '';
}

function isAuthError(err: unknown): boolean {
  const status = readStatus(err);
  const code = readCode(err);
  return status === 401 || status === 403 || code.startsWith('aifina.auth.') || code.startsWith('axioma.auth.');
}

function isNetworkError(err: unknown): boolean {
  if (err instanceof TypeError) return true;
  if (err instanceof DOMException && err.name === 'AbortError') return true;
  const status = readStatus(err);
  const code = readCode(err);
  if (isAuthError(err)) return false;
  return (
    status === 0 ||
    status === 408 ||
    status === 429 ||
    status >= 500 ||
    code.includes('network') ||
    code.includes('timeout') ||
    code.includes('unavailable')
  );
}

/**
 * Exact BigInt calendar outflow matching `PaymentRequestService::calendar_outflow`:
 * `cash = paid - amount` (negative outflow).
 */
export function buildCalendarProjection(
  request: PaymentRequestBasis,
  paidMinorOverride?: string,
): CalendarRequestProjection {
  const amount = BigInt(request.amount.minor);
  const paid = BigInt(paidMinorOverride ?? request.paid.minor);
  const outstanding = amount - paid;
  return {
    requestId: request.requestId,
    plannedDay: request.plannedDay,
    accountId: request.payerAccountId,
    cashOutflowMinor: (paid - amount).toString(),
    currency: request.amount.currency,
    outstandingMinor: (outstanding >= 0n ? outstanding : 0n).toString(),
  };
}

/**
 * Client-side mirror of `lifecycle.rs` settlement admission rules (exact BigInt math, 0 `number`).
 */
export function evaluateSettlementPreflight(
  movement: SettlementMovementFact,
  request: PaymentRequestBasis,
  opts: { explicitNonRentConfirmation?: boolean } = {},
): {
  readonly ok: boolean;
  readonly code: string | null;
  readonly message: string | null;
  readonly confidentTotal: boolean;
  readonly separatedAsServiceFact: boolean;
} {
  if (movement.isCredit) {
    return {
      ok: false,
      code: 'aifina.treasury.expected_debit',
      message: 'Ожидается расходное списание для зачёта заявки.',
      confidentTotal: false,
      separatedAsServiceFact: false,
    };
  }
  if (movement.status !== 'POSTED_SETTLED') {
    return {
      ok: false,
      code: 'aifina.treasury.hold_cannot_settle',
      message: SETTLE_HOLD_REJECTED_NOTICE,
      confidentTotal: false,
      separatedAsServiceFact: false,
    };
  }
  if (movement.allocatedRequestId && movement.allocatedRequestId !== request.requestId) {
    return {
      ok: false,
      code: 'aifina.treasury.statement_already_allocated',
      message: SETTLE_ALREADY_ALLOCATED_NOTICE,
      confidentTotal: true,
      separatedAsServiceFact: false,
    };
  }
  if (!movement.isRentPurpose && !movement.hasServiceBasis) {
    return {
      ok: false,
      code: 'aifina.treasury.missing_service_basis',
      message: SETTLE_MISSING_SERVICE_BASIS_NOTICE,
      confidentTotal: false,
      separatedAsServiceFact: false,
    };
  }
  if (
    movement.counterpartyInn === request.payeeInn &&
    !movement.isRentPurpose &&
    movement.hasServiceBasis &&
    !opts.explicitNonRentConfirmation
  ) {
    return {
      ok: false,
      code: 'aifina.treasury.inn_match_requires_confirmation',
      message: SETTLE_INN_MATCH_CONFIRM_NOTICE,
      confidentTotal: false,
      separatedAsServiceFact: true,
    };
  }
  if (movement.amount.currency !== request.amount.currency) {
    return {
      ok: false,
      code: 'aifina.treasury.budget_currency_mismatch',
      message: 'Валюта списания не совпадает с валютой заявки.',
      confidentTotal: false,
      separatedAsServiceFact: false,
    };
  }
  const debit = BigInt(movement.amount.minor);
  const outstanding = BigInt(request.amount.minor) - BigInt(request.paid.minor);
  const isReplaySameRequest = movement.allocatedRequestId === request.requestId;
  if (!isReplaySameRequest && debit > outstanding) {
    return {
      ok: false,
      code: 'aifina.treasury.exceeds_request_remaining',
      message: SETTLE_EXCEEDS_REMAINING_NOTICE,
      confidentTotal: true,
      separatedAsServiceFact: false,
    };
  }
  if (
    request.orderState !== 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK' ||
    movement.accountId !== request.payerAccountId ||
    movement.bookingDate < request.orderDocumentDate ||
    movement.counterpartyInn !== request.payeeInn
  ) {
    return {
      ok: false,
      code: 'aifina.treasury.order_terms_mismatch',
      message: 'Списание не соответствует условиям проверенного поручения.',
      confidentTotal: false,
      separatedAsServiceFact: false,
    };
  }
  if (
    !isReplaySameRequest &&
    (movement.providerTxIdMutable ||
      !movement.externalEntryId ||
      (movement.externalEntryId !== request.requestId &&
        movement.externalEntryId !== request.externalDraftId))
  ) {
    return {
      ok: false,
      code: 'aifina.treasury.external_ref_mismatch',
      message: 'Неустойчивая или несовпадающая ссылка банка для поручения.',
      confidentTotal: false,
      separatedAsServiceFact: false,
    };
  }
  return {
    ok: true,
    code: null,
    message: null,
    confidentTotal: true,
    separatedAsServiceFact: false,
  };
}

function parseMoney(raw: unknown): MoneyDto | null {
  if (!isRecord(raw) || typeof raw['minor'] !== 'string' || typeof raw['currency'] !== 'string') {
    return null;
  }
  return {
    minor: raw['minor'] as MoneyDto['minor'],
    currency: raw['currency'] as CurrencyCode,
  };
}

/**
 * Parses `SettleOutcomeDto` from `lifecycle.rs:248-259` JSON payload (supports `{ data: ... }` envelope).
 */
export function parseSettleOutcome(raw: unknown): SettleOutcomeDto {
  const env = isRecord(raw) && isRecord(raw['data']) ? raw['data'] : raw;
  if (!isRecord(env)) throw new Error('Malformed settle response');
  const aggregateId = typeof env['aggregateId'] === 'string' ? env['aggregateId'].trim() : '';
  const status = typeof env['status'] === 'string' ? env['status'].trim() : '';
  const paid = parseMoney(env['paid']);
  const outstanding = parseMoney(env['outstanding']);
  const requestReserved = parseMoney(env['requestReserved']);
  const executionReserved = parseMoney(env['executionReserved']);
  const executed = parseMoney(env['executed']);
  if (!aggregateId || !status || !paid || !outstanding || !requestReserved || !executionReserved || !executed) {
    throw new Error('Incomplete settle outcome fields');
  }
  return {
    aggregateId,
    status,
    paid,
    outstanding,
    statementRef: typeof env['statementRef'] === 'string' ? env['statementRef'] : null,
    replayed: env['replayed'] === true,
    requestReserved,
    executionReserved,
    executed,
  };
}

/**
 * Live HTTP client matching `crates/aifina-api`:
 * - `GET /api/v1/treasury/calendar`
 * - `GET /api/v1/treasury/bdds-limits`
 * - `POST /api/v1/metadata/commands/treasury.payment_request.settle` (`routes/treasury.rs`, `lifecycle.rs`)
 * - `GET /api/v1/actions/{attemptKey}/result` (B38 recovery route)
 */
export const httpTreasuryReadClient = {
  async readCalendar(signal?: AbortSignal): Promise<unknown> {
    const init: RequestInit = {
      method: 'GET',
      headers: { 'AiFina-Version': '2026-10-01' },
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request('/api/v1/treasury/calendar', init);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    return parseWireJson(await response.text());
  },
  async readLimits(signal?: AbortSignal): Promise<unknown> {
    const init: RequestInit = {
      method: 'GET',
      headers: { 'AiFina-Version': '2026-10-01' },
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request('/api/v1/treasury/bdds-limits', init);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    return parseWireJson(await response.text());
  },
  async settleDebit(
    requestId: string,
    txId: string,
    idempotencyKey: string,
    signal?: AbortSignal,
  ): Promise<SettleOutcomeDto> {
    const init: RequestInit = {
      method: 'POST',
      headers: {
        'AiFina-Version': '2026-10-01',
        'Content-Type': 'application/json',
        'Idempotency-Key': idempotencyKey,
      },
      body: JSON.stringify({
        operation: 'settle',
        id: requestId,
        statementId: txId,
      }),
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request(
      '/api/v1/metadata/commands/treasury.payment_request.settle',
      init,
    );
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    return parseSettleOutcome(parseWireJson(await response.text()));
  },
  async lookupActionResult(
    idempotencyKey: string,
    signal?: AbortSignal,
  ): Promise<{ outcome: SettleOutcomeDto; txId: string; requestId: string } | null> {
    const init: RequestInit = {
      method: 'GET',
      headers: {
        'AiFina-Version': '2026-10-01',
        'X-Aifina-Client-Version': '1.0',
      },
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request(
      `/api/v1/actions/${encodeURIComponent(idempotencyKey)}/result`,
      init,
    );
    if (response.status === 404) return null;
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const parsed = parseWireJson(await response.text());
    const env = isRecord(parsed) && isRecord(parsed['data']) ? parsed['data'] : parsed;
    if (!isRecord(env)) return null;
    const rawReceipt = isRecord(env['receipt']) ? env['receipt'] : env['result'] ?? env;
    if (!isRecord(rawReceipt)) return null;
    const outcome = parseSettleOutcome(rawReceipt);
    return {
      outcome,
      txId: outcome.statementRef ?? '',
      requestId: outcome.aggregateId,
    };
  },
};

export interface BankSettlementControllerOptions {
  readonly client: BankSettlementClient;
  readonly initialScope: ScopeSignature;
  readonly nowMs?: () => number;
}

/**
 * Externalized settlement controller kept OUTSIDE Vue panels so `unknown_outcome`,
 * `idempotencyKey`, `unsavedProposal`, and `returnFocusTxId` survive unmount/resize/navigation.
 */
export function createBankSettlementController(opts: BankSettlementControllerOptions) {
  const nowMs = opts.nowMs ?? (() => Date.now());
  let scope: ScopeSignature = opts.initialScope;
  let scopeEpoch = 0;
  let seq = 0;
  let scopeChanged = false;
  let accessDenied = false;
  let returnFocusTxId = '';
  const attemptsByTx = new Map<string, SettlementAttemptState>();
  const outcomesByKey = new Map<string, SettleOutcomeDto>();
  const proposalsByTx = new Map<string, UnsavedSettlementProposal>();
  const disconnectAtByTx = new Map<string, number>();

  function getScope(): ScopeSignature {
    return scope;
  }

  function isScopeChanged(): boolean {
    return scopeChanged;
  }

  function isAccessDenied(): boolean {
    return accessDenied;
  }

  function getReturnFocusTxId(): string {
    return returnFocusTxId;
  }

  function setUnsavedProposal(txId: string, proposal: UnsavedSettlementProposal): void {
    proposalsByTx.set(txId, proposal);
  }

  function getAttempt(txId: string): SettlementAttemptState | null {
    const st = attemptsByTx.get(txId);
    if (!st || st.orgId !== scope.orgId) return null;
    if (scopeChanged || accessDenied) {
      return { ...st, outcome: null, calendarProjection: null, conflict: null, unsavedProposal: null };
    }
    return st;
  }

  function findOutcomeByKey(idempotencyKey: string): SettleOutcomeDto | null {
    if (scopeChanged || accessDenied) return null;
    return outcomesByKey.get(idempotencyKey) ?? null;
  }

  function setActiveScope(nextScope: ScopeSignature): void {
    if (nextScope.orgId !== scope.orgId) {
      resetForScopeChange(nextScope);
      return;
    }
    scope = nextScope;
    scopeChanged = false;
  }

  function resetForScopeChange(nextScope: ScopeSignature): void {
    if (isScopeMatching(scope, nextScope)) return;
    scope = nextScope;
    scopeEpoch++;
    scopeChanged = true;
    accessDenied = false;
    returnFocusTxId = '';
    attemptsByTx.clear();
    outcomesByKey.clear();
    proposalsByTx.clear();
    disconnectAtByTx.clear();
  }

  function revokeAccess(): void {
    accessDenied = true;
    for (const [txId, prev] of attemptsByTx.entries()) {
      attemptsByTx.set(txId, {
        ...prev,
        status: 'forbidden',
        outcome: null,
        calendarProjection: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.forbidden',
        errorMessage: SETTLE_FORBIDDEN_NOTICE,
      });
    }
  }

  async function matchAndSettle(
    movement: SettlementMovementFact,
    request: PaymentRequestBasis,
    optsSettle: {
      allowSettlementMatching: boolean;
      expectedVersion: number;
      idempotencyKey?: string;
      explicitNonRentConfirmation?: boolean;
      signal?: AbortSignal;
    },
  ): Promise<SettlementAttemptState> {
    returnFocusTxId = movement.txId;
    if (!optsSettle.allowSettlementMatching) {
      const existingKey = optsSettle.idempotencyKey ?? attemptsByTx.get(movement.txId)?.idempotencyKey ?? '';
      const existingOutcome = existingKey ? (outcomesByKey.get(existingKey) ?? null) : (attemptsByTx.get(movement.txId)?.outcome ?? null);
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: request.requestId,
        orgId: scope.orgId,
        idempotencyKey: existingKey,
        expectedVersion: optsSettle.expectedVersion,
        status: existingOutcome ? 'confirmed' : 'forbidden',
        confidentTotal: Boolean(existingOutcome),
        separatedAsServiceFact: false,
        serviceBasisRef: movement.serviceBasisRef ?? null,
        lastConfirmedVersion: movement.version,
        lastConfirmedAuthor: movement.lastAuthor,
        lastConfirmedCategory: movement.category,
        outcome: existingOutcome,
        calendarProjection: existingOutcome
          ? buildCalendarProjection(request, existingOutcome.paid.minor)
          : buildCalendarProjection(request),
        conflict: null,
        unsavedProposal: proposalsByTx.get(movement.txId) ?? null,
        errorCode: 'aifina.treasury.matching_disabled',
        errorMessage: SETTLE_ROLLBACK_NOTICE,
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }

    const startEpoch = scopeEpoch;
    const reqScope = scope;
    let refreshed;
    try {
      refreshed = await opts.client.refreshMovementAndRequest(
        movement.txId,
        request.requestId,
        reqScope,
        optsSettle.signal,
      );
    } catch (err) {
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return {
          txId: movement.txId,
          requestId: request.requestId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: optsSettle.expectedVersion,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: 'Объект недоступен в текущей области.',
          recoveryMs: null,
        };
      }
      if (isAuthError(err)) {
        revokeAccess();
        return getAttempt(movement.txId) ?? {
          txId: movement.txId,
          requestId: request.requestId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: optsSettle.expectedVersion,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: readCode(err) || 'aifina.auth.forbidden',
          errorMessage: SETTLE_FORBIDDEN_NOTICE,
          recoveryMs: null,
        };
      }
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: request.requestId,
        orgId: scope.orgId,
        idempotencyKey: optsSettle.idempotencyKey ?? attemptsByTx.get(movement.txId)?.idempotencyKey ?? '',
        expectedVersion: optsSettle.expectedVersion,
        status: isNetworkError(err) ? 'unknown_outcome' : 'error',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: null,
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        outcome: null,
        calendarProjection: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: readCode(err) || 'aifina.infra.unavailable',
        errorMessage: SETTLE_UNKNOWN_OUTCOME_NOTICE,
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }

    if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId || !refreshed) {
      return {
        txId: movement.txId,
        requestId: request.requestId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: optsSettle.expectedVersion,
        status: 'forbidden',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: null,
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        outcome: null,
        calendarProjection: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.scope_changed',
        errorMessage: 'Объект недоступен в текущей области.',
        recoveryMs: null,
      };
    }

    if (!isScopeMatching(scope, refreshed.access.scope)) {
      resetForScopeChange(refreshed.access.scope);
      return {
        txId: movement.txId,
        requestId: request.requestId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: optsSettle.expectedVersion,
        status: 'forbidden',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: null,
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        outcome: null,
        calendarProjection: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.scope_changed',
        errorMessage: 'Область компании или роли изменилась.',
        recoveryMs: null,
      };
    }

    accessDenied = !refreshed.access.canRead;
    if (!refreshed.access.canRead || !refreshed.access.canSettle) {
      if (!refreshed.access.canRead) revokeAccess();
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: request.requestId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: refreshed.movement.version,
        status: 'forbidden',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: refreshed.access.canRead ? (refreshed.movement.serviceBasisRef ?? null) : null,
        lastConfirmedVersion: refreshed.access.canRead ? refreshed.movement.version : null,
        lastConfirmedAuthor: refreshed.access.canRead ? refreshed.movement.lastAuthor : null,
        lastConfirmedCategory: refreshed.access.canRead ? refreshed.movement.category : null,
        outcome: null,
        calendarProjection: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.forbidden',
        errorMessage: SETTLE_FORBIDDEN_NOTICE,
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }

    const mv = refreshed.movement;
    const req = refreshed.request;
    const proposal = proposalsByTx.get(movement.txId) ?? null;
    if (refreshed.access.periodClosed || mv.periodClosed) {
      const conflict: HistoryConflictState | null = proposal
        ? {
            txId: movement.txId,
            bankAmountImmutable: mv.amount,
            serverVersion: mv.version,
            serverAuthor: mv.lastAuthor,
            serverCategory: mv.category,
            serverMatchTarget: mv.allocatedRequestId ?? '',
            proposalCategory: proposal.category,
            proposalMatchTarget: proposal.matchTarget,
            proposalAttemptedAmount: proposal.attemptedAmount ?? null,
            periodClosed: true,
          }
        : null;
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: req.requestId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: mv.version,
        status: 'period_closed',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: mv.serviceBasisRef ?? null,
        lastConfirmedVersion: mv.version,
        lastConfirmedAuthor: mv.lastAuthor,
        lastConfirmedCategory: mv.category,
        outcome: null,
        calendarProjection: buildCalendarProjection(req),
        conflict,
        unsavedProposal: proposal,
        errorCode: 'aifina.ledger.period_closed',
        errorMessage: SETTLE_CLOSED_PERIOD_NOTICE,
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }

    if (mv.version !== optsSettle.expectedVersion) {
      const conflict: HistoryConflictState = {
        txId: movement.txId,
        bankAmountImmutable: mv.amount,
        serverVersion: mv.version,
        serverAuthor: mv.lastAuthor,
        serverCategory: mv.category,
        serverMatchTarget: mv.allocatedRequestId ?? '',
        proposalCategory: proposal?.category ?? movement.category,
        proposalMatchTarget: proposal?.matchTarget ?? req.requestId,
        proposalAttemptedAmount: proposal?.attemptedAmount ?? null,
        periodClosed: false,
      };
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: req.requestId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: mv.version,
        status: 'conflict',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: mv.serviceBasisRef ?? null,
        lastConfirmedVersion: mv.version,
        lastConfirmedAuthor: mv.lastAuthor,
        lastConfirmedCategory: mv.category,
        outcome: null,
        calendarProjection: buildCalendarProjection(req),
        conflict,
        unsavedProposal: proposal,
        errorCode: 'aifina.treasury.version_conflict',
        errorMessage: 'Версия строки изменилась на другом устройстве. Сравните обе версии.',
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }

    const preflight = evaluateSettlementPreflight(mv, req, {
      ...(optsSettle.explicitNonRentConfirmation !== undefined
        ? { explicitNonRentConfirmation: optsSettle.explicitNonRentConfirmation }
        : {}),
    });
    if (!preflight.ok) {
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: req.requestId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: mv.version,
        status: 'blocked_preflight',
        confidentTotal: preflight.confidentTotal,
        separatedAsServiceFact: preflight.separatedAsServiceFact,
        serviceBasisRef: mv.serviceBasisRef ?? null,
        lastConfirmedVersion: mv.version,
        lastConfirmedAuthor: mv.lastAuthor,
        lastConfirmedCategory: mv.category,
        outcome: null,
        calendarProjection: buildCalendarProjection(req),
        conflict: null,
        unsavedProposal: proposal,
        errorCode: preflight.code,
        errorMessage: preflight.message,
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }

    const idempotencyKey =
      optsSettle.idempotencyKey ??
      (attemptsByTx.get(movement.txId)?.status === 'unknown_outcome'
        ? attemptsByTx.get(movement.txId)!.idempotencyKey
        : `stl-${req.requestId.slice(-8)}-${mv.txId.slice(-8)}-${++seq}`);

    try {
      const outcome = await opts.client.settleDebit(req.requestId, mv.txId, idempotencyKey, optsSettle.signal);
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return {
          txId: movement.txId,
          requestId: req.requestId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: 'Область компании или роли изменилась.',
          recoveryMs: null,
        };
      }
      outcomesByKey.set(idempotencyKey, outcome);
      const started = disconnectAtByTx.get(movement.txId);
      const recoveryMs = started !== undefined ? Math.max(0, nowMs() - started) : null;
      disconnectAtByTx.delete(movement.txId);
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: req.requestId,
        orgId: scope.orgId,
        idempotencyKey,
        expectedVersion: mv.version,
        status: outcome.replayed ? 'replayed' : 'confirmed',
        confidentTotal: true,
        separatedAsServiceFact: false,
        serviceBasisRef: null,
        lastConfirmedVersion: mv.version,
        lastConfirmedAuthor: mv.lastAuthor,
        lastConfirmedCategory: mv.category,
        outcome,
        calendarProjection: buildCalendarProjection(req, outcome.paid.minor),
        conflict: null,
        unsavedProposal: null,
        errorCode: null,
        errorMessage: null,
        recoveryMs,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    } catch (err) {
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return {
          txId: movement.txId,
          requestId: req.requestId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: 'Область компании или роли изменилась.',
          recoveryMs: null,
        };
      }
      if (isAuthError(err)) {
        revokeAccess();
        return getAttempt(movement.txId) ?? {
          txId: movement.txId,
          requestId: req.requestId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: mv.version,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: readCode(err) || 'aifina.auth.forbidden',
          errorMessage: SETTLE_FORBIDDEN_NOTICE,
          recoveryMs: null,
        };
      }
      if (isNetworkError(err)) {
        if (!disconnectAtByTx.has(movement.txId)) {
          disconnectAtByTx.set(movement.txId, nowMs());
        }
        const state: SettlementAttemptState = {
          txId: movement.txId,
          requestId: req.requestId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: mv.version,
          status: 'unknown_outcome',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: mv.version,
          lastConfirmedAuthor: mv.lastAuthor,
          lastConfirmedCategory: mv.category,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: proposal,
          errorCode: readCode(err) || 'aifina.infra.unavailable',
          errorMessage: SETTLE_UNKNOWN_OUTCOME_NOTICE,
          recoveryMs: null,
        };
        attemptsByTx.set(movement.txId, state);
        return state;
      }
      const state: SettlementAttemptState = {
        txId: movement.txId,
        requestId: req.requestId,
        orgId: scope.orgId,
        idempotencyKey,
        expectedVersion: mv.version,
        status: 'error',
        confidentTotal: false,
        separatedAsServiceFact: false,
        serviceBasisRef: null,
        lastConfirmedVersion: mv.version,
        lastConfirmedAuthor: mv.lastAuthor,
        lastConfirmedCategory: mv.category,
        outcome: null,
        calendarProjection: buildCalendarProjection(req),
        conflict: null,
        unsavedProposal: proposal,
        errorCode: readCode(err) || 'aifina.treasury.settle_failed',
        errorMessage: err instanceof Error ? err.message : 'Ошибка зачёта списания.',
        recoveryMs: null,
      };
      attemptsByTx.set(movement.txId, state);
      return state;
    }
  }

  async function recoverByIntentKey(
    txId: string,
    idempotencyKey: string,
    request: PaymentRequestBasis,
    signal?: AbortSignal,
  ): Promise<SettlementAttemptState> {
    const startEpoch = scopeEpoch;
    const reqScope = scope;
    try {
      const found = await opts.client.lookupByIntentKey(idempotencyKey, reqScope, signal);
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return {
          txId,
          requestId: request.requestId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: 'Область компании или роли изменилась.',
          recoveryMs: null,
        };
      }
      if (!found) {
        return getAttempt(txId) ?? {
          txId,
          requestId: request.requestId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: 0,
          status: 'unknown_outcome',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.treasury.outcome_not_found',
          errorMessage: SETTLE_UNKNOWN_OUTCOME_NOTICE,
          recoveryMs: null,
        };
      }
      outcomesByKey.set(idempotencyKey, found.outcome);
      const started = disconnectAtByTx.get(txId);
      const recoveryMs = started !== undefined ? Math.max(0, nowMs() - started) : null;
      disconnectAtByTx.delete(txId);
      const state: SettlementAttemptState = {
        txId: found.txId,
        requestId: found.requestId,
        orgId: scope.orgId,
        idempotencyKey,
        expectedVersion: attemptsByTx.get(txId)?.expectedVersion ?? 0,
        status: 'confirmed',
        confidentTotal: true,
        separatedAsServiceFact: false,
        serviceBasisRef: null,
        lastConfirmedVersion: attemptsByTx.get(txId)?.lastConfirmedVersion ?? null,
        lastConfirmedAuthor: attemptsByTx.get(txId)?.lastConfirmedAuthor ?? null,
        lastConfirmedCategory: attemptsByTx.get(txId)?.lastConfirmedCategory ?? null,
        outcome: found.outcome,
        calendarProjection: buildCalendarProjection(request, found.outcome.paid.minor),
        conflict: null,
        unsavedProposal: null,
        errorCode: null,
        errorMessage: null,
        recoveryMs,
      };
      attemptsByTx.set(txId, state);
      return state;
    } catch (err) {
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return {
          txId,
          requestId: request.requestId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: 'Область компании или роли изменилась.',
          recoveryMs: null,
        };
      }
      if (isAuthError(err)) {
        revokeAccess();
        return getAttempt(txId) ?? {
          txId,
          requestId: request.requestId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: 0,
          status: 'forbidden',
          confidentTotal: false,
          separatedAsServiceFact: false,
          serviceBasisRef: null,
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          outcome: null,
          calendarProjection: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: readCode(err) || 'aifina.auth.forbidden',
          errorMessage: SETTLE_FORBIDDEN_NOTICE,
          recoveryMs: null,
        };
      }
      throw err;
    }
  }

  return {
    getScope,
    isScopeChanged,
    isAccessDenied,
    getReturnFocusTxId,
    setUnsavedProposal,
    getAttempt,
    findOutcomeByKey,
    setActiveScope,
    resetForScopeChange,
    revokeAccess,
    matchAndSettle,
    recoverByIntentKey,
  };
}
