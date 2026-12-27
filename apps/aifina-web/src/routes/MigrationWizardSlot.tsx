import {defineComponent, nextTick, onUnmounted, shallowRef, watch} from 'vue';
import {state} from '../state';
import {HttpProblem} from '../transport/http';
import {request} from '../shell/personaTransport';
import {validateUiSchemaCatalog, type UiSchemaV2} from '../transport/apiClient';

type Operation = {key: string; path: string; write: boolean; example: object};
type Wizard = UiSchemaV2 & {operations: Record<string, Operation>};

export type BatchFeedStatus =
  | 'idle'
  | 'empty_response'
  | 'has_more'
  | 'end_of_feed'
  | 'inconsistent_cursor'
  | 'forbidden'
  | 'error';

export interface AccountMappingEdit {
  readonly target: string;
  readonly sourceClass: string;
  readonly targetClass: string;
}

export interface BatchRow {
  readonly id: string;
  readonly raw: string;
}

export interface ParsedBatchPage {
  readonly batchId: string;
  readonly rows: readonly BatchRow[];
  readonly accounts: readonly string[];
  readonly missingFiles: readonly string[];
  readonly after: string | null;
  readonly feedStatus: BatchFeedStatus;
  readonly statusMessage: string;
}

export interface PersistedMigrationState {
  readonly orgId: string;
  readonly batchId: string;
  readonly runId: string;
  readonly donorId: string;
  readonly step: string;
  readonly after: string | null;
  readonly feedStatus: BatchFeedStatus;
  readonly loadedRowCount: number;
  readonly accounts: readonly string[];
  readonly savedEdits: Record<string, AccountMappingEdit>;
  readonly missingFiles: readonly string[];
  readonly lastStopReason: string;
  readonly reconciliationPassed: boolean;
  readonly profileDecisionApproved: boolean;
}

export interface MappingGap {
  readonly account: string;
  readonly field: 'target' | 'sourceClass' | 'targetClass';
}

const STORAGE_PREFIX = 'aifina:migration-wizard:';
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const REQUIRED_ROLES = ['CONTROL_OSV', 'COA_CUSTOM'] as const;

function storageKey(orgId: string): string {
  return `${STORAGE_PREFIX}${(orgId || 'default').trim()}`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function safeId(raw: unknown): string {
  return typeof raw === 'string' && SAFE_ID_RE.test(raw.trim()) ? raw.trim() : '';
}

function readBatchIdFromUrl(): string {
  if (typeof window === 'undefined') return '';
  const params = new URLSearchParams(window.location.search);
  return safeId(params.get('batchId') ?? params.get('batch'));
}

function writeBatchRoute(batchId: string, step: string): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  if (batchId) url.searchParams.set('batchId', batchId);
  else url.searchParams.delete('batchId');
  if (step) url.searchParams.set('step', step);
  else url.searchParams.delete('step');
  window.history.replaceState(window.history.state, '', `${url.pathname}${url.search}${url.hash}`);
}

export function loadPersistedMigration(
  orgId: string,
  storage: Storage | undefined = globalThis.sessionStorage,
): PersistedMigrationState | null {
  try {
    const raw = storage?.getItem(storageKey(orgId));
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!isRecord(parsed)) return null;
    const storedOrg = typeof parsed['orgId'] === 'string' ? parsed['orgId'].trim() : '';
    if (orgId && storedOrg && storedOrg !== orgId.trim()) return null;
    const rawEdits = isRecord(parsed['savedEdits']) ? parsed['savedEdits'] : {};
    const savedEdits: Record<string, AccountMappingEdit> = {};
    for (const [acct, val] of Object.entries(rawEdits)) {
      if (!isRecord(val)) continue;
      savedEdits[acct] = {
        target: typeof val['target'] === 'string' ? val['target'] : '',
        sourceClass: typeof val['sourceClass'] === 'string' ? val['sourceClass'] : '',
        targetClass: typeof val['targetClass'] === 'string' ? val['targetClass'] : '',
      };
    }
    const rawAccounts = Array.isArray(parsed['accounts'])
      ? parsed['accounts'].filter((x): x is string => typeof x === 'string' && x.trim().length > 0)
      : [];
    const rawMissing = Array.isArray(parsed['missingFiles'])
      ? parsed['missingFiles'].filter((x): x is string => typeof x === 'string' && x.trim().length > 0)
      : [];
    const afterVal = typeof parsed['after'] === 'string' && parsed['after'].trim()
      ? parsed['after'].trim()
      : null;
    const rawFeed = parsed['feedStatus'];
    const feedStatus: BatchFeedStatus =
      rawFeed === 'empty_response' || rawFeed === 'has_more' || rawFeed === 'end_of_feed'
      || rawFeed === 'inconsistent_cursor' || rawFeed === 'forbidden' || rawFeed === 'error'
        ? rawFeed
        : 'idle';
    return {
      orgId: storedOrg || orgId.trim(),
      batchId: safeId(parsed['batchId']),
      runId: safeId(parsed['runId']),
      donorId: safeId(parsed['donorId']),
      step: typeof parsed['step'] === 'string' ? parsed['step'] : '',
      after: afterVal,
      feedStatus,
      loadedRowCount: typeof parsed['loadedRowCount'] === 'number' && Number.isSafeInteger(parsed['loadedRowCount']) && parsed['loadedRowCount'] >= 0
        ? parsed['loadedRowCount']
        : 0,
      accounts: rawAccounts,
      savedEdits,
      missingFiles: rawMissing,
      lastStopReason: typeof parsed['lastStopReason'] === 'string' ? parsed['lastStopReason'] : '',
      reconciliationPassed: parsed['reconciliationPassed'] === true,
      profileDecisionApproved: parsed['profileDecisionApproved'] === true,
    };
  } catch {
    return null;
  }
}

export function savePersistedMigration(
  orgId: string,
  snapshot: PersistedMigrationState,
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  try {
    storage?.setItem(storageKey(orgId), JSON.stringify({...snapshot, orgId: orgId.trim()}));
  } catch {
    // Ignore privacy-mode or quota storage errors.
  }
}

export function clearPersistedMigration(
  orgId: string,
  storage: Storage | undefined = globalThis.sessionStorage,
): void {
  try {
    storage?.removeItem(storageKey(orgId));
  } catch {
    // Ignore storage errors.
  }
}

export function classifyBatchPageResponse(
  raw: unknown,
  requestedBatchId: string,
  sentAfter: string | null,
  priorRowCount: number,
): ParsedBatchPage | {readonly mismatch: true; readonly reason: string} {
  const payload = isRecord(raw) && isRecord(raw['data']) ? raw['data'] : (isRecord(raw) ? raw : {});
  const respBatchId = typeof payload['batchId'] === 'string' ? payload['batchId'].trim() : '';
  if (respBatchId && requestedBatchId && respBatchId !== requestedBatchId) {
    return {mismatch: true, reason: 'Сервер вернул другую партию. Доступ к чужим данным закрыт.'};
  }
  const rawRows = Array.isArray(payload['rows']) ? payload['rows'] : [];
  const rows: BatchRow[] = [];
  const accounts: string[] = [];
  const seenAccounts = new Set<string>();
  for (const item of rawRows) {
    if (!isRecord(item)) continue;
    const id = typeof item['id'] === 'string' ? item['id'] : '';
    const rowRaw = typeof item['raw'] === 'string' ? item['raw'] : '';
    if (!id || !rowRaw) continue;
    rows.push({id, raw: rowRaw});
    try {
      const parsed: unknown = JSON.parse(rowRaw);
      if (isRecord(parsed) && parsed['role'] === 'CONTROL_OSV' && typeof parsed['account'] === 'string') {
        const acct = parsed['account'].trim();
        if (acct && !seenAccounts.has(acct)) {
          seenAccounts.add(acct);
          accounts.push(acct);
        }
      }
    } catch {
      // Malformed row JSON is skipped safely without inventing account classes.
    }
  }
  const afterVal = typeof payload['after'] === 'string' && payload['after'].trim()
    ? payload['after'].trim()
    : null;
  const rawMissing = Array.isArray(payload['missingFiles'])
    ? payload['missingFiles'].filter((x): x is string => typeof x === 'string' && x.trim().length > 0)
    : [];

  if (sentAfter !== null && afterVal !== null && afterVal === sentAfter) {
    return {
      batchId: respBatchId || requestedBatchId,
      rows,
      accounts,
      missingFiles: rawMissing,
      after: afterVal,
      feedStatus: 'inconsistent_cursor',
      statusMessage: 'Курсор выдачи не продвинулся. Переход заблокирован (передать причину в F36–45).',
    };
  }
  if (afterVal !== null) {
    return {
      batchId: respBatchId || requestedBatchId,
      rows,
      accounts,
      missingFiles: rawMissing,
      after: afterVal,
      feedStatus: 'has_more',
      statusMessage: `Неполная выдача: есть продолжение (after=${afterVal}).`,
    };
  }
  if (rows.length === 0 && sentAfter === null && priorRowCount === 0) {
    return {
      batchId: respBatchId || requestedBatchId,
      rows,
      accounts,
      missingFiles: rawMissing,
      after: null,
      feedStatus: 'empty_response',
      statusMessage: 'Пустой ответ сервера: строки партии не получены (не конец выдачи).',
    };
  }
  return {
    batchId: respBatchId || requestedBatchId,
    rows,
    accounts,
    missingFiles: rawMissing,
    after: null,
    feedStatus: 'end_of_feed',
    statusMessage: 'Конец выдачи подтверждён.',
  };
}

export function findFirstMappingGap(
  accounts: readonly string[],
  edits: Readonly<Record<string, AccountMappingEdit>>,
): MappingGap | null {
  for (const account of accounts) {
    const entry = edits[account];
    if (!entry || !entry.sourceClass.trim()) return {account, field: 'sourceClass'};
    if (!entry.targetClass.trim()) return {account, field: 'targetClass'};
    if (!entry.target.trim()) return {account, field: 'target'};
  }
  return null;
}

function detectMissingRolesFromError(error: unknown): string[] {
  const missing: string[] = [];
  if (error instanceof HttpProblem) {
    for (const v of error.violations) {
      for (const role of REQUIRED_ROLES) {
        if ((v.field.includes(role) || v.code.includes(role) || v.message.includes(role)) && !missing.includes(role)) {
          missing.push(role);
        }
      }
      if (missing.length === 0 && /missing_required_role|missing_required_file|ведомост/i.test(`${v.code} ${v.message}`)) {
        missing.push(v.field || 'CONTROL_OSV');
      }
    }
    if (missing.length > 0) return missing;
  }
  const msg = error instanceof Error ? error.message : String(error);
  for (const role of REQUIRED_ROLES) {
    if (msg.includes(role)) missing.push(role);
  }
  if (missing.length === 0 && /missing_required_role|missing_required_file|missing accounting donor role|ведомост|missing.*file/i.test(msg)) {
    missing.push('CONTROL_OSV');
  }
  return missing;
}

export const MigrationWizardSlot = defineComponent((props: {
  orgId?: string | undefined;
  initialBatchId?: string | undefined;
}) => {
  const orgId = () => (props.orgId ?? '').trim();
  const initialSaved = loadPersistedMigration(orgId());
  const urlBatchId = safeId(props.initialBatchId) || readBatchIdFromUrl();
  const startingBatch = urlBatchId || initialSaved?.batchId || '';
  const sameBatchAsSaved = Boolean(startingBatch && initialSaved?.batchId === startingBatch);

  const [schemaRef, setSchema] = state<Wizard | undefined>(undefined);
  const [stepRef, select] = state(sameBatchAsSaved ? (initialSaved?.step || '') : '');
  const [inputRef, edit] = state('');
  const [resultRef, show] = state('');
  const [busyRef, setBusy] = state(false);
  const retryKey = shallowRef('');

  const [batchIdRef, setBatchId] = state(startingBatch);
  const [runIdRef, setRunId] = state(sameBatchAsSaved ? (initialSaved?.runId ?? '') : '');
  const [donorIdRef, setDonorId] = state(sameBatchAsSaved ? (initialSaved?.donorId ?? '') : '');
  const [afterRef, setAfter] = state<string | null>(sameBatchAsSaved ? (initialSaved?.after ?? null) : null);
  const [feedStatusRef, setFeedStatus] = state<BatchFeedStatus>(sameBatchAsSaved ? (initialSaved?.feedStatus ?? 'idle') : 'idle');
  const [feedMessageRef, setFeedMessage] = state('');
  const [loadedRowCountRef, setLoadedRowCount] = state(sameBatchAsSaved ? (initialSaved?.loadedRowCount ?? 0) : 0);
  const [accountsRef, setAccounts] = state<readonly string[]>(sameBatchAsSaved ? (initialSaved?.accounts ?? []) : []);
  const [savedEditsRef, setSavedEdits] = state<Record<string, AccountMappingEdit>>(
    sameBatchAsSaved ? {...(initialSaved?.savedEdits ?? {})} : {},
  );
  const [missingFilesRef, setMissingFiles] = state<readonly string[]>(
    sameBatchAsSaved ? (initialSaved?.missingFiles ?? []) : [],
  );
  const [stopReasonRef, setStopReason] = state(sameBatchAsSaved ? (initialSaved?.lastStopReason ?? '') : '');
  const [reconciliationPassedRef, setReconciliationPassed] = state(
    sameBatchAsSaved ? (initialSaved?.reconciliationPassed ?? false) : false,
  );
  const [profileApprovedRef, setProfileApproved] = state(
    sameBatchAsSaved ? (initialSaved?.profileDecisionApproved ?? false) : false,
  );
  const hostRef = shallowRef<HTMLElement | null>(null);
  let active = true;
  let verifyEpoch = 0;

  function persist(override?: Partial<PersistedMigrationState>) {
    savePersistedMigration(orgId(), {
      orgId: orgId(),
      batchId: batchIdRef.value,
      runId: runIdRef.value,
      donorId: donorIdRef.value,
      step: stepRef.value,
      after: afterRef.value,
      feedStatus: feedStatusRef.value,
      loadedRowCount: loadedRowCountRef.value,
      accounts: accountsRef.value,
      savedEdits: savedEditsRef.value,
      missingFiles: missingFilesRef.value,
      lastStopReason: stopReasonRef.value,
      reconciliationPassed: reconciliationPassedRef.value,
      profileDecisionApproved: profileApprovedRef.value,
      ...override,
    });
  }

  function closeUnauthorizedBatch(reason: string, isForbidden: boolean) {
    setAccounts([]);
    setSavedEdits({});
    setAfter(null);
    setLoadedRowCount(0);
    setFeedStatus(isForbidden ? 'forbidden' : 'error');
    setFeedMessage(reason);
    setStopReason(reason);
    setReconciliationPassed(false);
    setProfileApproved(false);
    persist({
      accounts: [],
      savedEdits: {},
      after: null,
      loadedRowCount: 0,
      feedStatus: isForbidden ? 'forbidden' : 'error',
      lastStopReason: reason,
      reconciliationPassed: false,
      profileDecisionApproved: false,
    });
  }

  async function verifyAndLoadBatch(targetBatchId: string, sentAfter: string | null = null) {
    const cleanBatch = safeId(targetBatchId);
    if (!cleanBatch) return;
    const epoch = ++verifyEpoch;
    const currentOrg = orgId();
    const isFreshBatch = cleanBatch !== batchIdRef.value;
    if (isFreshBatch) {
      setBatchId(cleanBatch);
      setAccounts([]);
      setSavedEdits({});
      setAfter(null);
      setLoadedRowCount(0);
      setMissingFiles([]);
      setReconciliationPassed(false);
      setProfileApproved(false);
    }
    setBusy(true);
    setStopReason('');
    writeBatchRoute(cleanBatch, stepRef.value || 'batch');
    try {
      const priorRows = isFreshBatch || sentAfter === null ? 0 : loadedRowCountRef.value;
      const raw = await request<unknown>('migration/reconciliation', {
        batchId: cleanBatch,
        after: sentAfter,
      });
      if (!active || epoch !== verifyEpoch || orgId() !== currentOrg) return;
      const parsed = classifyBatchPageResponse(raw, cleanBatch, sentAfter, priorRows);
      if ('mismatch' in parsed) {
        closeUnauthorizedBatch(parsed.reason, true);
        return;
      }
      const mergedAccounts = sentAfter === null
        ? parsed.accounts
        : [...new Set([...accountsRef.value, ...parsed.accounts])];
      const nextRowCount = sentAfter === null ? parsed.rows.length : loadedRowCountRef.value + parsed.rows.length;
      setAccounts(mergedAccounts);
      setLoadedRowCount(nextRowCount);
      setAfter(parsed.after);
      setFeedStatus(parsed.feedStatus);
      setFeedMessage(parsed.statusMessage);
      if (parsed.missingFiles.length > 0) {
        setMissingFiles(parsed.missingFiles);
        setStopReason(`Недостающие обязательные файлы: ${parsed.missingFiles.join(', ')}.`);
      } else {
        setMissingFiles([]);
      }
      if (parsed.feedStatus === 'empty_response' || parsed.feedStatus === 'inconsistent_cursor') {
        setStopReason(parsed.statusMessage);
      }
      persist({
        batchId: cleanBatch,
        accounts: mergedAccounts,
        loadedRowCount: nextRowCount,
        after: parsed.after,
        feedStatus: parsed.feedStatus,
        missingFiles: parsed.missingFiles,
        lastStopReason: parsed.missingFiles.length > 0
          ? `Недостающие обязательные файлы: ${parsed.missingFiles.join(', ')}.`
          : (parsed.feedStatus === 'empty_response' || parsed.feedStatus === 'inconsistent_cursor' ? parsed.statusMessage : ''),
      });
    } catch (error) {
      if (!active || epoch !== verifyEpoch || orgId() !== currentOrg) return;
      if (error instanceof HttpProblem && (error.status === 401 || error.status === 403 || error.status === 404)) {
        const ref = error.requestId ? ` · Код обращения: ${error.requestId}` : '';
        closeUnauthorizedBatch(
          `Нет доступа к партии ${cleanBatch} (${error.code || `HTTP ${error.status}`})${ref}. Чужая или отозванная партия закрыта.`,
          true,
        );
        return;
      }
      const missing = detectMissingRolesFromError(error);
      if (missing.length > 0) {
        const msg = `Не хватает обязательных файлов пакета: ${missing.join(', ')}. Дополните выгрузку.`;
        setMissingFiles(missing);
        setStopReason(msg);
        setFeedStatus('error');
        setFeedMessage(msg);
        persist({missingFiles: missing, lastStopReason: msg, feedStatus: 'error'});
        return;
      }
      const errMsg = `Не удалось проверить партию ${cleanBatch}: ${String(error)}. Сохранены запуск и правки.`;
      setFeedStatus('error');
      setFeedMessage(errMsg);
      setStopReason(errMsg);
      persist({feedStatus: 'error', lastStopReason: errMsg});
    } finally {
      if (active && epoch === verifyEpoch) setBusy(false);
    }
  }

  function updateMappingEdit(account: string, patch: Partial<AccountMappingEdit>) {
    const prev = savedEditsRef.value[account] ?? {target: account, sourceClass: '', targetClass: ''};
    const next = {
      ...savedEditsRef.value,
      [account]: {...prev, ...patch},
    };
    setSavedEdits(next);
    persist({savedEdits: next});
  }

  async function continueToFirstGap() {
    if (missingFilesRef.value.length > 0) {
      select('batch');
      setStopReason(`Недостающие обязательные файлы: ${missingFilesRef.value.join(', ')}.`);
      writeBatchRoute(batchIdRef.value, 'batch');
      persist({step: 'batch'});
      return;
    }
    const gap = findFirstMappingGap(accountsRef.value, savedEditsRef.value);
    if (gap) {
      select('confirm');
      writeBatchRoute(batchIdRef.value, 'confirm');
      persist({step: 'confirm'});
      await nextTick();
      const selector = gap.field === 'sourceClass'
        ? `[data-af-mapping-source="${CSS.escape(gap.account)}"]`
        : gap.field === 'targetClass'
          ? `[data-af-mapping-target-class="${CSS.escape(gap.account)}"]`
          : `[data-af-mapping-target="${CSS.escape(gap.account)}"]`;
      hostRef.value?.querySelector<HTMLInputElement>(selector)?.focus();
      return;
    }
    if (feedStatusRef.value === 'has_more' && afterRef.value) {
      await verifyAndLoadBatch(batchIdRef.value, afterRef.value);
      return;
    }
    select('reconciliation');
    writeBatchRoute(batchIdRef.value, 'reconciliation');
    persist({step: 'reconciliation'});
  }

  request<Wizard>('ui/screens/migration.wizard').then(s => {
    validateUiSchemaCatalog(s);
    if (!active) return;
    setSchema(s);
    if (startingBatch) {
      void verifyAndLoadBatch(startingBatch, null);
    }
  }).catch(error => {
    if (active) show(String(error));
  });

  watch(() => props.orgId, nextOrg => {
    verifyEpoch++;
    const cleanOrg = (nextOrg ?? '').trim();
    const saved = loadPersistedMigration(cleanOrg);
    setBatchId(saved?.batchId ?? '');
    setRunId(saved?.runId ?? '');
    setDonorId(saved?.donorId ?? '');
    setStepOrClear(saved?.step ?? '');
    setAfter(saved?.after ?? null);
    setLoadedRowCount(saved?.loadedRowCount ?? 0);
    setFeedStatus(saved?.feedStatus ?? 'idle');
    setFeedMessage('');
    setAccounts(saved?.accounts ?? []);
    setSavedEdits(saved?.savedEdits ? {...saved.savedEdits} : {});
    setMissingFiles(saved?.missingFiles ?? []);
    setStopReason(saved?.lastStopReason ?? '');
    setReconciliationPassed(saved?.reconciliationPassed ?? false);
    setProfileApproved(saved?.profileDecisionApproved ?? false);
    if (saved?.batchId) {
      void verifyAndLoadBatch(saved.batchId, null);
    }
  });

  function setStepOrClear(next: string) {
    select(next);
  }

  onUnmounted(() => { active = false; });

  return () => {
    const schema = schemaRef.value;
    const step = stepRef.value;
    const input = inputRef.value;
    const result = resultRef.value;
    const busy = busyRef.value;
    const batchId = batchIdRef.value;
    const after = afterRef.value;
    const feedStatus = feedStatusRef.value;
    const accounts = accountsRef.value;
    const savedEdits = savedEditsRef.value;
    const missingFiles = missingFilesRef.value;
    const stopReason = stopReasonRef.value;
    const firstGap = findFirstMappingGap(accounts, savedEdits);
    const workspaceAllowed =
      feedStatus === 'end_of_feed'
      && missingFiles.length === 0
      && firstGap === null
      && reconciliationPassedRef.value
      && profileApprovedRef.value;
    const operation = schema?.operations[step];

    function selectStep(id: string) {
      select(id);
      const rawExample = schema?.operations[id]?.example;
      const populated = isRecord(rawExample)
        ? {
          ...rawExample,
          ...(batchId && 'batchId' in rawExample ? {batchId} : {}),
          ...(runIdRef.value && 'runId' in rawExample ? {runId: runIdRef.value} : {}),
          ...(donorIdRef.value && 'donorId' in rawExample ? {donorId: donorIdRef.value} : {}),
          ...(id === 'batch' && 'after' in rawExample ? {after} : {}),
        }
        : rawExample;
      edit(JSON.stringify(populated, null, 2));
      show('');
      retryKey.value = '';
      if (batchId) {
        writeBatchRoute(batchId, id);
        persist({step: id});
      }
    }

    async function submit() {
      if (!operation || busy) return;
      setBusy(true);
      try {
        const data: unknown = JSON.parse(input);
        if (!data || typeof data !== 'object' || Array.isArray(data)) {
          throw new Error('Expected a JSON object');
        }
        const rec = data as Record<string, unknown>;
        if (typeof rec['batchId'] === 'string' && rec['batchId'].trim()) {
          const nextBatch = safeId(rec['batchId']);
          if (nextBatch && nextBatch !== batchId) {
            setBatchId(nextBatch);
            setAccounts([]);
            setSavedEdits({});
            setAfter(null);
            setLoadedRowCount(0);
          }
        }
        if (typeof rec['runId'] === 'string' && rec['runId'].trim()) {
          setRunId(safeId(rec['runId']));
        }
        if (typeof rec['donorId'] === 'string' && rec['donorId'].trim()) {
          setDonorId(safeId(rec['donorId']));
        }
        if (operation.write) retryKey.value ||= crypto.randomUUID();
        const response = await request<unknown>(operation.path, data, operation.write ? retryKey.value : undefined);
        show(JSON.stringify(response, null, 2));
        if (operation.path === 'migration/reconciliation' && typeof rec['batchId'] === 'string' && rec['batchId'].trim()) {
          const targetBatch = safeId(rec['batchId']);
          const sentAfter = typeof rec['after'] === 'string' && rec['after'].trim() ? rec['after'].trim() : null;
          const parsed = classifyBatchPageResponse(response, targetBatch, sentAfter, sentAfter ? loadedRowCountRef.value : 0);
          if ('mismatch' in parsed) {
            closeUnauthorizedBatch(parsed.reason, true);
          } else {
            const mergedAccounts = sentAfter === null
              ? parsed.accounts
              : [...new Set([...accountsRef.value, ...parsed.accounts])];
            const nextRowCount = sentAfter === null ? parsed.rows.length : loadedRowCountRef.value + parsed.rows.length;
            setAccounts(mergedAccounts);
            setLoadedRowCount(nextRowCount);
            setAfter(parsed.after);
            setFeedStatus(parsed.feedStatus);
            setFeedMessage(parsed.statusMessage);
            persist({
              batchId: targetBatch,
              accounts: mergedAccounts,
              loadedRowCount: nextRowCount,
              after: parsed.after,
              feedStatus: parsed.feedStatus,
            });
          }
        }
      } catch (error) {
        const missing = detectMissingRolesFromError(error);
        if (missing.length > 0) {
          const msg = `Не хватает обязательных файлов пакета: ${missing.join(', ')}.`;
          setMissingFiles(missing);
          setStopReason(msg);
          persist({missingFiles: missing, lastStopReason: msg});
        }
        show(String(error));
      } finally {
        setBusy(false);
      }
    }

    return <section ref={hostRef} data-af-migration-wizard="1">
      <h1>{schema?.title}</h1>
      {batchId && <div data-af-migration-resume-bar="1">
        <p data-af-migration-batch-id={batchId}>Партия: {batchId}</p>
        <p data-af-migration-feed-status={feedStatus} role="status">
          {feedMessageRef.value || (
            feedStatus === 'has_more' && after
              ? `Неполная выдача: after=${after}`
              : feedStatus === 'empty_response'
                ? 'Пустой ответ сервера (не конец выдачи)'
                : feedStatus === 'end_of_feed'
                  ? 'Конец выдачи подтверждён'
                  : feedStatus === 'forbidden'
                    ? 'Нет доступа к партии'
                    : 'Ожидание проверки партии'
          )}
        </p>
        {missingFiles.length > 0 && <p role="alert" data-af-migration-missing-files={missingFiles.join(',')}>
          Недостающие обязательные файлы: {missingFiles.join(', ')}
        </p>}
        {stopReason && <p role="alert" data-af-migration-stop="1">
          Причина остановки (F36–45): {stopReason}
        </p>}
        <div>
          <button type="button" disabled={busy} data-af-migration-continue onClick={() => void continueToFirstGap()}>
            Продолжить
          </button>
          <button type="button" disabled={busy} data-af-migration-recheck onClick={() => void verifyAndLoadBatch(batchId, null)}>
            Повторить проверку
          </button>
          <button type="button" disabled={!workspaceAllowed} data-af-migration-enter-workspace>
            Перейти в рабочее пространство
          </button>
          {!workspaceAllowed && <span data-af-migration-workspace-gate="closed">
            Рабочий переход закрыт до сверки F42 и отдельного решения по профилю.
          </span>}
        </div>
      </div>}
      {accounts.length > 0 && <section data-af-migration-mappings="1" aria-label="Сопоставление счетов">
        <h2>Сопоставление счетов</h2>
        {firstGap && <p data-af-migration-first-gap={firstGap.account}>
          Первый пробел: счёт {firstGap.account} ({firstGap.field})
        </p>}
        {accounts.map(account => {
          const entry = savedEdits[account] ?? {target: account, sourceClass: '', targetClass: ''};
          return <div key={account} data-af-mapping-row={account}>
            <span>Счёт {account}</span>
            <label>Целевой счёт
              <input data-af-mapping-target={account} value={entry.target} disabled={busy}
                onInput={e => updateMappingEdit(account, {target: (e.target as HTMLInputElement).value})}/>
            </label>
            <label>Исходный класс
              <input data-af-mapping-source={account} value={entry.sourceClass} disabled={busy}
                onInput={e => updateMappingEdit(account, {sourceClass: (e.target as HTMLInputElement).value})}/>
            </label>
            <label>Целевой класс
              <input data-af-mapping-target-class={account} value={entry.targetClass} disabled={busy}
                onInput={e => updateMappingEdit(account, {targetClass: (e.target as HTMLInputElement).value})}/>
            </label>
          </div>;
        })}
      </section>}
      <nav>{schema?.root.children?.map(node =>
        <button key={node.id} disabled={busy} onClick={() => selectStep(node.id)}>
          {node.title}
        </button>
      )}</nav>
      {operation && <form onSubmit={event => { event.preventDefault(); void submit(); }}>
        <label>Request JSON
          <textarea rows={10} value={input} disabled={busy} onInput={event => {
            edit((event.target as HTMLTextAreaElement).value);
            retryKey.value = '';
          }}/>
        </label>
        <button disabled={busy}>{operation.write ? 'Submit' : 'Read'}</button>
      </form>}
      <pre aria-live="polite">{result}</pre>
    </section>;
  };
}, {props: ['orgId', 'initialBatchId']});
