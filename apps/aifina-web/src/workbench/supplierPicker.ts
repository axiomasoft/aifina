// Supplier matching, duplicate-conflict parsing, and resumable registration
// state for F02b, aligned with F02a (`POST /api/v1/org/parties`).
// Web Storage (`sessionStorage`) stores ONLY non-PII attempt metadata:
// `{ orgId, ownerKey, attemptKey, confirmCreate, state }` — NEVER `searchName`,
// `dedupFingerprint`, amounts, document bodies, or tokens.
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
  readonly hasUnresolvedWrite: boolean;
  readonly attemptPayloadKnown: boolean;
  readonly legacyBlocked: boolean;
  readonly reconcileCheckedMissing: boolean;
  readonly candidates: readonly SupplierMatchCandidate[];
  readonly unappliedCreated: SupplierMatchCandidate | null;
  readonly lastReceiptId: string;
  readonly lastIdempotencyReplayed: boolean;
  readonly supportRef: string;
  readonly errorMessage: string;
  readonly note: string;
  readonly reconciling: boolean;
}

interface StoredSupplierAttempt {
  readonly orgId: string;
  readonly ownerKey: string;
  readonly attemptKey: string;
  readonly confirmCreate: boolean;
  readonly state: 'pending' | 'uncertain';
}

interface InMemorySupplierPayload {
  readonly orgId: string;
  readonly ownerKey: string;
  readonly attemptKey: string;
  readonly searchName: string;
  readonly dedupFingerprint: string;
  readonly confirmCreate: boolean;
}

const inMemoryPayloads = new Map<string, InMemorySupplierPayload>();
let ephemeralSessionScope = makeEphemeralScope();
let globalListenersInstalled = false;

function makeEphemeralScope(): string {
  const raw = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID().replaceAll('-', '').slice(0, 16)
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
  return `ses_${raw}`;
}

function resolveOwnerKey(ownerKey?: string): string {
  const trimmed = (ownerKey ?? '').trim();
  return trimmed || ephemeralSessionScope;
}

function storageKey(orgId: string, ownerKey?: string): string {
  const safeOrg = orgId || 'default';
  const safeOwner = resolveOwnerKey(ownerKey);
  return `${STORAGE_PREFIX}${safeOrg}:${safeOwner}`;
}

function handleGlobalSessionClose(): void {
  clearAllStoredSupplierAttempts();
}

function handleGlobalScopeChanged(event: Event): void {
  const nextOrg = (event as CustomEvent<{orgId?: string}> | undefined)?.detail?.orgId?.trim() ?? '';
  if (!nextOrg) {
    clearAllStoredSupplierAttempts();
    return;
  }
  const keepPrefix = `${STORAGE_PREFIX}${nextOrg}:`;
  for (const key of [...inMemoryPayloads.keys()]) {
    if (!key.startsWith(keepPrefix)) {
      inMemoryPayloads.delete(key);
    }
  }
  try {
    const storage = globalThis.sessionStorage;
    if (!storage) return;
    const toRemove: string[] = [];
    for (let i = 0; i < storage.length; i++) {
      const k = storage.key(i);
      if (k && k.startsWith(STORAGE_PREFIX) && !k.startsWith(keepPrefix)) {
        toRemove.push(k);
      }
    }
    for (const k of toRemove) storage.removeItem(k);
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

function ensureGlobalSessionListeners(): void {
  if (globalListenersInstalled || typeof window === 'undefined') return;
  globalListenersInstalled = true;
  window.addEventListener('aifina:session-expired', handleGlobalSessionClose);
  window.addEventListener('aifina:logout', handleGlobalSessionClose);
  window.addEventListener('aifina:scope-changed', handleGlobalScopeChanged);
}

ensureGlobalSessionListeners();

export function createEmptySupplierPickerState(searchName = ''): SupplierPickerState {
  return {
    status: 'idle',
    attemptKey: '',
    searchName,
    dedupFingerprint: '',
    confirmCreate: false,
    hasUnresolvedWrite: false,
    attemptPayloadKnown: true,
    legacyBlocked: false,
    reconcileCheckedMissing: false,
    candidates: [],
    unappliedCreated: null,
    lastReceiptId: '',
    lastIdempotencyReplayed: false,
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
  return state.status === 'registering'
    || state.status === 'uncertain'
    || Boolean(state.attemptKey && state.hasUnresolvedWrite);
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
  ownerKey?: string,
): SupplierPickerState | null {
  try {
    const effectiveOwner = resolveOwnerKey(ownerKey);
    const key = storageKey(orgId, effectiveOwner);
    const raw = storage?.getItem(key);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return null;
    const r = parsed as Record<string, unknown>;
    if (
      typeof r['orgId'] !== 'string' || (orgId && r['orgId'] !== orgId)
      || typeof r['ownerKey'] !== 'string' || r['ownerKey'] !== effectiveOwner
      || typeof r['attemptKey'] !== 'string' || r['attemptKey'].length < 16
    ) {
      return null;
    }
    const attemptKey = r['attemptKey'];
    const mem = inMemoryPayloads.get(key);
    const payloadMatches = Boolean(
      mem
      && mem.orgId === orgId
      && mem.ownerKey === effectiveOwner
      && mem.attemptKey === attemptKey,
    );
    const searchName = payloadMatches ? mem!.searchName : '';
    const dedupFingerprint = payloadMatches ? mem!.dedupFingerprint : '';
    return {
      status: 'uncertain',
      attemptKey,
      searchName,
      dedupFingerprint,
      confirmCreate: r['confirmCreate'] === true,
      hasUnresolvedWrite: true,
      attemptPayloadKnown: payloadMatches && Boolean(searchName.trim() || dedupFingerprint.trim()),
      legacyBlocked: false,
      reconcileCheckedMissing: false,
      candidates: [],
      unappliedCreated: null,
      lastReceiptId: '',
      lastIdempotencyReplayed: false,
      supportRef: '',
      errorMessage: '',
      note: payloadMatches
        ? 'Вкладка была восстановлена. Сверьте попытку регистрации поставщика перед повтором.'
        : 'Обнаружена незавершённая попытка регистрации. Введите название или ИНН для сверки перед новым действием.',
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
  ownerKey?: string,
): void {
  try {
    const effectiveOwner = resolveOwnerKey(ownerKey);
    const key = storageKey(orgId, effectiveOwner);
    if (!hasPendingOrUncertainSupplier(state) || !state.attemptKey) {
      storage?.removeItem(key);
      inMemoryPayloads.delete(key);
      return;
    }
    const row: StoredSupplierAttempt = {
      orgId,
      ownerKey: effectiveOwner,
      attemptKey: state.attemptKey,
      confirmCreate: state.confirmCreate,
      state: state.status === 'registering' ? 'pending' : 'uncertain',
    };
    storage?.setItem(key, JSON.stringify(row));
    if (state.attemptPayloadKnown && (state.searchName.trim() || state.dedupFingerprint.trim())) {
      inMemoryPayloads.set(key, {
        orgId,
        ownerKey: effectiveOwner,
        attemptKey: state.attemptKey,
        searchName: state.searchName,
        dedupFingerprint: state.dedupFingerprint,
        confirmCreate: state.confirmCreate,
      });
    } else if (!inMemoryPayloads.has(key)) {
      inMemoryPayloads.delete(key);
    }
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function clearStoredSupplierAttempt(
  orgId: string,
  storage: Storage | undefined = globalThis.sessionStorage,
  ownerKey?: string,
): void {
  try {
    const key = storageKey(orgId, ownerKey);
    storage?.removeItem(key);
    inMemoryPayloads.delete(key);
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function clearAllStoredSupplierAttempts(
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  inMemoryPayloads.clear();
  ephemeralSessionScope = makeEphemeralScope();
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

/** Test-only helper simulating a full browser reload (heap wiped, sessionStorage kept). */
export function clearSupplierPayloadMemoryForTests(): void {
  inMemoryPayloads.clear();
}
