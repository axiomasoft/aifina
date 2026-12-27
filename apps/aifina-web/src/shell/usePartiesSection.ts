import { ref, shallowRef } from 'vue';
import { HttpProblem } from '../transport/http';
import {
  clearStoredSupplierAttempt,
  createEmptySupplierPickerState,
  hasPendingOrUncertainSupplier,
  isDefinitiveSupplierRejection,
  isSupplierDuplicateCandidate,
  isSupplierDuplicateDetected,
  loadStoredSupplierAttempt,
  makeSupplierAttemptKey,
  normalizeMatchCandidates,
  parseSupplierCandidatesFromProblem,
  saveStoredSupplierAttempt,
  type SupplierPickerState,
} from '../workbench/supplierPicker';
import type { PersonaTransport, SupplierMatchCandidate } from './personaTransport';

const SAFE_PARTY_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;

function isAuthError(err: unknown): boolean {
  return err instanceof HttpProblem && (err.status === 401 || err.status === 403);
}

function readPartyIdFromRoute(): string {
  if (typeof window === 'undefined') return '';
  const raw = (new URLSearchParams(window.location.search).get('partyId') ?? '').trim();
  return SAFE_PARTY_ID_RE.test(raw) ? raw : '';
}

export function writePartiesRoute(
  next: { section?: string; partyId?: string },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  for (const forbidden of ['inn', 'name', 'dedupFingerprint', 'fingerprint', 'bik', 'account20']) {
    if (url.searchParams.has(forbidden)) {
      url.searchParams.delete(forbidden);
      changed = true;
    }
  }
  const sync = (param: string, raw: string | undefined) => {
    const clean = raw && SAFE_PARTY_ID_RE.test(raw) ? raw : '';
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  };
  if ('section' in next) sync('section', next.section);
  if ('partyId' in next) sync('partyId', next.partyId);
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') window.history.pushState(window.history.state, '', target);
    else window.history.replaceState(window.history.state, '', target);
  }
}

export interface PartiesSectionContext {
  getApi: () => PersonaTransport;
  getOrgId: () => string;
  getRole: () => string;
  getActorKey: () => string;
}

/**
 * Focused section state for `primary_accountant` → «Контрагенты» (`L40b`),
 * reusing `supplierPicker.ts` and `SupplierPickerPanel.tsx` over `POST /api/v1/org/parties`.
 */
export function usePartiesSection(ctx: PartiesSectionContext) {
  const pickerOpen = ref(false);
  const state = shallowRef<SupplierPickerState>(createEmptySupplierPickerState());
  const selectedParty = shallowRef<SupplierMatchCandidate | null>(null);
  const emptyConfirmed = ref(false);
  const routePartyId = ref('');

  let seq = 0;
  let activeAbort: AbortController | null = null;

  function scopeOk(mySeq: number, myOrg: string, myRole: string): boolean {
    return mySeq === seq && myOrg === ctx.getOrgId() && myRole === ctx.getRole();
  }

  function hydratePending(): void {
    const stored = loadStoredSupplierAttempt(ctx.getOrgId(), globalThis.sessionStorage, ctx.getActorKey());
    if (!stored) return;
    state.value = stored;
  }

  function openPicker(): void {
    hydratePending();
    pickerOpen.value = true;
  }

  function openSection(pushRoute = true): void {
    hydratePending();
    routePartyId.value = readPartyIdFromRoute();
    writePartiesRoute(
      { section: 'parties', ...(routePartyId.value ? { partyId: routePartyId.value } : {}) },
      pushRoute ? 'push' : 'replace',
    );
  }

  function setName(value: string): void {
    const prev = state.value;
    if (hasPendingOrUncertainSupplier(prev) && prev.attemptPayloadKnown) return;
    if (prev.status === 'matching') seq += 1;
    const resetConflict =
      prev.status === 'matching' ||
      prev.status === 'duplicate_candidate' ||
      prev.status === 'duplicate_detected' ||
      prev.status === 'legacy_fallback' ||
      prev.status === 'failed';
    state.value = {
      ...prev,
      status: resetConflict ? 'idle' : prev.status,
      candidates: resetConflict ? [] : prev.candidates,
      confirmCreate: resetConflict ? false : prev.confirmCreate,
      searchName: value,
      errorMessage: resetConflict ? '' : prev.errorMessage,
      note: '',
    };
  }

  function setFingerprint(value: string): void {
    const prev = state.value;
    if (hasPendingOrUncertainSupplier(prev) && prev.attemptPayloadKnown) return;
    if (prev.status === 'matching') seq += 1;
    const resetConflict =
      prev.status === 'matching' ||
      prev.status === 'duplicate_candidate' ||
      prev.status === 'duplicate_detected' ||
      prev.status === 'legacy_fallback' ||
      prev.status === 'failed';
    state.value = {
      ...prev,
      status: resetConflict ? 'idle' : prev.status,
      candidates: resetConflict ? [] : prev.candidates,
      confirmCreate: resetConflict ? false : prev.confirmCreate,
      dedupFingerprint: value,
      errorMessage: resetConflict ? '' : prev.errorMessage,
      note: '',
    };
  }

  async function match(): Promise<void> {
    const api = ctx.getApi();
    if (!api.matchSuppliers) {
      state.value = {
        ...state.value,
        status: 'legacy_fallback',
        legacyBlocked: true,
        note: 'Сервер не поддерживает безопасную проверку дублей контрагентов.',
      };
      return;
    }
    const name = state.value.searchName.trim();
    const fp = state.value.dedupFingerprint.trim();
    if (!name && !fp) return;
    activeAbort?.abort();
    const abort = new AbortController();
    activeAbort = abort;
    const mySeq = ++seq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    emptyConfirmed.value = false;
    state.value = {
      ...state.value,
      status: 'matching',
      errorMessage: '',
      note: '',
    };
    try {
      const result = await api.matchSuppliers(
        {
          name,
          ...(name ? { searchQuery: name } : {}),
          ...(fp ? { dedupFingerprint: fp } : {}),
        },
        abort.signal,
      );
      if (!scopeOk(mySeq, myOrg, myRole)) return;
      if (result.legacyResponse || result.searchBlocked) {
        state.value = {
          ...state.value,
          status: 'legacy_fallback',
          legacyBlocked: true,
          candidates: [],
          note: result.reason ?? 'Поиск без проверки дублей остановлен.',
        };
        return;
      }
      const candidates = normalizeMatchCandidates(result);
      emptyConfirmed.value = candidates.length === 0;
      state.value = {
        ...state.value,
        status: 'idle',
        candidates,
        note: candidates.length === 0 ? 'Совпадений не найдено — доступен ручной ввод.' : '',
      };
    } catch (err) {
      if (!scopeOk(mySeq, myOrg, myRole)) return;
      if (isAuthError(err)) {
        selectedParty.value = null;
        emptyConfirmed.value = false;
        state.value = {
          ...createEmptySupplierPickerState(),
          status: 'auth_denied',
          hasUnresolvedWrite: hasPendingOrUncertainSupplier(state.value),
          attemptKey: state.value.attemptKey,
        };
        return;
      }
      state.value = {
        ...state.value,
        status: 'failed',
        errorMessage: err instanceof Error ? err.message : 'Не удалось выполнить поиск.',
      };
    }
  }

  async function create(confirmCreate: boolean, reuseAttemptKey?: string): Promise<void> {
    const api = ctx.getApi();
    if (!api.createSupplier) return;
    const name = state.value.searchName.trim();
    const fp = state.value.dedupFingerprint.trim();
    if (!name) return;
    if (hasPendingOrUncertainSupplier(state.value) && !reuseAttemptKey) return;

    const mySeq = ++seq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    const actorKey = ctx.getActorKey();
    const attemptKey = reuseAttemptKey || makeSupplierAttemptKey();

    const nextPending: SupplierPickerState = {
      ...state.value,
      status: 'registering',
      attemptKey,
      confirmCreate,
      hasUnresolvedWrite: true,
      attemptPayloadKnown: true,
      reconcileCheckedMissing: false,
      errorMessage: '',
      note: '',
    };
    saveStoredSupplierAttempt(myOrg, nextPending, globalThis.sessionStorage, actorKey);
    state.value = nextPending;

    try {
      const created = await api.createSupplier({
        name,
        ...(fp ? { dedupFingerprint: fp } : {}),
        confirmCreate,
        checkDuplicates: true,
        kind: 'org',
        idempotencyKey: attemptKey,
      });
      if (!scopeOk(mySeq, myOrg, myRole)) return;
      clearStoredSupplierAttempt(myOrg, globalThis.sessionStorage, actorKey);
      const chosen: SupplierMatchCandidate = {
        partyId: created.partyId,
        name: created.name,
        kind: created.kind,
        matchReason: 'created',
      };
      selectedParty.value = chosen;
      emptyConfirmed.value = false;
      routePartyId.value = created.partyId;
      writePartiesRoute({ section: 'parties', partyId: created.partyId }, 'replace');
      state.value = {
        ...createEmptySupplierPickerState(),
        lastReceiptId: created.cmdReceiptId ?? '',
        lastIdempotencyReplayed: Boolean(created.idempotencyReplayed),
      };
      pickerOpen.value = false;
    } catch (err) {
      if (!scopeOk(mySeq, myOrg, myRole)) return;
      if (isAuthError(err)) {
        selectedParty.value = null;
        state.value = {
          ...state.value,
          status: 'auth_denied',
          candidates: [],
          hasUnresolvedWrite: true,
          attemptKey,
        };
        return;
      }
      if (isSupplierDuplicateDetected(err) || isSupplierDuplicateCandidate(err)) {
        clearStoredSupplierAttempt(myOrg, globalThis.sessionStorage, actorKey);
        const candidates = parseSupplierCandidatesFromProblem(err);
        state.value = {
          ...state.value,
          status: isSupplierDuplicateDetected(err) ? 'duplicate_detected' : 'duplicate_candidate',
          candidates,
          hasUnresolvedWrite: false,
          attemptKey: '',
          errorMessage: '',
        };
        return;
      }
      if (isDefinitiveSupplierRejection(err)) {
        clearStoredSupplierAttempt(myOrg, globalThis.sessionStorage, actorKey);
        state.value = {
          ...state.value,
          status: 'failed',
          hasUnresolvedWrite: false,
          attemptKey: '',
          errorMessage: err instanceof Error ? err.message : 'Регистрация отклонена.',
        };
        return;
      }
      const nextUncertain: SupplierPickerState = {
        ...state.value,
        status: 'uncertain',
        hasUnresolvedWrite: true,
        attemptKey,
        supportRef: err instanceof HttpProblem ? (err.requestId ?? '') : '',
        errorMessage: '',
      };
      saveStoredSupplierAttempt(myOrg, nextUncertain, globalThis.sessionStorage, actorKey);
      state.value = nextUncertain;
    }
  }

  async function reconcile(): Promise<void> {
    const api = ctx.getApi();
    if (!api.matchSuppliers || !state.value.attemptKey) return;
    const mySeq = ++seq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    state.value = { ...state.value, reconciling: true };
    try {
      const searchName = state.value.searchName.trim();
      const fp = state.value.dedupFingerprint.trim();
      const result = await api.matchSuppliers({
        name: searchName,
        ...(searchName ? { searchQuery: searchName } : {}),
        ...(fp ? { dedupFingerprint: fp } : {}),
      });
      if (!scopeOk(mySeq, myOrg, myRole)) return;
      const candidates = normalizeMatchCandidates(result);
      if (candidates.length > 0) {
        clearStoredSupplierAttempt(myOrg, globalThis.sessionStorage, ctx.getActorKey());
        state.value = {
          ...state.value,
          status: 'duplicate_detected',
          candidates,
          hasUnresolvedWrite: false,
          attemptKey: '',
          reconciling: false,
          reconcileCheckedMissing: false,
        };
      } else {
        state.value = {
          ...state.value,
          reconciling: false,
          reconcileCheckedMissing: true,
        };
      }
    } catch (err) {
      if (!scopeOk(mySeq, myOrg, myRole)) return;
      if (isAuthError(err)) {
        selectedParty.value = null;
        state.value = {
          ...state.value,
          status: 'auth_denied',
          candidates: [],
          reconciling: false,
        };
        return;
      }
      state.value = {
        ...state.value,
        reconciling: false,
      };
    }
  }

  function selectCandidate(candidate: SupplierMatchCandidate): void {
    clearStoredSupplierAttempt(ctx.getOrgId(), globalThis.sessionStorage, ctx.getActorKey());
    selectedParty.value = candidate;
    emptyConfirmed.value = false;
    routePartyId.value = candidate.partyId;
    writePartiesRoute({ section: 'parties', partyId: candidate.partyId }, 'replace');
    state.value = createEmptySupplierPickerState();
    pickerOpen.value = false;
  }

  function cancel(): void {
    activeAbort?.abort();
    activeAbort = null;
    seq += 1;
    pickerOpen.value = false;
    if (!hasPendingOrUncertainSupplier(state.value)) {
      state.value = createEmptySupplierPickerState();
    }
  }

  function reset(clearOrgState = false): void {
    activeAbort?.abort();
    activeAbort = null;
    seq += 1;
    pickerOpen.value = false;
    if (clearOrgState) {
      selectedParty.value = null;
      emptyConfirmed.value = false;
      routePartyId.value = '';
      state.value = createEmptySupplierPickerState();
      writePartiesRoute({ section: '', partyId: '' }, 'replace');
    }
  }

  return {
    pickerOpen,
    state,
    selectedParty,
    emptyConfirmed,
    routePartyId,
    openSection,
    openPicker,
    setName,
    setFingerprint,
    match,
    create,
    reconcile,
    selectCandidate,
    cancel,
    reset,
  };
}
