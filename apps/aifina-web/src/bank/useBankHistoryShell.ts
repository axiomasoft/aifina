import { computed, ref, shallowRef, type ComputedRef, type Ref } from 'vue';
import {
  httpBankHistoryClient,
  isScopeMatching,
  readBankHistoryRoute,
  writeBankHistoryRoute,
  type BankHistoryLoader,
  type BankHistoryPage,
  type BankHistoryRouteState,
  type HistoryConflictState,
  type HistoryMovementRow,
  type ScopeSignature,
  type UnprocessedStatementItem,
} from './bankHistory';
import {
  createBankDraftController,
  httpBankDraftClient,
  type BankDraftAttemptState,
  type BankDraftClient,
  type BankDraftLink,
  type BankDraftRowSnapshot,
} from './bankDraftAction';
import {
  createBankSettlementController,
  httpTreasuryReadClient,
  type BankSettlementClient,
  type PaymentRequestBasis,
  type SettlementAttemptState,
  type SettlementMovementFact,
} from './bankSettlement';

export type BankHistorySubView = 'history' | 'exceptions' | 'settlement' | 'calendar' | 'service_basis';

export interface BankHistoryShellOptions {
  readonly scope: ComputedRef<ScopeSignature>;
  readonly active: ComputedRef<boolean>;
  readonly canCreateDraftRole: ComputedRef<boolean>;
  readonly canSettleRole: ComputedRef<boolean>;
  readonly allowEditing: ComputedRef<boolean>;
  readonly allowDraftCreation: ComputedRef<boolean>;
  readonly allowSettlementMatching: ComputedRef<boolean>;
  readonly historyLoader?: BankHistoryLoader | undefined;
  readonly draftClient?: BankDraftClient | undefined;
  readonly settlementClient?: BankSettlementClient | undefined;
  readonly initialSettlementBasis?: {
    movement: SettlementMovementFact | null;
    request: PaymentRequestBasis | null;
  } | undefined;
  readonly nowMs?: (() => number) | undefined;
  readonly onNavigateDocument?: ((href: string) => void) | undefined;
}

export interface BankHistoryShellState {
  readonly page: Ref<BankHistoryPage | null>;
  readonly unprocessed: Ref<readonly UnprocessedStatementItem[]>;
  readonly selectedRow: Ref<HistoryMovementRow | null>;
  readonly conflict: Ref<HistoryConflictState | null>;
  readonly draftLink: Ref<BankDraftLink | null>;
  readonly draftAttempt: Ref<BankDraftAttemptState | null>;
  readonly settlementMovement: Ref<SettlementMovementFact | null>;
  readonly settlementRequest: Ref<PaymentRequestBasis | null>;
  readonly settlementAttempt: Ref<SettlementAttemptState | null>;
  readonly subView: Ref<BankHistorySubView>;
  readonly searchIntentKey: Ref<string>;
  readonly activeFilter: Ref<string>;
  readonly activeDay: Ref<string>;
  readonly activeAccountId: Ref<string>;
  readonly returnFocusTxId: Ref<string>;
  readonly calendarTarget: Ref<{ requestId: string; plannedDay: string } | null>;
  readonly serviceBasisRef: Ref<string>;
  readonly lastOpenedDraftHref: Ref<string>;
  readonly accessDenied: Ref<boolean>;
  readonly scopeChanged: Ref<boolean>;
  readonly busy: Ref<boolean>;
  readonly lastRecoverySeconds: Ref<number | null>;
  readonly errorNotice: Ref<string>;
  readonly readOnlyMode: ComputedRef<boolean>;
  loadHistory: (overrides?: Partial<BankHistoryRouteState>, opts?: { pushRoute?: boolean }) => Promise<void>;
  selectRow: (row: HistoryMovementRow) => void;
  searchByIntent: (intentKey: string) => Promise<void>;
  loadNextPage: (cursor: string) => Promise<void>;
  saveCategoryProposal: (txId: string, category: string) => Promise<void>;
  createDraft: (row: HistoryMovementRow) => Promise<void>;
  recoverDraftLink: (row: HistoryMovementRow) => Promise<void>;
  openDraftDocument: (row: HistoryMovementRow, link: BankDraftLink, href: string) => void;
  openExceptions: () => Promise<void>;
  backToSource: () => void;
  openSettlement: (movement?: SettlementMovementFact | null, request?: PaymentRequestBasis | null) => void;
  matchWithRequest: (movement: SettlementMovementFact, request: PaymentRequestBasis) => Promise<void>;
  recoverSettlementByIntent: (txId: string, idempotencyKey: string) => Promise<void>;
  openCalendar: (requestId: string, plannedDay: string) => void;
  openServiceBasis: (basisRef: string) => void;
  syncFromRoute: () => Promise<void>;
  applyScopeChange: (nextScope: ScopeSignature) => void;
  restoreAfterRegrant: (nextScope: ScopeSignature) => Promise<void>;
}

function isAuthErrorLike(err: unknown): boolean {
  if (typeof err !== 'object' || err === null) return false;
  const rec = err as Record<string, unknown>;
  const status = typeof rec['status'] === 'number' ? rec['status'] : 0;
  const code = typeof rec['code'] === 'string' ? rec['code'] : '';
  return status === 401 || status === 403 || code.startsWith('aifina.auth.') || code.startsWith('axioma.auth.');
}

function createDefaultDraftClient(
  getRow: (txId: string) => HistoryMovementRow | null,
  getScope: () => ScopeSignature,
  canCreate: () => boolean,
): BankDraftClient {
  return {
    async refreshRowAndLink(txId, scope, signal): Promise<BankDraftRowSnapshot | null> {
      const list = await httpBankDraftClient.listTransactions(signal);
      const found = list.find(item => item.id === txId);
      if (!found) return null;
      const base = getRow(txId);
      if (!base) return null;
      const row: HistoryMovementRow = {
        ...base,
        documentLink: found.draftLink
          ? `/documents/drafts/${encodeURIComponent(found.draftLink.draftId)}?sourceTx=${encodeURIComponent(txId)}`
          : base.documentLink ?? null,
        version: found.draftLink ? found.draftLink.revision : base.version,
      };
      return {
        row,
        draftLink: found.draftLink ?? null,
        access: {
          scope: getScope().orgId === scope.orgId ? scope : getScope(),
          canReadHistory: true,
          canCreateDraft: canCreate(),
          periodClosed: base.periodClosed,
        },
      };
    },
    categorizeDraft: httpBankDraftClient.categorizeDraft,
  };
}

function createDefaultSettlementClient(): BankSettlementClient {
  return {
    async refreshMovementAndRequest() {
      // Live shell calls `readCalendar` to confirm endpoint availability; callers supply enriched
      // movement/request facts via `bankSettlementClient` when opening settlement from a basis row.
      await httpTreasuryReadClient.readCalendar();
      return null;
    },
    settleDebit: httpTreasuryReadClient.settleDebit,
    async lookupByIntentKey(idempotencyKey, _scope, signal) {
      return httpTreasuryReadClient.lookupActionResult(idempotencyKey, signal);
    },
  };
}

/**
 * Externalized Vue composable kept at `AfPersonaShell` setup level so `unknown_outcome`,
 * `idempotencyKey`, `unsavedProposal`, and `returnFocusTxId` survive panel unmount,
 * layout changes, navigation, and browser history traversal.
 */
export function useBankHistoryShell(opts: BankHistoryShellOptions): BankHistoryShellState {
  const nowMs = opts.nowMs ?? (() => Date.now());
  const loader = opts.historyLoader ?? httpBankHistoryClient;
  const page = shallowRef<BankHistoryPage | null>(null);
  const unprocessed = shallowRef<readonly UnprocessedStatementItem[]>([]);
  const selectedRow = shallowRef<HistoryMovementRow | null>(null);
  const conflict = shallowRef<HistoryConflictState | null>(null);
  const draftLink = shallowRef<BankDraftLink | null>(null);
  const draftAttempt = shallowRef<BankDraftAttemptState | null>(null);
  const settlementMovement = shallowRef<SettlementMovementFact | null>(
    opts.initialSettlementBasis?.movement ?? null,
  );
  const settlementRequest = shallowRef<PaymentRequestBasis | null>(
    opts.initialSettlementBasis?.request ?? null,
  );
  const settlementAttempt = shallowRef<SettlementAttemptState | null>(null);
  const subView = ref<BankHistorySubView>('history');
  const initialRoute = readBankHistoryRoute();
  const searchIntentKey = ref(initialRoute.intentKey);
  const activeFilter = ref(initialRoute.filter);
  const activeDay = ref(initialRoute.day);
  const activeAccountId = ref(initialRoute.accountId);
  const returnFocusTxId = ref(initialRoute.focusTxId);
  const calendarTarget = shallowRef<{ requestId: string; plannedDay: string } | null>(null);
  const serviceBasisRef = ref('');
  const lastOpenedDraftHref = ref('');
  const accessDenied = ref(false);
  const scopeChanged = ref(false);
  const busy = ref(false);
  const lastRecoverySeconds = ref<number | null>(null);
  const errorNotice = ref('');
  let lastScope: ScopeSignature = opts.scope.value;
  let loadEpoch = 0;
  let revokedAtMs: number | null = null;
  let savedRouteBeforeRevoke: BankHistoryRouteState | null = null;
  let proposalSeq = 0;

  const findRowById = (txId: string): HistoryMovementRow | null => {
    if (selectedRow.value?.txId === txId) return selectedRow.value;
    return page.value?.items.find(r => r.txId === txId) ?? null;
  };

  const draftController = createBankDraftController({
    client:
      opts.draftClient ??
      createDefaultDraftClient(findRowById, () => opts.scope.value, () => opts.canCreateDraftRole.value),
    initialScope: opts.scope.value,
    nowMs,
  });

  const settlementController = createBankSettlementController({
    client: opts.settlementClient ?? createDefaultSettlementClient(),
    initialScope: opts.scope.value,
    nowMs,
  });

  const readOnlyMode = computed(() => !opts.allowEditing.value || !opts.canCreateDraftRole.value);

  function clearVisibleData(): void {
    page.value = null;
    unprocessed.value = [];
    selectedRow.value = null;
    conflict.value = null;
    draftLink.value = null;
    calendarTarget.value = null;
    serviceBasisRef.value = '';
    lastOpenedDraftHref.value = '';
  }

  function applyScopeChange(nextScope: ScopeSignature): void {
    if (isScopeMatching(lastScope, nextScope)) return;
    if (
      (!lastScope.orgId && nextScope.orgId) ||
      (!lastScope.roleId && nextScope.roleId && lastScope.orgId === nextScope.orgId)
    ) {
      lastScope = nextScope;
      draftController.setActiveScope(nextScope);
      settlementController.setActiveScope(nextScope);
      return;
    }
    const sameOrg = lastScope.orgId === nextScope.orgId;
    lastScope = nextScope;
    loadEpoch++;
    if (!sameOrg) {
      savedRouteBeforeRevoke = null;
      revokedAtMs = null;
      returnFocusTxId.value = '';
      activeFilter.value = '';
      activeDay.value = '';
      activeAccountId.value = '';
      searchIntentKey.value = '';
      draftAttempt.value = null;
      settlementAttempt.value = null;
      settlementMovement.value = null;
      settlementRequest.value = null;
    } else if (!savedRouteBeforeRevoke) {
      savedRouteBeforeRevoke = {
        accountId: activeAccountId.value,
        day: activeDay.value,
        intentKey: searchIntentKey.value,
        cursor: '',
        filter: activeFilter.value,
        focusTxId: returnFocusTxId.value || selectedRow.value?.txId || '',
      };
    }
    scopeChanged.value = true;
    accessDenied.value = false;
    errorNotice.value = 'Область компании или роли изменилась. Старый ответ истории скрыт.';
    clearVisibleData();
    draftController.resetForScopeChange(nextScope);
    settlementController.resetForScopeChange(nextScope);
    draftAttempt.value = selectedRow.value ? draftController.getAttempt(selectedRow.value.txId) : null;
    settlementAttempt.value = null;
  }

  async function restoreAfterRegrant(nextScope: ScopeSignature): Promise<void> {
    const startMs = revokedAtMs ?? nowMs();
    const restoreRoute = savedRouteBeforeRevoke ?? readBankHistoryRoute();
    lastScope = nextScope;
    draftController.setActiveScope(nextScope);
    scopeChanged.value = false;
    accessDenied.value = false;
    errorNotice.value = '';
    activeAccountId.value = restoreRoute.accountId;
    activeDay.value = restoreRoute.day;
    activeFilter.value = restoreRoute.filter;
    searchIntentKey.value = restoreRoute.intentKey;
    returnFocusTxId.value = restoreRoute.focusTxId;
    await loadHistory(restoreRoute, { pushRoute: false });
    if (restoreRoute.focusTxId && page.value) {
      const target = page.value.items.find(r => r.txId === restoreRoute.focusTxId) ?? null;
      if (target) {
        selectedRow.value = target;
        draftAttempt.value = draftController.getAttempt(target.txId);
        draftLink.value = draftController.getLink(target.txId);
        conflict.value = draftAttempt.value?.conflict ?? null;
      }
    }
    if (revokedAtMs !== null) {
      lastRecoverySeconds.value = Math.max(0, (nowMs() - startMs) / 1000);
      revokedAtMs = null;
    }
    savedRouteBeforeRevoke = null;
  }

  async function loadHistory(
    overrides: Partial<BankHistoryRouteState> = {},
    routeOpts: { pushRoute?: boolean } = {},
  ): Promise<void> {
    const reqScope = opts.scope.value;
    if (!isScopeMatching(lastScope, reqScope)) {
      applyScopeChange(reqScope);
    }
    const routeAccountId = overrides.accountId ?? activeAccountId.value;
    const routeDay = overrides.day ?? activeDay.value;
    const routeFilter = overrides.filter ?? activeFilter.value;
    const routeIntentKey = overrides.intentKey ?? searchIntentKey.value;
    const routeCursor = overrides.cursor ?? '';
    const routeFocus = overrides.focusTxId ?? returnFocusTxId.value;

    activeAccountId.value = routeAccountId;
    activeDay.value = routeDay;
    activeFilter.value = routeFilter;
    searchIntentKey.value = routeIntentKey;
    if (routeFocus) {
      returnFocusTxId.value = routeFocus;
      draftController.setReturnFocusTxId(routeFocus);
    }
    writeBankHistoryRoute(
      {
        accountId: routeAccountId,
        day: routeDay,
        filter: routeFilter,
        intentKey: routeIntentKey,
        cursor: routeCursor,
        focusTxId: routeFocus,
      },
      routeOpts.pushRoute ? 'push' : 'replace',
    );

    const epoch = ++loadEpoch;
    busy.value = true;
    try {
      const result = await loader.loadPage(
        {
          accountId: routeAccountId,
          day: routeDay,
          cursor: routeCursor,
          filter: routeFilter,
          intentKey: routeIntentKey,
        },
        reqScope,
      );
      if (epoch !== loadEpoch || !isScopeMatching(opts.scope.value, reqScope)) {
        return;
      }
      if (!isScopeMatching(reqScope, result.page.scope)) {
        applyScopeChange(result.page.scope);
        return;
      }
      scopeChanged.value = false;
      accessDenied.value = false;
      errorNotice.value = '';
      page.value = result.page;
      unprocessed.value = result.unprocessed;
      if (routeFocus) {
        const match = result.page.items.find(r => r.txId === routeFocus) ?? null;
        if (match) {
          selectedRow.value = match;
          draftLink.value = draftController.getLink(match.txId);
          draftAttempt.value = draftController.getAttempt(match.txId);
          conflict.value = draftAttempt.value?.conflict ?? null;
        }
      }
      if (revokedAtMs !== null) {
        lastRecoverySeconds.value = Math.max(0, (nowMs() - revokedAtMs) / 1000);
        revokedAtMs = null;
      }
    } catch (err) {
      if (epoch !== loadEpoch || !isScopeMatching(opts.scope.value, reqScope)) return;
      if (isAuthErrorLike(err)) {
        savedRouteBeforeRevoke = {
          accountId: activeAccountId.value,
          day: activeDay.value,
          intentKey: searchIntentKey.value,
          cursor: routeCursor,
          filter: activeFilter.value,
          focusTxId: returnFocusTxId.value || selectedRow.value?.txId || '',
        };
        revokedAtMs = nowMs();
        accessDenied.value = true;
        errorNotice.value = 'Доступ к истории и основаниям запрещён. Данные скрыты.';
        clearVisibleData();
        draftController.markAccessRevoked(true);
        settlementController.revokeAccess();
      } else {
        errorNotice.value = err instanceof Error ? err.message : 'Ошибка загрузки истории выписок.';
      }
    } finally {
      if (epoch === loadEpoch) busy.value = false;
    }
  }

  function selectRow(row: HistoryMovementRow): void {
    selectedRow.value = row;
    returnFocusTxId.value = row.txId;
    draftController.setReturnFocusTxId(row.txId);
    draftLink.value = draftController.getLink(row.txId);
    const existingAttempt = draftController.getAttempt(row.txId);
    draftAttempt.value = existingAttempt;
    conflict.value = existingAttempt?.conflict ?? null;
    writeBankHistoryRoute({ focusTxId: row.txId }, 'push');
  }

  async function searchByIntent(intentKey: string): Promise<void> {
    subView.value = 'history';
    await loadHistory({ intentKey: intentKey.trim(), cursor: '' }, { pushRoute: true });
  }

  async function loadNextPage(cursor: string): Promise<void> {
    await loadHistory({ cursor }, { pushRoute: true });
  }

  async function saveCategoryProposal(txId: string, category: string): Promise<void> {
    const clean = category.trim();
    if (!clean) return;
    const row = findRowById(txId);
    draftController.setUnsavedProposal(txId, {
      category: clean,
      matchTarget: row?.matchTarget ?? '',
    });
    if (loader.saveCategoryProposal && opts.allowEditing.value && opts.canCreateDraftRole.value) {
      try {
        const res = await loader.saveCategoryProposal(
          txId,
          clean,
          `prop-${txId.slice(-8)}-${++proposalSeq}`,
        );
        if (res.differences.length > 0 && row) {
          const diff = res.differences.find(d => d.field === 'accountCode');
          const confirmedCategory =
            diff && typeof diff.existing === 'string' ? diff.existing : row.category;
          conflict.value = {
            txId,
            bankAmountImmutable: row.amount,
            serverVersion: res.revision,
            serverAuthor: row.lastAuthor,
            serverCategory: confirmedCategory,
            serverMatchTarget: row.matchTarget ?? '',
            proposalCategory: clean,
            proposalMatchTarget: row.matchTarget ?? '',
            periodClosed: row.periodClosed,
          };
        }
      } catch (err) {
        if (isAuthErrorLike(err)) {
          revokedAtMs = nowMs();
          accessDenied.value = true;
          clearVisibleData();
          draftController.markAccessRevoked(true);
          return;
        }
      }
    }
    const refreshed = await draftController.refreshRow(txId);
    draftAttempt.value = refreshed;
    if (refreshed.conflict) {
      conflict.value = refreshed.conflict;
    }
    if (refreshed.draftLink) {
      draftLink.value = refreshed.draftLink;
    }
    if (refreshed.status === 'forbidden' && draftController.isAccessDenied()) {
      revokedAtMs = nowMs();
      accessDenied.value = true;
      clearVisibleData();
    }
  }

  async function createDraft(row: HistoryMovementRow): Promise<void> {
    const st = await draftController.createDraft(row, {
      allowDraftCreation: opts.allowDraftCreation.value,
      expectedVersion: row.version,
    });
    draftAttempt.value = st;
    if (st.draftLink) draftLink.value = st.draftLink;
    if (st.conflict) conflict.value = st.conflict;
    if (st.status === 'forbidden' && draftController.isAccessDenied()) {
      revokedAtMs = nowMs();
      accessDenied.value = true;
      clearVisibleData();
    }
  }

  async function recoverDraftLink(row: HistoryMovementRow): Promise<void> {
    const startMs = nowMs();
    const st = await draftController.refreshRow(row.txId);
    draftAttempt.value = st;
    if (st.draftLink) {
      draftLink.value = st.draftLink;
      const elapsedSec = st.recoveryMs !== null ? st.recoveryMs / 1000 : (nowMs() - startMs) / 1000;
      lastRecoverySeconds.value = Math.max(0, elapsedSec);
    }
    if (st.conflict) conflict.value = st.conflict;
    if (st.status === 'forbidden' && draftController.isAccessDenied()) {
      revokedAtMs = nowMs();
      accessDenied.value = true;
      clearVisibleData();
    }
  }

  function openDraftDocument(_row: HistoryMovementRow, _link: BankDraftLink, href: string): void {
    lastOpenedDraftHref.value = href;
    opts.onNavigateDocument?.(href);
  }

  async function openExceptions(): Promise<void> {
    subView.value = 'exceptions';
    if (loader.readUnprocessed && searchIntentKey.value) {
      try {
        unprocessed.value = await loader.readUnprocessed(searchIntentKey.value, opts.scope.value);
      } catch (err) {
        if (isAuthErrorLike(err)) {
          accessDenied.value = true;
          clearVisibleData();
        }
      }
    }
  }

  function backToSource(): void {
    subView.value = 'history';
  }

  function openSettlement(
    movement: SettlementMovementFact | null = null,
    request: PaymentRequestBasis | null = null,
  ): void {
    if (movement !== null) settlementMovement.value = movement;
    if (request !== null) settlementRequest.value = request;
    subView.value = 'settlement';
  }

  async function matchWithRequest(
    movement: SettlementMovementFact,
    request: PaymentRequestBasis,
  ): Promise<void> {
    const st = await settlementController.matchAndSettle(movement, request, {
      allowSettlementMatching: opts.allowSettlementMatching.value,
      expectedVersion: movement.version,
    });
    settlementAttempt.value = st;
    if (st.conflict) conflict.value = st.conflict;
    if (st.status === 'forbidden' && settlementController.isAccessDenied()) {
      revokedAtMs = nowMs();
      accessDenied.value = true;
      clearVisibleData();
    }
  }

  async function recoverSettlementByIntent(txId: string, idempotencyKey: string): Promise<void> {
    const req = settlementRequest.value;
    if (!req) return;
    const startMs = nowMs();
    const st = await settlementController.recoverByIntentKey(txId, idempotencyKey, req);
    settlementAttempt.value = st;
    if (st.status === 'confirmed') {
      const elapsedSec = st.recoveryMs !== null ? st.recoveryMs / 1000 : (nowMs() - startMs) / 1000;
      lastRecoverySeconds.value = Math.max(0, elapsedSec);
    }
    if (st.status === 'forbidden' && settlementController.isAccessDenied()) {
      revokedAtMs = nowMs();
      accessDenied.value = true;
      clearVisibleData();
    }
  }

  function openCalendar(requestId: string, plannedDay: string): void {
    calendarTarget.value = { requestId, plannedDay };
    subView.value = 'calendar';
  }

  function openServiceBasis(basisRef: string): void {
    serviceBasisRef.value = basisRef;
    subView.value = 'service_basis';
  }

  async function syncFromRoute(): Promise<void> {
    const r = readBankHistoryRoute();
    subView.value = 'history';
    // Never resubmit a POST command on browser back/forward — strictly read-only reload.
    await loadHistory(r, { pushRoute: false });
  }

  return {
    page,
    unprocessed,
    selectedRow,
    conflict,
    draftLink,
    draftAttempt,
    settlementMovement,
    settlementRequest,
    settlementAttempt,
    subView,
    searchIntentKey,
    activeFilter,
    activeDay,
    activeAccountId,
    returnFocusTxId,
    calendarTarget,
    serviceBasisRef,
    lastOpenedDraftHref,
    accessDenied,
    scopeChanged,
    busy,
    lastRecoverySeconds,
    errorNotice,
    readOnlyMode,
    loadHistory,
    selectRow,
    searchByIntent,
    loadNextPage,
    saveCategoryProposal,
    createDraft,
    recoverDraftLink,
    openDraftDocument,
    openExceptions,
    backToSource,
    openSettlement,
    matchWithRequest,
    recoverSettlementByIntent,
    openCalendar,
    openServiceBasis,
    syncFromRoute,
    applyScopeChange,
    restoreAfterRegrant,
  };
}
