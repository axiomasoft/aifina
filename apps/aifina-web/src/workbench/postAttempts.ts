// Lightweight client-side tracking for primary document posting attempts.
// Persists ONLY attempt identity (never document body, amounts, lines, or tokens).
import {HttpProblem} from '../transport/http';
import type {Ack, Draft, JournalEntryRef, JournalReadStatus} from '../shell/personaTransport';

export const CMD_RECEIPT_RE = /^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;
const STORAGE_PREFIX = 'aifina:pending-posts:';

export type PostAttemptState = 'pending' | 'uncertain' | 'posted';

export interface PostAttempt {
  readonly docId: string;
  readonly orgId: string;
  readonly actorId?: string | undefined;
  readonly revision: number;
  readonly idempotencyKey: string;
  readonly cmdId: string;
  readonly state: PostAttemptState;
  readonly cmdReceiptId: string;
  readonly journalEntryId: string | null;
  readonly reason: string;
  readonly requestId: string;
  readonly journalReadStatus?: JournalReadStatus;
  readonly journalEntries?: readonly JournalEntryRef[];
  readonly journalPostingGroupId?: string;
  readonly journalRequestId?: string;
  readonly journalReason?: string;
}

interface StoredAttempt {
  readonly docId: string;
  readonly orgId: string;
  readonly actorId?: string;
  readonly revision: number;
  readonly idempotencyKey: string;
  readonly cmdId: string;
  readonly state: 'pending' | 'uncertain';
  readonly cmdReceiptId: string;
}

function storageKey(orgId: string): string {
  return `${STORAGE_PREFIX}${orgId || 'default'}`;
}

export function isValidPostReceipt(draft: Draft, ack: unknown): ack is Ack {
  if (!ack || typeof ack !== 'object') return false;
  const r = ack as Record<string, unknown>;
  if (r['foreignReceipt'] === true) return false;
  if (r['aggregateId'] !== draft.id) return false;
  if (typeof r['cmdReceiptId'] !== 'string' || !CMD_RECEIPT_RE.test(r['cmdReceiptId'])) return false;
  if ('orgId' in r && r['orgId'] !== undefined && r['orgId'] !== draft.orgId) return false;
  if ('revision' in r && r['revision'] !== undefined && r['revision'] !== draft.revision) return false;
  return true;
}

const DEFINITIVE_CONFLICT_CODES = new Set([
  'aifina.ledger.draft_revision_conflict',
  'aifina.ledger.missing_posting_group',
  'aifina.docs.revision_conflict',
]);

/**
 * Only a non-retryable 400/403/422/426 or an explicit semantic revision/precondition 409
 * proves the command was rejected before commit. Idempotency conflicts, placement fencing,
 * generic 409, network drops, timeouts, 5xx, 401, and malformed bodies remain uncertain.
 */
export function isDefinitivePostRejection(error: unknown): boolean {
  if (!(error instanceof HttpProblem)) return false;
  if (error.retryable) return false;
  if (error.status === 400 || error.status === 403 || error.status === 422 || error.status === 426) return true;
  if (error.status === 409) return DEFINITIVE_CONFLICT_CODES.has(error.code);
  return false;
}

export function loadStoredAttempts(
  orgId: string,
  storage: Storage | undefined = globalThis.sessionStorage,
  actorId?: string | undefined,
): Record<string, PostAttempt> {
  try {
    const raw = storage?.getItem(storageKey(orgId));
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return {};
    const expectedActor = (actorId ?? '').trim();
    const out: Record<string, PostAttempt> = {};
    for (const item of parsed) {
      if (!item || typeof item !== 'object') continue;
      const r = item as Record<string, unknown>;
      if (
        typeof r['docId'] !== 'string' || !r['docId']
        || typeof r['orgId'] !== 'string' || (orgId && r['orgId'] !== orgId)
        || typeof r['revision'] !== 'number' || !Number.isSafeInteger(r['revision']) || r['revision'] < 0
        || typeof r['idempotencyKey'] !== 'string' || !r['idempotencyKey']
        || typeof r['cmdId'] !== 'string'
      ) {
        continue;
      }
      const storedActor = typeof r['actorId'] === 'string' ? r['actorId'].trim() : '';
      if (expectedActor && storedActor && storedActor !== expectedActor) {
        continue;
      }
      if (!expectedActor && storedActor) {
        continue;
      }
      // After a reload, any previously pending attempt must be reconciled before allowing retry.
      out[r['docId']] = {
        docId: r['docId'],
        orgId: r['orgId'],
        ...(storedActor ? {actorId: storedActor} : {}),
        revision: r['revision'],
        idempotencyKey: r['idempotencyKey'],
        cmdId: r['cmdId'],
        state: 'uncertain',
        cmdReceiptId: typeof r['cmdReceiptId'] === 'string' && CMD_RECEIPT_RE.test(r['cmdReceiptId'])
          ? r['cmdReceiptId']
          : '',
        journalEntryId: null,
        reason: 'Вкладка была восстановлена. Сверьте исход операции перед повтором.',
        requestId: '',
      };
    }
    return out;
  } catch {
    return {};
  }
}

export function saveStoredAttempts(
  orgId: string,
  attempts: Record<string, PostAttempt>,
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  try {
    const rows: StoredAttempt[] = Object.values(attempts)
      .filter((a): a is PostAttempt & {state: 'pending' | 'uncertain'} => a.state === 'pending' || a.state === 'uncertain')
      .map(a => {
        const actor = a.actorId?.trim();
        return {
          docId: a.docId,
          orgId: a.orgId,
          ...(actor ? {actorId: actor} : {}),
          revision: a.revision,
          idempotencyKey: a.idempotencyKey,
          cmdId: a.cmdId,
          state: a.state,
          cmdReceiptId: a.cmdReceiptId,
        };
      });
    if (rows.length === 0) {
      storage?.removeItem(storageKey(orgId));
    } else {
      storage?.setItem(storageKey(orgId), JSON.stringify(rows));
    }
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function clearAllStoredAttempts(
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  try {
    if (!storage) return;
    const keys: string[] = [];
    for (let i = 0; i < storage.length; i++) {
      const k = storage.key(i);
      if (k && k.startsWith(STORAGE_PREFIX)) keys.push(k);
    }
    for (const k of keys) storage.removeItem(k);
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function attemptStatusText(attempt: PostAttempt): string {
  if (attempt.state === 'pending') return 'Проверяем проведение';
  if (attempt.state === 'uncertain') {
    return attempt.reason ? `Исход уточняется · ${attempt.reason}` : 'Исход уточняется';
  }
  if (attempt.journalReadStatus === 'forbidden') return 'Принято · нет доступа к журналу';
  if (attempt.journalReadStatus === 'unavailable') return 'Принято · журнал недоступен (квитанция сохранена)';
  if (attempt.journalReadStatus === 'not_found') return 'Принято · проводки обновляются';
  if (attempt.journalReadStatus === 'found') return 'Принято';
  return attempt.journalEntryId ? 'Принято' : 'Принято · проводки обновляются';
}
