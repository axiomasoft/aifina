import { reactive, ref, shallowRef } from 'vue';
import { HttpProblem } from '../transport/http';
import {
  buildAcceptSelectionPayload,
  createBankImportSessionStore,
  httpBankStatementImportClient,
  readBankImportRoute,
  writeBankImportRoute,
  type AcceptanceReceiptView,
  type BankAccountOption,
  type BankImportRouteState,
  type BankStatementImportClient,
  type ImportAttemptView,
  type UnprocessedReportView,
} from './bankStatementImport';

function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i] ?? 0);
  }
  return btoa(binary);
}

function makeIntentKey(prefix: string): string {
  const rand =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID().replaceAll('-', '').slice(0, 16)
      : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
  return `${prefix}-${rand}`.slice(0, 64);
}

function isAuthError(err: unknown): boolean {
  return err instanceof HttpProblem && (err.status === 401 || err.status === 403);
}

function isUncertainWriteError(err: unknown): boolean {
  if (err instanceof DOMException && err.name === 'AbortError') return true;
  if (err instanceof TypeError) return true;
  if (err instanceof HttpProblem) {
    return err.status === 0 || err.status === 408 || err.status === 502 || err.status === 503 || err.status === 504;
  }
  return false;
}

function formatErrorInfo(err: unknown): { code: string; message: string; supportRef: string } {
  if (err instanceof HttpProblem) {
    return {
      code: err.code || `HTTP_${err.status}`,
      message: err.message || err.code || `Ошибка HTTP ${err.status}`,
      supportRef: err.requestId ?? '',
    };
  }
  if (err instanceof Error) {
    return { code: err.name || 'NETWORK_ERROR', message: err.message, supportRef: '' };
  }
  return { code: 'UNKNOWN_ERROR', message: 'Не удалось выполнить операцию.', supportRef: '' };
}

export interface BankImportShellContext {
  getClient: () => BankStatementImportClient;
  getOrgId: () => string;
  getRole: () => string;
  getPeriod: () => string;
}

export function useBankStatementImportShell(ctx: BankImportShellContext) {
  const session = reactive(createBankImportSessionStore(ctx.getRole() || 'bank_treasury_operator'));
  const accounts = shallowRef<readonly BankAccountOption[]>([]);
  const selectedAccountId = ref('');
  const manualAccount20 = ref('');
  const missingAccountNotice = ref('');
  const attempt = shallowRef<ImportAttemptView | null>(null);
  const receipt = shallowRef<AcceptanceReceiptView | null>(null);
  const unprocessed = shallowRef<UnprocessedReportView | null>(null);
  const errorMessage = ref('');
  const errorCode = ref('');
  const authDenied = ref(false);
  const accessRequested = ref(false);
  const allowNewSubmission = ref(true);
  const busy = ref(false);
  const lastRecoveryMs = ref<number | null>(null);

  let reqSeq = 0;
  let activeAbort: AbortController | null = null;

  function reqOpts(signal?: AbortSignal) {
    const orgId = ctx.getOrgId();
    return {
      ...(signal ? { signal } : {}),
      ...(orgId ? { orgId } : {}),
    };
  }

  function currentPeriod(): { start: string; end: string } {
    const p = ctx.getPeriod().trim();
    if (/^\d{4}-\d{2}-\d{2}$/.test(p)) return { start: p, end: p };
    if (/^\d{4}-\d{2}$/.test(p)) return { start: `${p}-01`, end: `${p}-28` };
    return { start: '2026-12-21', end: '2026-12-21' };
  }

  function selectedAccount(): BankAccountOption | undefined {
    const id = selectedAccountId.value;
    if (!id) return undefined;
    return accounts.value.find(a => a.accountId === id || a.connectionId === id);
  }

  function syncRole() {
    const role = ctx.getRole();
    if (role) session.activeRole = role;
  }

  function clearErrors() {
    errorMessage.value = '';
    errorCode.value = '';
    missingAccountNotice.value = '';
  }

  function handleReadFailure(err: unknown) {
    if (isAuthError(err)) {
      authDenied.value = true;
      attempt.value = null;
      receipt.value = null;
      unprocessed.value = null;
      clearErrors();
      return;
    }
    const info = formatErrorInfo(err);
    errorCode.value = info.code;
    errorMessage.value = info.message;
  }

  function handleWriteFailure(err: unknown, intentKey: string) {
    if (isAuthError(err)) {
      authDenied.value = true;
      attempt.value = null;
      clearErrors();
      return;
    }
    const info = formatErrorInfo(err);
    errorCode.value = info.code;
    errorMessage.value = info.message;
    if (isUncertainWriteError(err)) {
      session.activeIntentKey = intentKey;
      session.pendingUnknownOutcome = true;
      session.pendingErrorCode = info.code;
      session.pendingSupportRef = info.supportRef;
    }
  }

  async function openSection(
    sectionName: string,
    opts: {
      route?: BankImportRouteState;
      pushRoute?: boolean;
    } = {},
  ) {
    activeAbort?.abort();
    const abort = new AbortController();
    activeAbort = abort;
    const mySeq = ++reqSeq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    syncRole();
    authDenied.value = false;
    accessRequested.value = false;
    clearErrors();
    busy.value = true;

    const route = opts.route ?? readBankImportRoute();
    writeBankImportRoute(
      {
        section: sectionName,
        ...(route.accountId ? { accountId: route.accountId } : {}),
        ...(route.intentKey ? { intentKey: route.intentKey } : {}),
        ...(route.view ? { view: route.view } : { view: 'accounts' }),
      },
      opts.pushRoute ? 'push' : 'replace',
    );

    try {
      const client = ctx.getClient() ?? httpBankStatementImportClient;
      const caps = await client.capabilities(reqOpts(abort.signal));
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      allowNewSubmission.value = caps.announcedVersions.includes('2');
      if (caps.lastConfirmedVersion) {
        session.lastConfirmedVersion = caps.lastConfirmedVersion;
      }

      if (client.listConnections) {
        const list = await client.listConnections(reqOpts(abort.signal));
        if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
        accounts.value = list;
        if (route.accountId) {
          const exists = list.some(
            a => a.accountId === route.accountId || a.connectionId === route.accountId,
          );
          if (exists) {
            selectedAccountId.value = route.accountId;
            session.activeAccountId = route.accountId;
          } else {
            // Never silently substitute a disappeared account.
            selectedAccountId.value = '';
            session.activeAccountId = '';
            missingAccountNotice.value =
              `Счёт ${route.accountId} больше не доступен. Выберите счёт вручную.`;
          }
        } else if (selectedAccountId.value) {
          const stillExists = list.some(
            a => a.accountId === selectedAccountId.value || a.connectionId === selectedAccountId.value,
          );
          if (!stillExists) {
            const vanished = selectedAccountId.value;
            selectedAccountId.value = '';
            session.activeAccountId = '';
            missingAccountNotice.value =
              `Счёт ${vanished} больше не доступен. Выберите счёт вручную.`;
          }
        }
      }

      const targetIntent = route.intentKey || (session.pendingUnknownOutcome ? session.activeIntentKey : '');
      if (targetIntent) {
        await recoverByIntent(targetIntent, { viewHint: route.view, internalSeq: mySeq, signal: abort.signal });
      } else {
        attempt.value = null;
        receipt.value = null;
        unprocessed.value = null;
        session.selectedIndices = [];
      }
    } catch (err) {
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      handleReadFailure(err);
    } finally {
      if (mySeq === reqSeq) busy.value = false;
    }
  }

  function selectAccount(accountId: string) {
    selectedAccountId.value = accountId;
    manualAccount20.value = '';
    session.activeAccountId = accountId;
    missingAccountNotice.value = '';
    writeBankImportRoute({ accountId, view: 'accounts' }, 'replace');
  }

  function setManualAccount20(value: string) {
    manualAccount20.value = value.replace(/\D+/g, '').slice(0, 20);
    if (errorCode.value === 'MISSING_ACCOUNT_20' || errorCode.value === 'INVALID_ACCOUNT_20') {
      errorCode.value = '';
      errorMessage.value = '';
    }
  }

  async function stagePickedFile(file: File) {
    if (!allowNewSubmission.value || session.pendingUnknownOutcome) return;
    const acc = selectedAccount() ?? accounts.value[0];
    if (!acc) {
      errorCode.value = 'MISSING_ACCOUNT';
      errorMessage.value = 'Выберите счёт перед загрузкой файла.';
      return;
    }
    if (!selectedAccountId.value) {
      selectAccount(acc.accountId || acc.connectionId);
    }
    const mySeq = ++reqSeq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    const intentKey = makeIntentKey('web-stage');
    const period = currentPeriod();
    clearErrors();
    busy.value = true;
    session.activeIntentKey = intentKey;

    try {
      const buf = new Uint8Array(await file.arrayBuffer());
      const base64 = bytesToBase64(buf);
      const format = file.name.toLowerCase().endsWith('.xml') || file.name.toLowerCase().endsWith('.camt')
        ? 'CAMT'
        : 'CLIENT_BANK';
      const client = ctx.getClient() ?? httpBankStatementImportClient;
      const staged = await client.stageFile(
        {
          connectionId: acc.connectionId,
          format,
          period,
          fileBase64: base64,
          intentKey,
        },
        intentKey,
        reqOpts(),
      );
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      attempt.value = staged;
      receipt.value = null;
      unprocessed.value = null;
      session.selectedIndices = [];
      writeBankImportRoute(
        {
          accountId: acc.accountId || acc.connectionId,
          intentKey: staged.intentKey || intentKey,
          view: 'preview',
        },
        'push',
      );
    } catch (err) {
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      handleWriteFailure(err, intentKey);
    } finally {
      if (mySeq === reqSeq) busy.value = false;
    }
  }

  async function requestSync() {
    if (!allowNewSubmission.value || session.pendingUnknownOutcome) return;
    const acc = selectedAccount();
    if (!acc) {
      errorCode.value = 'MISSING_ACCOUNT';
      errorMessage.value = 'Выберите счёт перед запросом у банка.';
      return;
    }
    const targetAccount20 = (acc.account20 || manualAccount20.value).trim();
    if (!targetAccount20) {
      errorCode.value = 'MISSING_ACCOUNT_20';
      errorMessage.value = 'Введите 20-значный номер счёта (account20) для запроса у банка.';
      return;
    }
    if (!/^\d{20}$/.test(targetAccount20)) {
      errorCode.value = 'INVALID_ACCOUNT_20';
      errorMessage.value = 'Номер счёта (account20) должен содержать ровно 20 цифр.';
      return;
    }
    const mySeq = ++reqSeq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    const intentKey = makeIntentKey('web-sync');
    const period = currentPeriod();
    clearErrors();
    busy.value = true;
    session.activeIntentKey = intentKey;

    try {
      const client = ctx.getClient() ?? httpBankStatementImportClient;
      const queued = await client.requestSync(
        {
          connectionId: acc.connectionId,
          account20: targetAccount20,
          period,
          intentKey,
        },
        intentKey,
        reqOpts(),
      );
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      attempt.value = {
        contractVersion: '2',
        attemptId: '',
        intentKey: queued.intentKey,
        previewVersion: 0,
        state: 'QUEUED',
        sourceKind: 'API_POLL',
        period,
        accounts: [],
        legacyFallbackUsed: false,
        connectionId: acc.connectionId,
      };
      receipt.value = null;
      unprocessed.value = null;
      writeBankImportRoute(
        {
          accountId: acc.accountId || acc.connectionId,
          intentKey: queued.intentKey,
          view: 'preview',
        },
        'push',
      );
    } catch (err) {
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      handleWriteFailure(err, intentKey);
    } finally {
      if (mySeq === reqSeq) busy.value = false;
    }
  }

  function toggleLine(lineIndex: number) {
    const idx = session.selectedIndices.indexOf(lineIndex);
    if (idx >= 0) session.selectedIndices.splice(idx, 1);
    else session.selectedIndices.push(lineIndex);
  }

  async function acceptSelected() {
    if (!allowNewSubmission.value || session.pendingUnknownOutcome) return;
    const current = attempt.value;
    if (!current) return;
    const acc = selectedAccount();
    const mySeq = ++reqSeq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    const intentKey = current.intentKey || session.activeIntentKey || makeIntentKey('web-accept');
    clearErrors();
    busy.value = true;
    session.activeIntentKey = intentKey;

    try {
      const payload = buildAcceptSelectionPayload(current, session.selectedIndices, {
        ...(acc?.accountId ? { accountId: acc.accountId } : {}),
        ...(acc?.connectionId ? { connectionId: acc.connectionId } : {}),
      });
      const client = ctx.getClient() ?? httpBankStatementImportClient;
      const accepted = await client.acceptSelection(
        { ...payload, intentKey },
        intentKey,
        reqOpts(),
      );
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      receipt.value = accepted;
      if (accepted.lastConfirmedVersion > 0) {
        session.lastConfirmedVersion = String(accepted.lastConfirmedVersion);
      }
      attempt.value = null;
      session.pendingUnknownOutcome = false;
      session.pendingErrorCode = '';
      session.pendingSupportRef = '';
      writeBankImportRoute(
        {
          accountId: accepted.accountId || selectedAccountId.value,
          intentKey: accepted.intentKey || intentKey,
          view: 'receipt',
        },
        'push',
      );
    } catch (err) {
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      handleWriteFailure(err, intentKey);
    } finally {
      if (mySeq === reqSeq) busy.value = false;
    }
  }

  async function recoverByIntent(
    intentKey: string,
    opts: { viewHint?: BankImportRouteState['view']; internalSeq?: number; signal?: AbortSignal } = {},
  ) {
    const cleanKey = intentKey.trim();
    if (!cleanKey) return;
    const mySeq = opts.internalSeq ?? ++reqSeq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    const started = performance.now();
    errorMessage.value = '';
    errorCode.value = '';
    if (opts.internalSeq === undefined) busy.value = true;

    const applyReceipt = (rec: AcceptanceReceiptView, cleanKey: string, startedAt: number) => {
      receipt.value = rec;
      if (rec.lastConfirmedVersion > 0) {
        session.lastConfirmedVersion = String(rec.lastConfirmedVersion);
      }
      attempt.value = null;
      session.activeIntentKey = cleanKey;
      session.pendingUnknownOutcome = false;
      session.pendingErrorCode = '';
      session.pendingSupportRef = '';
      writeBankImportRoute({ intentKey: cleanKey, view: 'receipt' }, 'replace');
      lastRecoveryMs.value = Math.max(0, Math.round(performance.now() - startedAt));
    };

    const readReceiptIfPresent = async (
      client: BankStatementImportClient,
      cleanKey: string,
      signal?: AbortSignal,
    ): Promise<AcceptanceReceiptView | null> => {
      try {
        return await client.readReceipt(cleanKey, reqOpts(signal));
      } catch (recErr) {
        if (recErr instanceof HttpProblem && recErr.status === 404) {
          return null;
        }
        throw recErr;
      }
    };

    try {
      const client = ctx.getClient() ?? httpBankStatementImportClient;
      const found = await client.lookupByIntent(cleanKey, reqOpts(opts.signal));
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;

      // Always check receipt before clearing pendingUnknownOutcome or showing preview:
      // live accept.rs writes accept:<intentKey> without changing stage/poll state from PARSED/REVIEWED.
      const rec = await readReceiptIfPresent(client, cleanKey, opts.signal);
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;

      if (rec) {
        applyReceipt(rec, cleanKey, started);
      } else if (found) {
        session.activeIntentKey = cleanKey;
        session.pendingUnknownOutcome = false;
        session.pendingErrorCode = '';
        session.pendingSupportRef = '';
        attempt.value = found;
        receipt.value = null;
        writeBankImportRoute({ intentKey: cleanKey, view: 'preview' }, 'replace');
        lastRecoveryMs.value = Math.max(0, Math.round(performance.now() - started));
      } else {
        // Explicit absence: never fabricate QUEUED when server returned { data: null }.
        session.activeIntentKey = cleanKey;
        session.pendingUnknownOutcome = false;
        session.pendingErrorCode = '';
        session.pendingSupportRef = '';
        attempt.value = null;
        receipt.value = null;
        errorCode.value = 'ATTEMPT_NOT_FOUND';
        errorMessage.value = `Попытка ${cleanKey} не найдена на сервере (фиксация отсутствует).`;
        writeBankImportRoute({ intentKey: '', view: 'accounts' }, 'replace');
        lastRecoveryMs.value = Math.max(0, Math.round(performance.now() - started));
        return;
      }

      if (opts.viewHint === 'unprocessed') {
        const report = await client.readUnprocessed(cleanKey, reqOpts(opts.signal));
        if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
        unprocessed.value = report;
      }
    } catch (err) {
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      // Fallback read of receipt when by-intent fails with 404 on already-accepted attempt.
      if (err instanceof HttpProblem && err.status === 404) {
        try {
          const client = ctx.getClient() ?? httpBankStatementImportClient;
          const rec = await readReceiptIfPresent(client, cleanKey, opts.signal);
          if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
          if (rec) {
            applyReceipt(rec, cleanKey, started);
            return;
          }
          session.activeIntentKey = cleanKey;
          session.pendingUnknownOutcome = false;
          session.pendingErrorCode = '';
          session.pendingSupportRef = '';
          attempt.value = null;
          receipt.value = null;
          errorCode.value = 'ATTEMPT_NOT_FOUND';
          errorMessage.value = `Попытка ${cleanKey} не найдена на сервере (фиксация отсутствует).`;
          writeBankImportRoute({ intentKey: '', view: 'accounts' }, 'replace');
          lastRecoveryMs.value = Math.max(0, Math.round(performance.now() - started));
          return;
        } catch (recErr) {
          if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
          handleReadFailure(recErr);
          return;
        }
      }
      handleReadFailure(err);
    } finally {
      if (opts.internalSeq === undefined && mySeq === reqSeq) busy.value = false;
    }
  }

  async function openUnprocessed() {
    const key = receipt.value?.intentKey || attempt.value?.intentKey || session.activeIntentKey;
    if (!key) return;
    const mySeq = ++reqSeq;
    const myOrg = ctx.getOrgId();
    const myRole = ctx.getRole();
    clearErrors();
    busy.value = true;
    try {
      const client = ctx.getClient() ?? httpBankStatementImportClient;
      const report = await client.readUnprocessed(key, reqOpts());
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      unprocessed.value = report;
      writeBankImportRoute({ intentKey: key, view: 'unprocessed' }, 'push');
    } catch (err) {
      if (mySeq !== reqSeq || myOrg !== ctx.getOrgId() || myRole !== ctx.getRole()) return;
      handleReadFailure(err);
    } finally {
      if (mySeq === reqSeq) busy.value = false;
    }
  }

  function cancelPreview() {
    attempt.value = null;
    session.selectedIndices = [];
    clearErrors();
    if (!session.pendingUnknownOutcome) {
      writeBankImportRoute({ intentKey: '', view: 'accounts' }, 'replace');
    }
  }

  function backToAccounts() {
    attempt.value = null;
    receipt.value = null;
    unprocessed.value = null;
    session.selectedIndices = [];
    clearErrors();
    writeBankImportRoute(
      {
        view: 'accounts',
        ...(session.pendingUnknownOutcome ? {} : { intentKey: '' }),
      },
      'replace',
    );
  }

  function requestAccess() {
    accessRequested.value = true;
  }

  function reset(clearOrgState = false) {
    reqSeq++;
    activeAbort?.abort();
    activeAbort = null;
    busy.value = false;
    clearErrors();
    authDenied.value = false;
    accessRequested.value = false;
    attempt.value = null;
    receipt.value = null;
    unprocessed.value = null;
    if (clearOrgState) {
      accounts.value = [];
      selectedAccountId.value = '';
      manualAccount20.value = '';
      allowNewSubmission.value = true;
      lastRecoveryMs.value = null;
      session.activeAccountId = '';
      session.activeIntentKey = '';
      session.pendingUnknownOutcome = false;
      session.pendingErrorCode = '';
      session.pendingSupportRef = '';
      session.lastConfirmedVersion = '';
      session.selectedIndices = [];
      writeBankImportRoute({ section: '', accountId: '', intentKey: '', view: '' }, 'replace');
    }
  }

  return {
    session,
    accounts,
    selectedAccountId,
    manualAccount20,
    missingAccountNotice,
    attempt,
    receipt,
    unprocessed,
    errorMessage,
    errorCode,
    authDenied,
    accessRequested,
    allowNewSubmission,
    busy,
    lastRecoveryMs,
    openSection,
    selectAccount,
    setManualAccount20,
    stagePickedFile,
    requestSync,
    toggleLine,
    acceptSelected,
    recoverByIntent,
    openUnprocessed,
    cancelPreview,
    backToAccounts,
    requestAccess,
    reset,
  };
}
