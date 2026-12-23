// Supplier matching, duplicate-conflict parsing, and resumable registration
// state for F02b, aligned with F02a (`POST /api/v1/org/parties`).
import {
  type SupplierMatchCandidate,
  type SupplierMatchResult,
} from '../shell/personaTransport';
import {HttpProblem} from '../transport/http';

const STORAGE_PREFIX = 'aifina:pending-supplier:';
const SAFE_PARTY_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;

export type SupplierPickerStatus =
  | 'idle'
  | 'matching'
  | 'registering'
  | 'uncertain'
  | 'duplicate_candidate'
  | 'duplicate_detected'
  | 'legacy_fallback'
  | 'auth_denied'
  | 'failed';

export interface SupplierPickerState {
  readonly status: SupplierPickerStatus;
  readonly attemptKey: string;
  readonly searchName: string;
  readonly dedupFingerprint: string;
  readonly confirmCreate: boolean;
  readonly reconcileCheckedMissing: boolean;
  readonly candidates: readonly SupplierMatchCandidate[];
  readonly supportRef: string;
  readonly errorMessage: string;
  readonly note: string;
  readonly reconciling: boolean;
}

interface StoredSupplierAttempt {
  readonly orgId: string;
  readonly attemptKey: string;
  readonly searchName: string;
  readonly dedupFingerprint: string;
  readonly confirmCreate: boolean;
  readonly state: 'pending' | 'uncertain';
}

function storageKey(orgId: string): string {
  return `${STORAGE_PREFIX}${orgId || 'default'}`;
}

export function createEmptySupplierPickerState(searchName = ''): SupplierPickerState {
  return {
    status: 'idle',
    attemptKey: '',
    searchName,
    dedupFingerprint: '',
    confirmCreate: false,
    reconcileCheckedMissing: false,
    candidates: [],
    supportRef: '',
    errorMessage: '',
    note: '',
    reconciling: false,
  };
}

export function isSupplierBusy(state: SupplierPickerState): boolean {
  return state.status === 'matching' || state.status === 'registering' || state.reconciling;
}

export function hasPendingOrUncertainSupplier(state: SupplierPickerState): boolean {
  return state.status === 'registering' || state.status === 'uncertain';
}

export function makeSupplierAttemptKey(): string {
  const raw = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID().replaceAll('-', '')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 16)}`;
  return `idem_pty_${raw}`.slice(0, 128);
}

export function isValidPartyId(partyId: unknown): partyId is string {
  return typeof partyId === 'string' && SAFE_PARTY_ID_RE.test(partyId);
}

export function isSupplierDuplicateDetected(error: unknown): boolean {
  return error instanceof HttpProblem
    && error.status === 409
    && error.code === 'aifina.party.duplicate_detected';
}

export function isSupplierDuplicateCandidate(error: unknown): boolean {
  return error instanceof HttpProblem
    && error.status === 409
    && error.code === 'aifina.party.duplicate_candidate';
}

/**
 * Only non-retryable 400/403/409/422 HttpProblems prove the party write was rejected before commit.
 * Network drops, timeouts, 5xx, 401, and malformed payloads are uncertain and must be reconciled.
 */
export function isDefinitiveSupplierRejection(error: unknown): boolean {
  if (!(error instanceof HttpProblem)) return false;
  if (error.retryable) return false;
  return error.status === 400 || error.status === 403 || error.status === 409 || error.status === 422;
}

export function parseSupplierCandidatesFromProblem(error: unknown): SupplierMatchCandidate[] {
  if (!(error instanceof HttpProblem)) return [];
  const out: SupplierMatchCandidate[] = [];
  for (const v of error.violations) {
    const raw = v.message.trim();
    const parts = raw.split(' · ');
    const partyId = (parts[0] ?? '').trim();
    if (!isValidPartyId(partyId)) continue;
    const name = parts.length > 1 ? parts.slice(1).join(' · ').trim() : partyId;
    out.push({
      partyId,
      name: name || partyId,
      matchReason: v.code,
    });
  }
  return out;
}

export function normalizeMatchCandidates(result: SupplierMatchResult): SupplierMatchCandidate[] {
  const out: SupplierMatchCandidate[] = [];
  const seen = new Set<string>();
  for (const c of result.matches) {
    if (!isValidPartyId(c.partyId) || seen.has(c.partyId)) continue;
    seen.add(c.partyId);
    out.push({
      partyId: c.partyId,
      name: c.name.trim() || c.partyId,
      ...(c.kind !== undefined ? {kind: c.kind} : {}),
      ...(c.dedupFingerprint !== undefined ? {dedupFingerprint: c.dedupFingerprint} : {}),
      ...(c.matchReason !== undefined ? {matchReason: c.matchReason} : {}),
    });
  }
  return out;
}

export function loadStoredSupplierAttempt(
  orgId: string,
  storage: Storage | undefined = globalThis.sessionStorage,
): SupplierPickerState | null {
  try {
    const raw = storage?.getItem(storageKey(orgId));
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return null;
    const r = parsed as Record<string, unknown>;
    if (
      typeof r['orgId'] !== 'string' || (orgId && r['orgId'] !== orgId)
      || typeof r['attemptKey'] !== 'string' || r['attemptKey'].length < 16
      || typeof r['searchName'] !== 'string' || !r['searchName'].trim()
      || typeof r['dedupFingerprint'] !== 'string'
    ) {
      return null;
    }
    return {
      status: 'uncertain',
      attemptKey: r['attemptKey'],
      searchName: r['searchName'],
      dedupFingerprint: r['dedupFingerprint'],
      confirmCreate: r['confirmCreate'] === true,
      reconcileCheckedMissing: false,
      candidates: [],
      supportRef: '',
      errorMessage: '',
      note: 'Вкладка была восстановлена. Сверьте попытку регистрации поставщика перед повтором.',
      reconciling: false,
    };
  } catch {
    return null;
  }
}

export function saveStoredSupplierAttempt(
  orgId: string,
  state: SupplierPickerState,
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  try {
    if (!hasPendingOrUncertainSupplier(state) || !state.attemptKey) {
      storage?.removeItem(storageKey(orgId));
      return;
    }
    const row: StoredSupplierAttempt = {
      orgId,
      attemptKey: state.attemptKey,
      searchName: state.searchName,
      dedupFingerprint: state.dedupFingerprint,
      confirmCreate: state.confirmCreate,
      state: state.status === 'registering' ? 'pending' : 'uncertain',
    };
    storage?.setItem(storageKey(orgId), JSON.stringify(row));
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function clearStoredSupplierAttempt(
  orgId: string,
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  try {
    storage?.removeItem(storageKey(orgId));
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function clearAllStoredSupplierAttempts(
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
