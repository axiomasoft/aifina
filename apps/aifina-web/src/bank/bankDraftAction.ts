import { type MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseWireJson } from '../money/wireMoney';
import {
  isScopeMatching,
  type HistoryConflictState,
  type HistoryMovementRow,
  type ScopeSignature,
} from './bankHistory';

/**
 * Matches persisted draft link fields in
 * `crates/aifina-store-sqlite/src/engines/bank/statement/draft.rs` (`DraftLink`)
 * and `proposed_fields` written by `draft::categorize`.
 */
export interface BankDraftLink {
  readonly draftId: string;
  readonly statementTxId: string;
  readonly status: 'DRAFT' | 'POSTED' | string;
  readonly revision: number;
  readonly journalEntryId: string | null;
  readonly accountCode: string | null;
  readonly contractId?: string | null;
}

/**
 * Matches JSON returned by `POST /api/v1/bank/transactions/{tx_id}/categorize`
 * inside `dispatch_idempotent_command`'s `{ data: ... }` envelope
 * (`crates/aifina-api/src/routes/bank_statements.rs` & `statement_smoke.rs`).
 */
export interface CategorizeDraftResponse {
  readonly aggregateId: string;
  readonly draft: {
    readonly statementTxId: string;
    readonly bankAccountId: string;
    readonly accountCode: string | null;
    readonly rulePriority?: number;
    readonly disposition?: string;
    readonly contractId?: string | null;
  };
}

/**
 * Matches `view()` in `crates/aifina-store-sqlite/src/engines/bank/statement/mod.rs`.
 * Note: `draftLink` is optional because live `GET /api/v1/bank/transactions` does not yet
 * embed B30 `draft::read_draft_link` — when absent, readers must NOT fabricate a link.
 */
export interface BankTransactionWire {
  readonly id: string;
  readonly accountId: string;
  readonly entry: unknown;
  readonly expired: boolean;
  readonly journalEntryId: string | null;
  readonly draftLink?: BankDraftLink | null;
}

export interface BankDraftAccessSnapshot {
  readonly scope: ScopeSignature;
  readonly canReadHistory: boolean;
  readonly canCreateDraft: boolean;
  readonly periodClosed: boolean;
}

export interface BankDraftRowSnapshot {
  readonly row: HistoryMovementRow;
  readonly draftLink: BankDraftLink | null;
  readonly access: BankDraftAccessSnapshot;
}

export interface UnsavedDraftProposal {
  readonly category: string;
  readonly matchTarget: string;
  readonly attemptedAmount?: MoneyDto | null;
}

export type BankDraftActionStatus =
  | 'idle'
  | 'checking'
  | 'creating'
  | 'confirmed'
  | 'unknown_outcome'
  | 'conflict'
  | 'period_closed'
  | 'forbidden'
  | 'not_found'
  | 'error';

export interface BankDraftAttemptState {
  readonly txId: string;
  readonly orgId: string;
  readonly idempotencyKey: string;
  readonly expectedVersion: number;
  readonly status: BankDraftActionStatus;
  readonly lastConfirmedVersion: number | null;
  readonly lastConfirmedAuthor: string | null;
  readonly lastConfirmedCategory: string | null;
  readonly draftLink: BankDraftLink | null;
  readonly conflict: HistoryConflictState | null;
  readonly unsavedProposal: UnsavedDraftProposal | null;
  readonly errorCode: string | null;
  readonly errorMessage: string | null;
  readonly supportRef: string | null;
  readonly recoveryMs: number | null;
}

export interface BankDraftClient {
  /**
   * Re-read current permissions, transaction version/period lock, and persisted B30 draft link.
   * Returning `null` means the transaction disappeared in the current scope (never auto-substitute).
   */
  refreshRowAndLink(
    txId: string,
    scope: ScopeSignature,
    signal?: AbortSignal,
  ): Promise<BankDraftRowSnapshot | null>;

  /**
   * Execute `POST /api/v1/bank/transactions/{tx_id}/categorize` with `body: {}`
   * (no duplicate `txId` in body — backend `bind_path` rejects duplicates with 422)
   * and `Idempotency-Key`.
   */
  categorizeDraft(
    txId: string,
    idempotencyKey: string,
    signal?: AbortSignal,
    proposedAccountCode?: string,
  ): Promise<CategorizeDraftResponse>;
}

export const DRAFT_ROLLBACK_NOTICE =
  'Создание учётного черновика из строки временно отключено. Чтение уже созданных связей сохранено.';

export const DRAFT_READONLY_NOTICE =
  'Недостаточно прав для создания черновика (нужно bank.statement.post). Доступна только история.';

export const DRAFT_CLOSED_PERIOD_NOTICE =
  'Период закрыт — создание или изменение черновика запрещено.';

export const DRAFT_UNKNOWN_OUTCOME_NOTICE =
  'Ответ о создании черновика потерян. Не создавайте дубликат — перечитайте ссылки строки.';

export const DRAFT_NOT_FOUND_NOTICE =
  'Исходная строка больше недоступна в текущей области. Автоподмена другой строкой запрещена.';

export const DRAFT_AMBIGUOUS_LINK_NOTICE =
  'Обнаружено несколько черновиков для одной строки (409). Автовыбор запрещён.';

export const DRAFT_SCOPE_CHANGED_NOTICE =
  'Компания, роль или эпоха прав изменились. Старые ссылки и попытки скрыты.';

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

function readSupportRef(err: unknown): string | null {
  if (err instanceof HttpProblem && err.requestId) return err.requestId;
  if (isRecord(err) && typeof err['requestId'] === 'string' && err['requestId']) {
    return err['requestId'];
  }
  return null;
}

function isAuthError(err: unknown): boolean {
  const status = readStatus(err);
  const code = readCode(err);
  return status === 401 || status === 403 || code.startsWith('aifina.auth.') || code.startsWith('axioma.auth.');
}

function isNetworkOrTransientError(err: unknown): boolean {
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
    code.includes('unavailable') ||
    code === 'aifina.transport.unexpected_content_type'
  );
}

export function parseBankDraftLink(raw: unknown): BankDraftLink | null {
  if (!isRecord(raw)) return null;
  const draftId = typeof raw['draftId'] === 'string' ? raw['draftId'].trim() : '';
  const statementTxId = typeof raw['statementTxId'] === 'string' ? raw['statementTxId'].trim() : '';
  const status = typeof raw['status'] === 'string' ? raw['status'].trim() : '';
  const revision = typeof raw['revision'] === 'number' ? raw['revision'] : Number(raw['revision']);
  if (!draftId || !statementTxId || !status || !Number.isFinite(revision) || revision < 1) {
    return null;
  }
  const journalEntryId =
    typeof raw['journalEntryId'] === 'string' && raw['journalEntryId'].trim()
      ? raw['journalEntryId'].trim()
      : null;
  const accountCode =
    typeof raw['accountCode'] === 'string' && raw['accountCode'].trim()
      ? raw['accountCode'].trim()
      : null;
  const contractId =
    typeof raw['contractId'] === 'string' && raw['contractId'].trim()
      ? raw['contractId'].trim()
      : null;
  return {
    draftId,
    statementTxId,
    status,
    revision,
    journalEntryId,
    accountCode,
    ...(contractId ? { contractId } : {}),
  };
}

export function parseCategorizeResponse(raw: unknown, expectedTxId: string): CategorizeDraftResponse {
  const envelope = isRecord(raw) && isRecord(raw['data']) ? raw['data'] : raw;
  if (!isRecord(envelope)) {
    throw new Error('Malformed categorize draft response');
  }
  const aggregateId = typeof envelope['aggregateId'] === 'string' ? envelope['aggregateId'].trim() : '';
  const draft = isRecord(envelope['draft']) ? envelope['draft'] : null;
  if (!aggregateId || !draft) {
    throw new Error('Missing aggregateId or draft in categorize response');
  }
  const statementTxId =
    typeof draft['statementTxId'] === 'string' ? draft['statementTxId'].trim() : '';
  if (statementTxId !== expectedTxId) {
    throw new Error('Draft statementTxId does not match requested transaction');
  }
  const bankAccountId =
    typeof draft['bankAccountId'] === 'string' ? draft['bankAccountId'].trim() : '';
  const accountCode =
    typeof draft['accountCode'] === 'string' && draft['accountCode'].trim()
      ? draft['accountCode'].trim()
      : null;
  const contractId =
    typeof draft['contractId'] === 'string' && draft['contractId'].trim()
      ? draft['contractId'].trim()
      : null;
  const rulePriority =
    typeof draft['rulePriority'] === 'number' ? draft['rulePriority'] : undefined;
  const disposition =
    typeof draft['disposition'] === 'string' ? draft['disposition'] : undefined;
  return {
    aggregateId,
    draft: {
      statementTxId,
      bankAccountId,
      accountCode,
      ...(rulePriority !== undefined ? { rulePriority } : {}),
      ...(disposition !== undefined ? { disposition } : {}),
      ...(contractId !== null ? { contractId } : {}),
    },
  };
}

/**
 * Verifies a draft link strictly belongs to `row.txId` before allowing navigation.
 * Never substitutes another row's draft link.
 */
export function resolveVerifiedDraftHref(row: HistoryMovementRow, link: BankDraftLink | null): string | null {
  if (!link || link.statementTxId !== row.txId) return null;
  const encodedId = encodeURIComponent(link.draftId);
  const encodedTx = encodeURIComponent(row.txId);
  return `/documents/drafts/${encodedId}?sourceTx=${encodedTx}`;
}

function makeAttemptKey(txId: string, version: number, seq: number): string {
  const safeTx = txId.replace(/[^A-Za-z0-9_-]/g, '').slice(0, 24) || 'tx';
  return `cat-${safeTx}-v${version}-${seq}`;
}

/**
 * Live HTTP adapter matching `crates/aifina-api/src/routes/bank_statements.rs`:
 * - `POST /api/v1/bank/transactions/{tx_id}/categorize` (body `{}` only, `Idempotency-Key` header)
 * - `GET /api/v1/bank/transactions` (strict JSON content-type & no fabricated draft links)
 */
export const httpBankDraftClient: Pick<BankDraftClient, 'categorizeDraft'> & {
  listTransactions(signal?: AbortSignal): Promise<BankTransactionWire[]>;
} = {
  async listTransactions(signal) {
    const init: RequestInit = {
      method: 'GET',
      headers: { 'AiFina-Version': '2026-10-01' },
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request('/api/v1/bank/transactions', init);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const parsed = parseWireJson(await response.text());
    const data = isRecord(parsed) && Array.isArray(parsed['data']) ? parsed['data'] : null;
    if (!data) {
      throw new Error('Malformed bank transactions response');
    }
    const items: BankTransactionWire[] = [];
    for (const entry of data) {
      if (!isRecord(entry) || typeof entry['id'] !== 'string' || typeof entry['accountId'] !== 'string') {
        continue;
      }
      items.push({
        id: entry['id'],
        accountId: entry['accountId'],
        entry: entry['entry'],
        expired: entry['expired'] === true,
        journalEntryId:
          typeof entry['journalEntryId'] === 'string' && entry['journalEntryId'].trim()
            ? entry['journalEntryId'].trim()
            : null,
        draftLink: parseBankDraftLink(entry['draftLink']),
      });
    }
    return items;
  },

  async categorizeDraft(txId, idempotencyKey, signal, proposedAccountCode) {
    const payload =
      proposedAccountCode && proposedAccountCode.trim()
        ? JSON.stringify({ proposedAccountCode: proposedAccountCode.trim() })
        : '{}';
    const init: RequestInit = {
      method: 'POST',
      headers: {
        'AiFina-Version': '2026-10-01',
        'Content-Type': 'application/json',
        'Idempotency-Key': idempotencyKey,
      },
      // Backend `bind_path` injects `txId` and rejects duplicate `txId` in body with 422.
      body: payload,
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request(
      `/api/v1/bank/transactions/${encodeURIComponent(txId)}/categorize`,
      init,
    );
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    return parseCategorizeResponse(parseWireJson(await response.text()), txId);
  },
};

export interface BankDraftControllerOptions {
  readonly client: BankDraftClient;
  readonly initialScope: ScopeSignature;
  readonly nowMs?: () => number;
}

/**
 * Externalized stateful controller kept OUTSIDE Vue component trees so `unknown_outcome`,
 * `idempotencyKey`, `unsavedProposal`, and `returnFocusTxId` survive panel unmount,
 * layout switches, and resizes.
 */
export function createBankDraftController(opts: BankDraftControllerOptions) {
  const nowMs = opts.nowMs ?? (() => Date.now());
  let scope: ScopeSignature = opts.initialScope;
  let seq = 0;
  let scopeEpoch = 0;
  let returnFocusTxId = '';
  let scopeChanged = false;
  let accessDenied = false;
  let historyVisible = true;
  let canCreateDraft = false;
  const attemptsByTx = new Map<string, BankDraftAttemptState>();
  const linksByTx = new Map<string, BankDraftLink>();
  const proposalsByTx = new Map<string, UnsavedDraftProposal>();
  const disconnectStartedAtByTx = new Map<string, number>();

  function getScope(): ScopeSignature {
    return scope;
  }

  function isScopeChanged(): boolean {
    return scopeChanged;
  }

  function isAccessDenied(): boolean {
    return accessDenied;
  }

  function canReadHistory(): boolean {
    return historyVisible;
  }

  function canCreate(): boolean {
    return canCreateDraft;
  }

  function getReturnFocusTxId(): string {
    return returnFocusTxId;
  }

  function setReturnFocusTxId(txId: string): void {
    returnFocusTxId = txId;
  }

  function getLink(txId: string): BankDraftLink | null {
    if (scopeChanged || accessDenied || !historyVisible) return null;
    const link = linksByTx.get(txId);
    if (!link || link.statementTxId !== txId) return null;
    return link;
  }

  function getAttempt(txId: string): BankDraftAttemptState | null {
    const attempt = attemptsByTx.get(txId);
    if (!attempt) return null;
    if (attempt.orgId !== scope.orgId) return null;
    if (scopeChanged || accessDenied || !historyVisible) {
      // Never leak sensitive draft details, conflicts, or proposals while access is revoked.
      return {
        ...attempt,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
      };
    }
    return attempt;
  }

  function setUnsavedProposal(txId: string, proposal: UnsavedDraftProposal): void {
    proposalsByTx.set(txId, proposal);
    const prev = attemptsByTx.get(txId);
    if (prev && prev.orgId === scope.orgId) {
      attemptsByTx.set(txId, { ...prev, unsavedProposal: proposal });
    }
  }

  function getVisibleProposal(txId: string): UnsavedDraftProposal | null {
    if (scopeChanged || accessDenied || !historyVisible) return null;
    return proposalsByTx.get(txId) ?? null;
  }

  function resetForScopeChange(nextScope: ScopeSignature): void {
    if (isScopeMatching(scope, nextScope)) return;
    scope = nextScope;
    scopeEpoch++;
    scopeChanged = true;
    accessDenied = false;
    historyVisible = false;
    canCreateDraft = false;
    returnFocusTxId = '';
    attemptsByTx.clear();
    linksByTx.clear();
    proposalsByTx.clear();
    disconnectStartedAtByTx.clear();
  }

  function markAccessRevoked(fullDeny = true): void {
    accessDenied = fullDeny;
    historyVisible = !fullDeny;
    canCreateDraft = false;
    linksByTx.clear();
    // Preserve unsaved proposal internally ONLY for restoration after re-grant in the same scope.
    for (const [txId, prev] of attemptsByTx.entries()) {
      attemptsByTx.set(txId, {
        ...prev,
        status: 'forbidden',
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.forbidden',
        errorMessage: DRAFT_READONLY_NOTICE,
      });
    }
  }

  function applyScopeGuard(actual: ScopeSignature): boolean {
    if (!isScopeMatching(scope, actual)) {
      if (actual.orgId !== scope.orgId) {
        resetForScopeChange(actual);
      } else {
        scope = actual;
        scopeEpoch++;
        scopeChanged = true;
        historyVisible = false;
        canCreateDraft = false;
        linksByTx.clear();
      }
      return false;
    }
    return true;
  }

  function setActiveScope(nextScope: ScopeSignature): void {
    if (nextScope.orgId !== scope.orgId) {
      resetForScopeChange(nextScope);
      return;
    }
    scope = nextScope;
    scopeChanged = false;
  }

  async function refreshRow(
    txId: string,
    signal?: AbortSignal,
  ): Promise<BankDraftAttemptState> {
    const startEpoch = scopeEpoch;
    const reqScope = scope;
    try {
      const snap = await opts.client.refreshRowAndLink(txId, reqScope, signal);
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return {
          txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }
      if (snap === null) {
        linksByTx.delete(txId);
        const state: BankDraftAttemptState = {
          txId,
          orgId: scope.orgId,
          idempotencyKey: attemptsByTx.get(txId)?.idempotencyKey ?? '',
          expectedVersion: attemptsByTx.get(txId)?.expectedVersion ?? 0,
          status: 'not_found',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.bank.tx_not_found',
          errorMessage: DRAFT_NOT_FOUND_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
        attemptsByTx.set(txId, state);
        return state;
      }

      if (!applyScopeGuard(snap.access.scope)) {
        return {
          txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }

      scopeChanged = false;
      historyVisible = snap.access.canReadHistory;
      accessDenied = !snap.access.canReadHistory;
      canCreateDraft = snap.access.canCreateDraft && snap.access.canReadHistory;

      if (!snap.access.canReadHistory) {
        markAccessRevoked(true);
        return getAttempt(txId) ?? {
          txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.forbidden',
          errorMessage: DRAFT_READONLY_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }

      if (snap.draftLink && snap.draftLink.statementTxId === txId) {
        linksByTx.set(txId, snap.draftLink);
      } else {
        linksByTx.delete(txId);
      }

      const started = disconnectStartedAtByTx.get(txId);
      const recoveryMs = started !== undefined ? Math.max(0, nowMs() - started) : null;
      if (snap.draftLink && started !== undefined) {
        disconnectStartedAtByTx.delete(txId);
      }

      const prev = attemptsByTx.get(txId);
      const proposal = proposalsByTx.get(txId) ?? null;
      const verifiedLink = snap.draftLink && snap.draftLink.statementTxId === txId ? snap.draftLink : null;
      const conflict: HistoryConflictState | null =
        proposal && (proposal.category !== snap.row.category || (proposal.matchTarget && proposal.matchTarget !== (snap.row.matchTarget ?? '')) || (proposal.attemptedAmount && proposal.attemptedAmount.minor !== snap.row.amount.minor))
          ? {
              txId,
              bankAmountImmutable: snap.row.amount,
              serverVersion: snap.row.version,
              serverAuthor: snap.row.lastAuthor,
              serverCategory: snap.row.category,
              serverMatchTarget: snap.row.matchTarget ?? '',
              proposalCategory: proposal.category,
              proposalMatchTarget: proposal.matchTarget,
              proposalAttemptedAmount: proposal.attemptedAmount ?? null,
              periodClosed: snap.access.periodClosed || snap.row.periodClosed,
            }
          : null;

      const state: BankDraftAttemptState = {
        txId,
        orgId: scope.orgId,
        idempotencyKey: prev?.idempotencyKey ?? '',
        expectedVersion: snap.row.version,
        status: verifiedLink
          ? 'confirmed'
          : snap.access.periodClosed || snap.row.periodClosed
            ? 'period_closed'
            : conflict
              ? 'conflict'
              : !snap.access.canCreateDraft
                ? 'forbidden'
                : 'idle',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: verifiedLink,
        conflict,
        unsavedProposal: proposal,
        errorCode: snap.access.periodClosed || snap.row.periodClosed
          ? 'aifina.ledger.period_closed'
          : !snap.access.canCreateDraft
            ? 'aifina.auth.read_only'
            : null,
        errorMessage: snap.access.periodClosed || snap.row.periodClosed
          ? DRAFT_CLOSED_PERIOD_NOTICE
          : !snap.access.canCreateDraft
            ? DRAFT_READONLY_NOTICE
            : null,
        supportRef: null,
        recoveryMs,
      };
      attemptsByTx.set(txId, state);
      return state;
    } catch (err) {
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return getAttempt(txId) ?? {
          txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }
      if (isAuthError(err)) {
        markAccessRevoked(true);
        return getAttempt(txId) ?? {
          txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: 0,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: readCode(err) || 'aifina.auth.forbidden',
          errorMessage: DRAFT_READONLY_NOTICE,
          supportRef: readSupportRef(err),
          recoveryMs: null,
        };
      }
      const prev = attemptsByTx.get(txId);
      const code = readCode(err) || (isNetworkOrTransientError(err) ? 'aifina.infra.unavailable' : 'aifina.bank.error');
      const state: BankDraftAttemptState = {
        txId,
        orgId: scope.orgId,
        idempotencyKey: prev?.idempotencyKey ?? '',
        expectedVersion: prev?.expectedVersion ?? 0,
        status: isNetworkOrTransientError(err) ? 'unknown_outcome' : 'error',
        lastConfirmedVersion: prev?.lastConfirmedVersion ?? null,
        lastConfirmedAuthor: prev?.lastConfirmedAuthor ?? null,
        lastConfirmedCategory: prev?.lastConfirmedCategory ?? null,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: code,
        errorMessage: isNetworkOrTransientError(err)
          ? DRAFT_UNKNOWN_OUTCOME_NOTICE
          : err instanceof Error
            ? err.message
            : 'Ошибка перечитывания ссылки строки.',
        supportRef: readSupportRef(err),
        recoveryMs: null,
      };
      attemptsByTx.set(txId, state);
      return state;
    }
  }

  async function createDraft(
    row: HistoryMovementRow,
    optsCreate: { allowDraftCreation: boolean; expectedVersion: number; signal?: AbortSignal },
  ): Promise<BankDraftAttemptState> {
    returnFocusTxId = row.txId;
    if (!optsCreate.allowDraftCreation) {
      const existing = getLink(row.txId);
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: attemptsByTx.get(row.txId)?.idempotencyKey ?? '',
        expectedVersion: optsCreate.expectedVersion,
        status: existing ? 'confirmed' : 'forbidden',
        lastConfirmedVersion: row.version,
        lastConfirmedAuthor: row.lastAuthor,
        lastConfirmedCategory: row.category,
        draftLink: existing,
        conflict: null,
        unsavedProposal: getVisibleProposal(row.txId),
        errorCode: 'aifina.bank.draft_creation_disabled',
        errorMessage: DRAFT_ROLLBACK_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    const startEpoch = scopeEpoch;
    const reqScope = scope;

    // Step 1: Always re-read permissions, version, period lock, and existing B30 link BEFORE command.
    let snap: BankDraftRowSnapshot | null;
    try {
      snap = await opts.client.refreshRowAndLink(row.txId, reqScope, optsCreate.signal);
    } catch (err) {
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return getAttempt(row.txId) ?? {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: optsCreate.expectedVersion,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }
      if (isAuthError(err)) {
        markAccessRevoked(true);
        return {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: optsCreate.expectedVersion,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: readCode(err) || 'aifina.auth.forbidden',
          errorMessage: DRAFT_READONLY_NOTICE,
          supportRef: readSupportRef(err),
          recoveryMs: null,
        };
      }
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: attemptsByTx.get(row.txId)?.idempotencyKey ?? '',
        expectedVersion: optsCreate.expectedVersion,
        status: isNetworkOrTransientError(err) ? 'unknown_outcome' : 'error',
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: readCode(err) || 'aifina.infra.unavailable',
        errorMessage: DRAFT_UNKNOWN_OUTCOME_NOTICE,
        supportRef: readSupportRef(err),
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
      return getAttempt(row.txId) ?? {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: optsCreate.expectedVersion,
        status: 'forbidden',
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.scope_changed',
        errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
    }

    if (snap === null) {
      linksByTx.delete(row.txId);
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: optsCreate.expectedVersion,
        status: 'not_found',
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.bank.tx_not_found',
        errorMessage: DRAFT_NOT_FOUND_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    if (!applyScopeGuard(snap.access.scope)) {
      return {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: optsCreate.expectedVersion,
        status: 'forbidden',
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.scope_changed',
        errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
    }

    historyVisible = snap.access.canReadHistory;
    accessDenied = !snap.access.canReadHistory;
    canCreateDraft = snap.access.canCreateDraft && snap.access.canReadHistory;

    if (!snap.access.canReadHistory) {
      markAccessRevoked(true);
      return {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: optsCreate.expectedVersion,
        status: 'forbidden',
        lastConfirmedVersion: null,
        lastConfirmedAuthor: null,
        lastConfirmedCategory: null,
        draftLink: null,
        conflict: null,
        unsavedProposal: null,
        errorCode: 'aifina.auth.forbidden',
        errorMessage: DRAFT_READONLY_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
    }

    if (!snap.access.canCreateDraft) {
      if (snap.draftLink && snap.draftLink.statementTxId === row.txId) {
        linksByTx.set(row.txId, snap.draftLink);
      }
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: snap.row.version,
        status: 'forbidden',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: snap.draftLink && snap.draftLink.statementTxId === row.txId ? snap.draftLink : null,
        conflict: null,
        unsavedProposal: getVisibleProposal(row.txId),
        errorCode: 'aifina.auth.forbidden',
        errorMessage: DRAFT_READONLY_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    if (snap.access.periodClosed || snap.row.periodClosed) {
      const proposal = proposalsByTx.get(row.txId) ?? null;
      const conflict: HistoryConflictState | null =
        proposal
          ? {
              txId: row.txId,
              bankAmountImmutable: snap.row.amount,
              serverVersion: snap.row.version,
              serverAuthor: snap.row.lastAuthor,
              serverCategory: snap.row.category,
              serverMatchTarget: snap.row.matchTarget ?? '',
              proposalCategory: proposal.category,
              proposalMatchTarget: proposal.matchTarget,
              proposalAttemptedAmount: proposal.attemptedAmount ?? null,
              periodClosed: true,
            }
          : null;
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: snap.row.version,
        status: 'period_closed',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: snap.draftLink && snap.draftLink.statementTxId === row.txId ? snap.draftLink : null,
        conflict,
        unsavedProposal: proposal,
        errorCode: 'aifina.ledger.period_closed',
        errorMessage: DRAFT_CLOSED_PERIOD_NOTICE,
        supportRef: null,
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    // Conflict check: version changed on another device -> open both versions without overwriting.
    if (snap.row.version !== optsCreate.expectedVersion) {
      const proposal = proposalsByTx.get(row.txId) ?? {
        category: row.category,
        matchTarget: row.matchTarget ?? '',
        attemptedAmount: null,
      };
      const conflict: HistoryConflictState = {
        txId: row.txId,
        bankAmountImmutable: snap.row.amount,
        serverVersion: snap.row.version,
        serverAuthor: snap.row.lastAuthor,
        serverCategory: snap.row.category,
        serverMatchTarget: snap.row.matchTarget ?? '',
        proposalCategory: proposal.category,
        proposalMatchTarget: proposal.matchTarget,
        proposalAttemptedAmount: proposal.attemptedAmount ?? null,
        periodClosed: false,
      };
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: '',
        expectedVersion: snap.row.version,
        status: 'conflict',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: snap.draftLink && snap.draftLink.statementTxId === row.txId ? snap.draftLink : null,
        conflict,
        unsavedProposal: proposal,
        errorCode: 'aifina.bank.version_conflict',
        errorMessage: 'Версия статьи изменилась на другом устройстве. Сравните обе версии перед повтором.',
        supportRef: null,
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    // Reuse existing B30 link directly without issuing a duplicate categorize command.
    if (snap.draftLink && snap.draftLink.statementTxId === row.txId) {
      linksByTx.set(row.txId, snap.draftLink);
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey: attemptsByTx.get(row.txId)?.idempotencyKey ?? '',
        expectedVersion: snap.row.version,
        status: 'confirmed',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: snap.draftLink,
        conflict: null,
        unsavedProposal: null,
        errorCode: null,
        errorMessage: null,
        supportRef: null,
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }

    // Reuse idempotencyKey when retrying after unknown_outcome; otherwise allocate a new key.
    const prev = attemptsByTx.get(row.txId);
    const idempotencyKey =
      prev && prev.status === 'unknown_outcome' && prev.idempotencyKey
        ? prev.idempotencyKey
        : makeAttemptKey(row.txId, snap.row.version, ++seq);

    attemptsByTx.set(row.txId, {
      txId: row.txId,
      orgId: scope.orgId,
      idempotencyKey,
      expectedVersion: snap.row.version,
      status: 'creating',
      lastConfirmedVersion: snap.row.version,
      lastConfirmedAuthor: snap.row.lastAuthor,
      lastConfirmedCategory: snap.row.category,
      draftLink: null,
      conflict: null,
      unsavedProposal: proposalsByTx.get(row.txId) ?? null,
      errorCode: null,
      errorMessage: null,
      supportRef: null,
      recoveryMs: null,
    });

    try {
      const proposedAccountCode = proposalsByTx.get(row.txId)?.category?.trim() || undefined;
      const created = await opts.client.categorizeDraft(
        row.txId,
        idempotencyKey,
        optsCreate.signal,
        proposedAccountCode,
      );
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return getAttempt(row.txId) ?? {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: snap.row.version,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }
      const link: BankDraftLink = {
        draftId: created.aggregateId,
        statementTxId: created.draft.statementTxId,
        status: 'DRAFT',
        revision: 1,
        journalEntryId: null,
        accountCode: created.draft.accountCode,
        ...(created.draft.contractId ? { contractId: created.draft.contractId } : {}),
      };
      linksByTx.set(row.txId, link);
      const started = disconnectStartedAtByTx.get(row.txId);
      const recoveryMs = started !== undefined ? Math.max(0, nowMs() - started) : null;
      disconnectStartedAtByTx.delete(row.txId);
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey,
        expectedVersion: snap.row.version,
        status: 'confirmed',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: link,
        conflict: null,
        unsavedProposal: null,
        errorCode: null,
        errorMessage: null,
        supportRef: null,
        recoveryMs,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    } catch (err) {
      if (startEpoch !== scopeEpoch || reqScope.orgId !== scope.orgId) {
        return getAttempt(row.txId) ?? {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey: '',
          expectedVersion: snap.row.version,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: 'aifina.auth.scope_changed',
          errorMessage: DRAFT_SCOPE_CHANGED_NOTICE,
          supportRef: null,
          recoveryMs: null,
        };
      }
      if (isAuthError(err)) {
        markAccessRevoked(true);
        return {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: snap.row.version,
          status: 'forbidden',
          lastConfirmedVersion: null,
          lastConfirmedAuthor: null,
          lastConfirmedCategory: null,
          draftLink: null,
          conflict: null,
          unsavedProposal: null,
          errorCode: readCode(err) || 'aifina.auth.forbidden',
          errorMessage: DRAFT_READONLY_NOTICE,
          supportRef: readSupportRef(err),
          recoveryMs: null,
        };
      }
      const status = readStatus(err);
      const code = readCode(err);
      if (status === 409 || code === 'aifina.bank.ambiguous_draft_link') {
        const state: BankDraftAttemptState = {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: snap.row.version,
          status: 'conflict',
          lastConfirmedVersion: snap.row.version,
          lastConfirmedAuthor: snap.row.lastAuthor,
          lastConfirmedCategory: snap.row.category,
          draftLink: null,
          conflict: null,
          unsavedProposal: proposalsByTx.get(row.txId) ?? null,
          errorCode: code || 'aifina.bank.ambiguous_draft_link',
          errorMessage:
            code === 'aifina.bank.ambiguous_draft_link'
              ? DRAFT_AMBIGUOUS_LINK_NOTICE
              : 'Конфликт при создании черновика (409). Перечитайте ссылки строки.',
          supportRef: readSupportRef(err),
          recoveryMs: null,
        };
        attemptsByTx.set(row.txId, state);
        return state;
      }
      if (isNetworkOrTransientError(err)) {
        if (!disconnectStartedAtByTx.has(row.txId)) {
          disconnectStartedAtByTx.set(row.txId, nowMs());
        }
        const state: BankDraftAttemptState = {
          txId: row.txId,
          orgId: scope.orgId,
          idempotencyKey,
          expectedVersion: snap.row.version,
          status: 'unknown_outcome',
          lastConfirmedVersion: snap.row.version,
          lastConfirmedAuthor: snap.row.lastAuthor,
          lastConfirmedCategory: snap.row.category,
          draftLink: null,
          conflict: null,
          unsavedProposal: proposalsByTx.get(row.txId) ?? null,
          errorCode: code || 'aifina.infra.unavailable',
          errorMessage: DRAFT_UNKNOWN_OUTCOME_NOTICE,
          supportRef: readSupportRef(err),
          recoveryMs: null,
        };
        attemptsByTx.set(row.txId, state);
        return state;
      }
      const state: BankDraftAttemptState = {
        txId: row.txId,
        orgId: scope.orgId,
        idempotencyKey,
        expectedVersion: snap.row.version,
        status: 'error',
        lastConfirmedVersion: snap.row.version,
        lastConfirmedAuthor: snap.row.lastAuthor,
        lastConfirmedCategory: snap.row.category,
        draftLink: null,
        conflict: null,
        unsavedProposal: proposalsByTx.get(row.txId) ?? null,
        errorCode: code || 'aifina.bank.error',
        errorMessage: err instanceof Error ? err.message : 'Не удалось создать черновик.',
        supportRef: readSupportRef(err),
        recoveryMs: null,
      };
      attemptsByTx.set(row.txId, state);
      return state;
    }
  }

  return {
    getScope,
    setActiveScope,
    isScopeChanged,
    isAccessDenied,
    canReadHistory,
    canCreate,
    getReturnFocusTxId,
    setReturnFocusTxId,
    getLink,
    getAttempt,
    getVisibleProposal,
    setUnsavedProposal,
    resetForScopeChange,
    markAccessRevoked,
    refreshRow,
    createDraft,
  };
}
