import { computed, ref, shallowRef } from 'vue';
import {
  TAX_MSG_EMPTY_HISTORY_UNCERTAIN,
  TAX_MSG_FORBIDDEN,
  TAX_MSG_HISTORY_SIDE_EFFECT,
  TAX_MSG_INCOMPLETE_TAIL,
  TAX_MSG_OLD_CLIENT,
  TAX_MSG_ORG_MISMATCH,
  TAX_MSG_RECEIPTS_READ_ONLY,
  TAX_MSG_SELECTOR_REQUIRED,
  TaxFilingProblem,
  isClientReadAllowed,
  type TaxOutboxRow,
  type TaxPreviousReceiptPointer,
  type TaxReceiptHistoryItem,
  type TaxReturnFilingPort,
  type TaxReturnScope,
} from './taxReturnTypes';

export type TaxHistoryStatus =
  | 'idle'
  | 'loading'
  | 'ok'
  | 'empty'
  | 'not_found'
  | 'conflict'
  | 'forbidden'
  | 'incompatible'
  | 'error';

export type TaxReturnReceiptsState = ReturnType<typeof createTaxReturnReceiptsState>;

/**
 * Shell-scoped read-only state for `GET /api/v1/tax/returns/history` (`ru.tks.history`)
 * and keyset-paginated `ru.tks.outbox.page` (`J30b`).
 *
 * Strictly read-only: never triggers outbound dispatch, never requires re-signing,
 * rejects responses with `outboundTriggered=true` or `signingRequired=true`,
 * preserves uncertainty on empty/404 lookups, keeps R1/R2/R3 isolated,
 * and flags incomplete/stuck cursors instead of dropping the tail (Z180).
 */
export function createTaxReturnReceiptsState(opts: {
  port: TaxReturnFilingPort;
  getScope: () => TaxReturnScope;
  onSyncRoute?: (mode: 'push' | 'replace') => void;
}) {
  const queryAttemptKey = ref('');
  const querySubmissionId = ref('');
  const queryReturnId = ref('');

  const historyStatus = ref<TaxHistoryStatus>('idle');
  const historyItems = shallowRef<readonly TaxReceiptHistoryItem[]>([]);
  const historyCheckedAtMs = ref<number | null>(null);
  const historyError = ref('');
  const historyErrorCode = ref('');
  const historyNotice = ref('');
  const previousReceipt = shallowRef<TaxPreviousReceiptPointer | null>(null);

  const outboxRows = shallowRef<readonly TaxOutboxRow[]>([]);
  const outboxNextCursor = ref<string | null>(null);
  const outboxHasMore = ref(false);
  const outboxTailIncomplete = ref(false);
  const outboxError = ref('');
  const outboxErrorCode = ref('');
  const outboxLoading = ref(false);
  const outboxLoadedOnce = ref(false);

  let reqEpoch = 0;
  let activeAbort: AbortController | null = null;
  const outboxById = new Map<string, TaxOutboxRow>();

  const outboxUniqueCount = computed(() => outboxRows.value.length);

  function cancelActive(): AbortSignal {
    activeAbort?.abort();
    activeAbort = new AbortController();
    return activeAbort.signal;
  }

  function clearAll(preservePointer = false): void {
    reqEpoch++;
    activeAbort?.abort();
    activeAbort = null;
    historyItems.value = [];
    historyCheckedAtMs.value = null;
    historyError.value = '';
    historyErrorCode.value = '';
    historyNotice.value = '';
    historyStatus.value = 'idle';
    outboxById.clear();
    outboxRows.value = [];
    outboxNextCursor.value = null;
    outboxHasMore.value = false;
    outboxTailIncomplete.value = false;
    outboxError.value = '';
    outboxErrorCode.value = '';
    outboxLoading.value = false;
    outboxLoadedOnce.value = false;
    if (!preservePointer) {
      previousReceipt.value = null;
      queryAttemptKey.value = '';
      querySubmissionId.value = '';
      queryReturnId.value = '';
    }
  }

  function setQuery(next: { attemptKey?: string; submissionId?: string; returnId?: string }): void {
    if (next.attemptKey !== undefined) queryAttemptKey.value = next.attemptKey;
    if (next.submissionId !== undefined) querySubmissionId.value = next.submissionId;
    if (next.returnId !== undefined) queryReturnId.value = next.returnId;
  }

  function rememberPreviousReceipt(item: TaxReceiptHistoryItem): void {
    previousReceipt.value = {
      attemptKey: item.attemptKey,
      submissionId: item.submissionId,
      returnId: item.returnId,
    };
  }

  function clearPreviousReceipt(): void {
    previousReceipt.value = null;
  }

  async function lookupHistory(input?: {
    attemptKey?: string;
    submissionId?: string;
    returnId?: string;
    preserveUncertainty?: boolean;
  }): Promise<boolean> {
    const scope = opts.getScope();
    if (!scope.canRead || scope.sessionExpired) {
      clearAll(true);
      historyStatus.value = 'forbidden';
      historyErrorCode.value = 'aifina.authz.access_denied';
      historyError.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    if (!isClientReadAllowed(scope.clientVersion || '1.0')) {
      historyStatus.value = 'incompatible';
      historyErrorCode.value = 'aifina.contract.incompatible_version';
      historyError.value = TAX_MSG_OLD_CLIENT;
      return false;
    }
    if (!opts.port.lookupHistory) {
      historyStatus.value = 'error';
      historyErrorCode.value = 'aifina.client.unsupported_port';
      historyError.value = 'Адаптер истории квитанций недоступен.';
      return false;
    }

    const attemptKey = (input?.attemptKey ?? queryAttemptKey.value).trim();
    const submissionId = (input?.submissionId ?? querySubmissionId.value).trim();
    const returnId = (input?.returnId ?? queryReturnId.value).trim();
    if (!attemptKey && !submissionId && !returnId) {
      historyStatus.value = 'error';
      historyErrorCode.value = 'aifina.validation.invalid_payload';
      historyError.value = TAX_MSG_SELECTOR_REQUIRED;
      return false;
    }
    queryAttemptKey.value = attemptKey;
    querySubmissionId.value = submissionId;
    queryReturnId.value = returnId;

    const callEpoch = ++reqEpoch;
    const signal = cancelActive();
    historyStatus.value = 'loading';
    historyError.value = '';
    historyErrorCode.value = '';
    historyNotice.value = '';
    try {
      const res = await opts.port.lookupHistory(
        {
          scope: { ...scope },
          ...(attemptKey ? { attemptKey } : {}),
          ...(submissionId ? { submissionId } : {}),
          ...(returnId ? { returnId } : {}),
        },
        signal,
      );
      if (signal.aborted || callEpoch !== reqEpoch) return false;
      if (res.outboundTriggered || res.signingRequired) {
        historyItems.value = [];
        historyStatus.value = 'error';
        historyErrorCode.value = 'aifina.tks.read_side_effect';
        historyError.value = TAX_MSG_HISTORY_SIDE_EFFECT;
        return false;
      }
      historyCheckedAtMs.value = res.checkedAtMs;
      historyItems.value = res.items;
      if (res.items.length === 0) {
        historyStatus.value = input?.preserveUncertainty ? 'not_found' : 'empty';
        historyNotice.value = TAX_MSG_EMPTY_HISTORY_UNCERTAIN;
      } else {
        const hasConflict = res.items.some(
          (item) =>
            item.evidenceStatus === 'CONFLICT_HOLD' ||
            item.discrepancyCount > 0 ||
            item.discrepancies.length > 0,
        );
        historyStatus.value = hasConflict ? 'conflict' : 'ok';
        historyNotice.value = TAX_MSG_RECEIPTS_READ_ONLY;
      }
      opts.onSyncRoute?.('replace');
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== reqEpoch) return false;
      if (err instanceof TaxFilingProblem) {
        if (err.code === 'aifina.authz.org_mismatch') {
          clearAll(false);
          historyStatus.value = 'forbidden';
          historyErrorCode.value = err.code;
          historyError.value = err.message || TAX_MSG_ORG_MISMATCH;
          return false;
        }
        if (err.status === 401 || err.status === 403 || err.code.startsWith('aifina.authz.')) {
          clearAll(true);
          historyStatus.value = 'forbidden';
          historyErrorCode.value = err.code;
          historyError.value = err.message || TAX_MSG_FORBIDDEN;
          return false;
        }
        if (err.status === 404) {
          historyItems.value = [];
          historyStatus.value = 'not_found';
          historyErrorCode.value = err.code;
          historyNotice.value = TAX_MSG_EMPTY_HISTORY_UNCERTAIN;
          return false;
        }
        if (err.status === 409) {
          historyItems.value = [];
          historyStatus.value = 'conflict';
          historyErrorCode.value = err.code;
          historyError.value = err.message;
          return false;
        }
        historyStatus.value = 'error';
        historyErrorCode.value = err.code;
        historyError.value = err.message;
        return false;
      }
      historyStatus.value = 'error';
      historyErrorCode.value = 'aifina.transport.network_error';
      historyError.value = 'Не удалось выполнить поиск квитанций. Исход остаётся неопределённым.';
      return false;
    }
  }

  async function loadOutboxPage(input?: {
    afterId?: string;
    limit?: number;
    reset?: boolean;
  }): Promise<boolean> {
    const scope = opts.getScope();
    if (!scope.canRead || scope.sessionExpired) {
      clearAll(true);
      outboxErrorCode.value = 'aifina.authz.access_denied';
      outboxError.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    if (!opts.port.loadOutboxPage) {
      outboxErrorCode.value = 'aifina.client.unsupported_port';
      outboxError.value = 'Адаптер постраничного чтения исходящих недоступен.';
      return false;
    }

    const reset = Boolean(input?.reset);
    const prevCursor = reset ? '' : (input?.afterId ?? outboxNextCursor.value ?? '').trim();
    const limit = input?.limit ?? 100;
    const callEpoch = ++reqEpoch;
    const signal = cancelActive();
    outboxLoading.value = true;
    outboxError.value = '';
    outboxErrorCode.value = '';
    if (reset) {
      outboxById.clear();
      outboxRows.value = [];
      outboxNextCursor.value = null;
      outboxHasMore.value = false;
      outboxTailIncomplete.value = false;
    }
    try {
      const page = await opts.port.loadOutboxPage(
        {
          scope: { ...scope },
          ...(prevCursor ? { afterId: prevCursor } : {}),
          limit,
        },
        signal,
      );
      if (signal.aborted || callEpoch !== reqEpoch) return false;
      outboxLoadedOnce.value = true;
      for (const row of page.items) {
        // Merge by unique id so an in-between status change on row 1 updates in place (Z180).
        outboxById.set(row.id, row);
      }
      outboxRows.value = Array.from(outboxById.values());

      const stuckCursor =
        page.hasMore && (!page.nextCursor || (prevCursor.length > 0 && page.nextCursor === prevCursor));
      const incompleteFlag = !page.complete && !page.hasMore;
      const truncatedAnomaly = page.hasMore && page.items.length === 0;
      if (stuckCursor || incompleteFlag || truncatedAnomaly) {
        outboxTailIncomplete.value = true;
        outboxHasMore.value = true;
        outboxErrorCode.value = 'aifina.tks.incomplete_page';
        outboxError.value = TAX_MSG_INCOMPLETE_TAIL;
        return false;
      }

      outboxTailIncomplete.value = false;
      outboxHasMore.value = page.hasMore;
      outboxNextCursor.value = page.hasMore ? page.nextCursor : null;
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== reqEpoch) return false;
      if (err instanceof TaxFilingProblem) {
        if (err.status === 401 || err.status === 403 || err.code.startsWith('aifina.authz.')) {
          clearAll(true);
          outboxErrorCode.value = err.code;
          outboxError.value = err.message || TAX_MSG_FORBIDDEN;
          return false;
        }
        outboxTailIncomplete.value = true;
        outboxErrorCode.value = err.code;
        outboxError.value = err.message || TAX_MSG_INCOMPLETE_TAIL;
        return false;
      }
      outboxTailIncomplete.value = true;
      outboxErrorCode.value = 'aifina.tks.incomplete_page';
      outboxError.value = TAX_MSG_INCOMPLETE_TAIL;
      return false;
    } finally {
      if (callEpoch === reqEpoch) outboxLoading.value = false;
    }
  }

  return {
    queryAttemptKey,
    querySubmissionId,
    queryReturnId,
    historyStatus,
    historyItems,
    historyCheckedAtMs,
    historyError,
    historyErrorCode,
    historyNotice,
    previousReceipt,
    outboxRows,
    outboxUniqueCount,
    outboxNextCursor,
    outboxHasMore,
    outboxTailIncomplete,
    outboxError,
    outboxErrorCode,
    outboxLoading,
    outboxLoadedOnce,
    setQuery,
    rememberPreviousReceipt,
    clearPreviousReceipt,
    lookupHistory,
    loadOutboxPage,
    clearAll,
  };
}
