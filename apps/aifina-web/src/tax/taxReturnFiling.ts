import { computed, ref, shallowRef } from 'vue';
import { createTaxReturnReceiptsState } from './taxReturnReceipts';
import {
  TAX_FILING_CLIENT_VERSION,
  TAX_MSG_ARCHIVE_DENIED,
  TAX_MSG_ASSISTANT_FORBIDDEN,
  TAX_MSG_BAD_AUTHORITY,
  TAX_MSG_BINDING_MISMATCH,
  TAX_MSG_CONSENT_INVALIDATED,
  TAX_MSG_EXPORT_DISABLED,
  TAX_MSG_FORBIDDEN,
  TAX_MSG_INCOMPLETE_PARTS,
  TAX_MSG_INSTALLER_CANNOT_PUBLISH,
  TAX_MSG_KS_REFUSAL,
  TAX_MSG_MANDATE_REVOKED,
  TAX_MSG_MISSING_HUMAN_PROOF,
  TAX_MSG_NO_SIGNER,
  TAX_MSG_OLD_CLIENT,
  TAX_MSG_ORG_MISMATCH,
  TAX_MSG_QUEUED_ONLY,
  TAX_MSG_SELECT_CERT,
  TAX_MSG_STALE_RULE,
  TAX_MSG_SUBMIT_DISABLED,
  TAX_MSG_UNKNOWN_OUTCOME,
  TaxFilingProblem,
  generateTaxId,
  isAuthorityCode,
  isClientReadAllowed,
  isClientWriteAllowed,
  isSha256Hex,
  isTaxId,
  writeTaxFilingRoute,
  type TaxFailureKind,
  type TaxFilingTab,
  type TaxOutboxRow,
  type TaxReceiptHistoryItem,
  type TaxReturnArchiveSummary,
  type TaxReturnCertificate,
  type TaxReturnControlIssue,
  type TaxReturnExportArtifact,
  type TaxReturnFilingPort,
  type TaxReturnPendingSubmission,
  type TaxReturnPrepareContext,
  type TaxReturnReceiptLookup,
  type TaxReturnRegisterLink,
  type TaxReturnRouteState,
  type TaxReturnScope,
  type TaxReturnSignedPayload,
  type TaxReturnSignerPort,
  type TaxReturnSnapshotItem,
} from './taxReturnTypes';

export type TaxReturnFilingController = ReturnType<typeof createTaxReturnFilingController>;

function classifyFailure(err: unknown): {
  kind: TaxFailureKind;
  code: string;
  message: string;
  supportRef: string;
  issues: readonly TaxReturnControlIssue[];
  missingParts: readonly string[];
} {
  if (err instanceof TaxFilingProblem) {
    if (err.code === 'aifina.authz.org_mismatch') {
      return { kind: 'org_mismatch', code: err.code, message: err.message || TAX_MSG_ORG_MISMATCH, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.status === 401 || err.status === 403 || err.code.startsWith('aifina.authz.') || err.code.startsWith('aifina.auth.')) {
      return {
        kind: err.code.includes('installer') ? 'installer_denied' : 'forbidden',
        code: err.code,
        message: err.code.includes('installer') ? TAX_MSG_INSTALLER_CANNOT_PUBLISH : err.message || TAX_MSG_FORBIDDEN,
        supportRef: err.supportRef,
        issues: err.issues,
        missingParts: err.missingParts,
      };
    }
    if (err.status === 426 || err.code === 'aifina.contract.incompatible_version') {
      return { kind: 'incompatible_client', code: err.code, message: err.message || TAX_MSG_OLD_CLIENT, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.code === 'aifina.tax.ks_critical_refusal' || err.status === 422) {
      return { kind: 'ks_critical_refusal', code: err.code, message: err.message || TAX_MSG_KS_REFUSAL, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.code === 'aifina.tax.incomplete_parts' || err.missingParts.length > 0) {
      return { kind: 'incomplete_parts', code: err.code || 'aifina.tax.incomplete_parts', message: err.message || TAX_MSG_INCOMPLETE_PARTS, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.code === 'aifina.tax.return_binding_mismatch' || err.status === 409) {
      return { kind: 'binding_mismatch', code: err.code, message: err.message || TAX_MSG_BINDING_MISMATCH, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.code.includes('stale') || err.code.includes('rule_not_applicable') || err.code.includes('channel_expired')) {
      return { kind: 'stale_rule', code: err.code, message: err.message || TAX_MSG_STALE_RULE, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.code === 'aifina.crypto.provider_unavailable') {
      return { kind: 'no_signer', code: err.code, message: err.message || TAX_MSG_NO_SIGNER, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.status === 503) {
      return { kind: 'unavailable', code: err.code, message: err.message || TAX_MSG_EXPORT_DISABLED, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.status === 400) {
      return { kind: 'validation', code: err.code, message: err.message, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    if (err.retryable || err.status === 0 || err.status >= 500 || err.status === 408) {
      return { kind: 'unknown_outcome', code: err.code, message: err.message || TAX_MSG_UNKNOWN_OUTCOME, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
    }
    return { kind: 'validation', code: err.code, message: err.message, supportRef: err.supportRef, issues: err.issues, missingParts: err.missingParts };
  }
  return {
    kind: 'unknown_outcome',
    code: 'aifina.transport.network_error',
    message: TAX_MSG_UNKNOWN_OUTCOME,
    supportRef: '',
    issues: [],
    missingParts: [],
  };
}

function sameIdentity(a: TaxReturnScope, b: TaxReturnScope): boolean {
  return (
    a.orgId === b.orgId &&
    a.actorId === b.actorId &&
    a.roleId === b.roleId &&
    a.permissionVersion === b.permissionVersion
  );
}

/**
 * State container for tax return export (J28b), explicit signing (J29b),
 * and queued submission with Q2 recovery (J29d).
 * Lives in shell scope outside destroyed panel components so pending/unknown_outcome
 * state survives resize, panel close, tab switching, and focus return.
 */
export function createTaxReturnFilingController(opts: {
  port: TaxReturnFilingPort;
  signer: TaxReturnSignerPort;
  initialScope: TaxReturnScope;
  clockMs?: () => number;
}) {
  const clockMs = opts.clockMs ?? (() => Date.now());
  const scope = ref<TaxReturnScope>({ ...opts.initialScope });
  const activeTab = ref<TaxFilingTab>('export');
  const filterText = ref('');
  const selectedReturnId = ref('');
  const focusTargetKey = ref('');
  const activeDrilldown = shallowRef<TaxReturnRegisterLink | null>(null);

  const snapshots = shallowRef<readonly TaxReturnSnapshotItem[]>([]);
  const exportArtifact = shallowRef<TaxReturnExportArtifact | null>(null);
  const lastExportAttemptKey = ref('');
  const archiveSummary = shallowRef<TaxReturnArchiveSummary | null>(null);
  const archiveError = ref('');

  const prepareContext = shallowRef<TaxReturnPrepareContext | null>(null);
  const certificates = shallowRef<readonly TaxReturnCertificate[]>([]);
  const selectedCertThumbprint = ref('');
  const authorityCode = ref('7701');
  const signedPayload = shallowRef<TaxReturnSignedPayload | null>(null);

  const pendingSubmission = shallowRef<TaxReturnPendingSubmission | null>(null);
  const receiptLookup = shallowRef<TaxReturnReceiptLookup | null>(null);
  const lastAttemptKey = ref('');
  const lastSubmissionId = ref('');

  const busy = ref(false);
  const failureKind = ref<TaxFailureKind>('');
  const errorCode = ref('');
  const errorMessage = ref('');
  const supportRef = ref('');
  const controlIssues = shallowRef<readonly TaxReturnControlIssue[]>([]);
  const missingParts = shallowRef<readonly string[]>([]);
  const notice = ref('');
  const lastRecoverySeconds = ref<number | null>(null);

  let epoch = 0;
  let abortCtrl: AbortController | null = null;
  let signerRef = opts.signer;

  const receipts = createTaxReturnReceiptsState({
    port: opts.port,
    getScope: () => scope.value,
    onSyncRoute: (mode) => syncRoute(mode),
  });

  const isReadAllowed = computed(() => isClientReadAllowed(scope.value.clientVersion || TAX_FILING_CLIENT_VERSION));
  const isWriteAllowed = computed(() => isClientWriteAllowed(scope.value.clientVersion || TAX_FILING_CLIENT_VERSION));

  const filteredSnapshots = computed<readonly TaxReturnSnapshotItem[]>(() => {
    const q = filterText.value.trim().toLowerCase();
    if (!q) return snapshots.value;
    return snapshots.value.filter(
      (item) =>
        item.returnId.toLowerCase().includes(q) ||
        item.label.toLowerCase().includes(q) ||
        item.monthSlice.toLowerCase().includes(q) ||
        item.reportingPeriod.toLowerCase().includes(q) ||
        item.ruleRevision.toLowerCase().includes(q) ||
        item.state.toLowerCase().includes(q),
    );
  });

  const selectedSnapshot = computed<TaxReturnSnapshotItem | null>(
    () => snapshots.value.find((s) => s.returnId === selectedReturnId.value) ?? null,
  );

  function clearError(): void {
    failureKind.value = '';
    errorCode.value = '';
    errorMessage.value = '';
    supportRef.value = '';
    controlIssues.value = [];
    missingParts.value = [];
  }

  function applyError(err: unknown): void {
    const info = classifyFailure(err);
    failureKind.value = info.kind;
    errorCode.value = info.code;
    errorMessage.value = info.message;
    supportRef.value = info.supportRef;
    controlIssues.value = info.issues;
    missingParts.value = info.missingParts;
    if (info.kind === 'forbidden' || info.kind === 'org_mismatch') {
      clearSensitiveDetails(true);
    }
  }

  function clearSigningState(clearConsentNotice = false): void {
    prepareContext.value = null;
    certificates.value = [];
    selectedCertThumbprint.value = '';
    signedPayload.value = null;
    if (clearConsentNotice) notice.value = TAX_MSG_CONSENT_INVALIDATED;
  }

  function clearSensitiveDetails(keepPendingPointer = false): void {
    exportArtifact.value = null;
    archiveSummary.value = null;
    archiveError.value = '';
    activeDrilldown.value = null;
    clearSigningState(false);
    receipts.clearAll(keepPendingPointer);
    if (!keepPendingPointer) {
      snapshots.value = [];
      receiptLookup.value = null;
      pendingSubmission.value = null;
      lastExportAttemptKey.value = '';
      lastAttemptKey.value = '';
      lastSubmissionId.value = '';
      selectedReturnId.value = '';
    } else {
      snapshots.value = [];
      receiptLookup.value = null;
      lastExportAttemptKey.value = '';
      if (pendingSubmission.value && pendingSubmission.value.status === 'submitting') {
        pendingSubmission.value = {
          ...pendingSubmission.value,
          status: 'unknown_outcome',
          retryAllowed: false,
          note: TAX_MSG_UNKNOWN_OUTCOME,
        };
      }
    }
  }

  function cancelInFlight(): AbortSignal {
    abortCtrl?.abort();
    abortCtrl = new AbortController();
    return abortCtrl.signal;
  }

  function setSigner(next: TaxReturnSignerPort): void {
    signerRef = next;
  }

  function switchScope(next: TaxReturnScope, opts?: { preservePendingSameIdentity?: boolean }): void {
    const prev = scope.value;
    const identityChanged = !sameIdentity(prev, next);
    const expiredNow = next.sessionExpired && !prev.sessionExpired;
    scope.value = { ...next };

    if (!identityChanged && !expiredNow && next.canRead === prev.canRead && next.canExport === prev.canExport) {
      return;
    }
    epoch++;
    abortCtrl?.abort();
    abortCtrl = null;
    busy.value = false;
    const keepPointer = Boolean(opts?.preservePendingSameIdentity && !identityChanged && next.sessionExpired);
    clearSensitiveDetails(keepPointer);
    if (next.sessionExpired || !next.canRead) {
      clearError();
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
    } else if (identityChanged) {
      clearError();
      notice.value = '';
    }
  }

  function syncRoute(mode: 'push' | 'replace' = 'replace'): void {
    writeTaxFilingRoute(
      {
        view: activeTab.value,
        returnId: selectedReturnId.value,
        filter: filterText.value,
        attemptKey: pendingSubmission.value?.attemptKey || lastAttemptKey.value,
        submissionId: pendingSubmission.value?.submissionId || lastSubmissionId.value,
        focusKey: focusTargetKey.value,
      },
      mode,
    );
  }

  function setTab(tab: TaxFilingTab): void {
    activeTab.value = tab;
    syncRoute('push');
  }

  function setFilter(next: string): void {
    filterText.value = next;
    syncRoute('replace');
  }

  function selectReturn(returnId: string): void {
    if (selectedReturnId.value !== returnId) {
      selectedReturnId.value = returnId;
      exportArtifact.value = null;
      activeDrilldown.value = null;
      clearSigningState(Boolean(signedPayload.value));
      clearError();
    }
    focusTargetKey.value = returnId ? `row:${returnId}` : '';
    syncRoute('replace');
  }

  function openDrilldown(link: TaxReturnRegisterLink): void {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      failureKind.value = 'forbidden';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return;
    }
    focusTargetKey.value = `drill:${link.id}`;
    activeDrilldown.value = link;
  }

  function returnFromDrilldown(): void {
    const prev = activeDrilldown.value;
    activeDrilldown.value = null;
    focusTargetKey.value = prev ? `drill:${prev.id}` : selectedReturnId.value ? `row:${selectedReturnId.value}` : '';
  }

  function setAuthorityCode(next: string): void {
    const trimmed = next.trim();
    if (trimmed !== authorityCode.value) {
      authorityCode.value = trimmed;
      if (signedPayload.value) {
        signedPayload.value = null;
        notice.value = TAX_MSG_CONSENT_INVALIDATED;
      }
      if (prepareContext.value) {
        prepareContext.value = { ...prepareContext.value, authorityCode: trimmed };
      }
    }
  }

  function selectCertificate(thumbprint: string): void {
    const exists = certificates.value.find((c) => c.thumbprint === thumbprint);
    if (!exists || exists.revoked) {
      selectedCertThumbprint.value = '';
      signedPayload.value = null;
      return;
    }
    if (selectedCertThumbprint.value !== thumbprint) {
      selectedCertThumbprint.value = thumbprint;
      if (signedPayload.value) {
        signedPayload.value = null;
        notice.value = TAX_MSG_CONSENT_INVALIDATED;
      }
    }
  }

  async function loadSnapshots(): Promise<void> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      clearSensitiveDetails(false);
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return;
    }
    if (!isReadAllowed.value) {
      failureKind.value = 'incompatible_client';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = TAX_MSG_OLD_CLIENT;
      return;
    }
    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    busy.value = true;
    clearError();
    try {
      const list = await opts.port.listOutbox(callScope, signal);
      if (signal.aborted || callEpoch !== epoch) return;
      snapshots.value = list;
      if (selectedReturnId.value && !list.some((s) => s.returnId === selectedReturnId.value)) {
        exportArtifact.value = null;
        clearSigningState(false);
      }
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return;
      applyError(err);
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function exportSelectedReturn(input?: {
    returnId?: string;
    expectedContentSha256?: string;
    attemptKey?: string;
  }): Promise<boolean> {
    if (!scope.value.canRead || !scope.value.canExport || scope.value.sessionExpired) {
      clearSensitiveDetails(true);
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    const targetId = (input?.returnId ?? selectedReturnId.value).trim();
    const item = snapshots.value.find((s) => s.returnId === targetId) ?? null;
    if (!targetId) {
      failureKind.value = 'validation';
      errorMessage.value = 'Выберите версию декларации.';
      return false;
    }
    if (item?.missingParts && item.missingParts.length > 0) {
      exportArtifact.value = null;
      failureKind.value = 'incomplete_parts';
      errorCode.value = 'aifina.tax.incomplete_parts';
      errorMessage.value = TAX_MSG_INCOMPLETE_PARTS;
      missingParts.value = item.missingParts;
      return false;
    }
    const critical = (item?.controlIssues ?? []).filter((i) => i.severity === 'critical');
    if (critical.length > 0) {
      exportArtifact.value = null;
      failureKind.value = 'ks_critical_refusal';
      errorCode.value = 'aifina.tax.ks_critical_refusal';
      errorMessage.value = TAX_MSG_KS_REFUSAL;
      controlIssues.value = critical;
      return false;
    }
    if (item?.ruleStale) {
      exportArtifact.value = null;
      failureKind.value = 'stale_rule';
      errorCode.value = 'aifina.tax.rule_not_applicable';
      errorMessage.value = item.staleReason || TAX_MSG_STALE_RULE;
      return false;
    }
    const expectedSha = (input?.expectedContentSha256 ?? item?.contentSha256 ?? '').trim();
    const attemptKey = (input?.attemptKey ?? `exp-${targetId}-${clockMs()}`).trim();
    lastExportAttemptKey.value = attemptKey;
    selectedReturnId.value = targetId;

    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    const startedAt = clockMs();
    busy.value = true;
    clearError();
    try {
      const artifact = await opts.port.exportReturn(
        {
          scope: callScope,
          returnId: targetId,
          expectedContentSha256: expectedSha,
          attemptKey,
        },
        signal,
      );
      if (signal.aborted || callEpoch !== epoch) return false;
      if (artifact.aggregateId !== targetId || (expectedSha && artifact.contentSha256 !== expectedSha)) {
        exportArtifact.value = null;
        failureKind.value = 'binding_mismatch';
        errorCode.value = 'aifina.tax.return_binding_mismatch';
        errorMessage.value = TAX_MSG_BINDING_MISMATCH;
        return false;
      }
      exportArtifact.value = artifact;
      focusTargetKey.value = `artifact:${artifact.aggregateId}`;
      lastRecoverySeconds.value = Math.max(0, (clockMs() - startedAt) / 1000);
      syncRoute('replace');
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      exportArtifact.value = null;
      applyError(err);
      return false;
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function reconcileExport(attemptKey?: string): Promise<boolean> {
    const key = (attemptKey ?? lastExportAttemptKey.value).trim();
    if (!key) return false;
    if (!scope.value.canRead || !scope.value.canExport || scope.value.sessionExpired) {
      clearSensitiveDetails(true);
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    const startedAt = clockMs();
    busy.value = true;
    clearError();
    try {
      const artifact = await opts.port.reconcileExport({ scope: callScope, attemptKey: key }, signal);
      if (signal.aborted || callEpoch !== epoch) return false;
      if (!artifact) {
        notice.value = 'Сохранённой выгрузки по этому ключу не найдено.';
        return false;
      }
      exportArtifact.value = artifact;
      selectedReturnId.value = artifact.aggregateId;
      lastRecoverySeconds.value = Math.max(0, (clockMs() - startedAt) / 1000);
      notice.value = 'Выгрузка восстановлена по исходному ключу.';
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      exportArtifact.value = null;
      applyError(err);
      return false;
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function inspectArchive(docId?: string): Promise<boolean> {
    archiveSummary.value = null;
    archiveError.value = '';
    if (!scope.value.canReadArchive || scope.value.sessionExpired) {
      archiveError.value = TAX_MSG_ARCHIVE_DENIED;
      return false;
    }
    const targetDoc = (docId ?? scope.value.archiveDocumentId ?? '').trim();
    if (!targetDoc) {
      archiveError.value = TAX_MSG_ARCHIVE_DENIED;
      return false;
    }
    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    try {
      const summary = await opts.port.inspectArchive({ scope: callScope, documentId: targetDoc }, signal);
      if (signal.aborted || callEpoch !== epoch) return false;
      archiveSummary.value = summary;
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      archiveError.value = err instanceof TaxFilingProblem ? err.message : TAX_MSG_ARCHIVE_DENIED;
      return false;
    }
  }

  async function openPrepare(returnId?: string, overrideAuthorityCode?: string): Promise<boolean> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      clearSensitiveDetails(true);
      failureKind.value = 'forbidden';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    if (scope.value.isAssistantActor) {
      clearSigningState(false);
      failureKind.value = 'assistant_forbidden';
      errorCode.value = 'aifina.auth.ai_execution_forbidden';
      errorMessage.value = TAX_MSG_ASSISTANT_FORBIDDEN;
      return false;
    }
    if (!isWriteAllowed.value) {
      failureKind.value = 'incompatible_client';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = TAX_MSG_OLD_CLIENT;
      return false;
    }
    const targetId = (returnId ?? selectedReturnId.value).trim();
    const item = snapshots.value.find((s) => s.returnId === targetId) ?? null;
    if (!targetId) {
      failureKind.value = 'validation';
      errorMessage.value = 'Выберите проверенную версию декларации.';
      return false;
    }
    if (item && (item.status === 'FILED_LOCKED' || item.status === 'REJECTED')) {
      clearSigningState(false);
      failureKind.value = 'ks_critical_refusal';
      errorCode.value = 'aifina.tax.ks_critical_refusal';
      errorMessage.value =
        item.status === 'FILED_LOCKED'
          ? 'Историческая принятая декларация доступна только для чтения и не возвращается в подписание.'
          : TAX_MSG_KS_REFUSAL;
      return false;
    }
    if (item?.missingParts && item.missingParts.length > 0) {
      clearSigningState(false);
      failureKind.value = 'incomplete_parts';
      errorCode.value = 'aifina.tax.incomplete_parts';
      errorMessage.value = TAX_MSG_INCOMPLETE_PARTS;
      missingParts.value = item.missingParts;
      return false;
    }
    const critical = (item?.controlIssues ?? []).filter((i) => i.severity === 'critical');
    if (critical.length > 0) {
      clearSigningState(false);
      failureKind.value = 'ks_critical_refusal';
      errorCode.value = 'aifina.tax.ks_critical_refusal';
      errorMessage.value = TAX_MSG_KS_REFUSAL;
      controlIssues.value = critical;
      return false;
    }
    const office = (overrideAuthorityCode ?? authorityCode.value).trim();
    if (office && !isAuthorityCode(office)) {
      failureKind.value = 'validation';
      errorMessage.value = TAX_MSG_BAD_AUTHORITY;
      return false;
    }
    const expectedSha = item?.contentSha256 || exportArtifact.value?.contentSha256 || '';
    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    busy.value = true;
    clearError();
    signedPayload.value = null;
    selectedCertThumbprint.value = '';
    try {
      const ctx = await opts.port.prepareForSigning(
        {
          scope: callScope,
          returnId: targetId,
          expectedContentSha256: expectedSha,
          ...(office ? { authorityCode: office } : {}),
        },
        signal,
      );
      if (signal.aborted || callEpoch !== epoch) return false;
      if (ctx.aggregateId !== targetId || (expectedSha && ctx.contentSha256 !== expectedSha)) {
        clearSigningState(false);
        failureKind.value = 'binding_mismatch';
        errorCode.value = 'aifina.tax.return_binding_mismatch';
        errorMessage.value = TAX_MSG_BINDING_MISMATCH;
        return false;
      }
      if (ctx.status !== 'READY_FOR_SIGN') {
        clearSigningState(false);
        failureKind.value = 'ks_critical_refusal';
        errorCode.value = 'aifina.tax.ks_critical_refusal';
        errorMessage.value = TAX_MSG_KS_REFUSAL;
        return false;
      }
      if (ctx.authorityCode) authorityCode.value = ctx.authorityCode;
      prepareContext.value = ctx;
      selectedReturnId.value = targetId;
      activeTab.value = 'sign';
      if (!signerRef.available) {
        certificates.value = [];
        failureKind.value = 'no_signer';
        errorCode.value = 'aifina.crypto.provider_unavailable';
        errorMessage.value = TAX_MSG_NO_SIGNER;
        syncRoute('push');
        return true;
      }
      const certs = await signerRef.listCertificates(signal);
      if (signal.aborted || callEpoch !== epoch) return false;
      // Never auto-select certificates[0] — require explicit user choice (J29b).
      certificates.value = certs;
      selectedCertThumbprint.value = '';
      focusTargetKey.value = certs[0] ? `cert:${certs[0].thumbprint}` : `return:${targetId}`;
      syncRoute('push');
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      clearSigningState(false);
      applyError(err);
      return false;
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function signSelectedReturn(): Promise<boolean> {
    if (scope.value.isAssistantActor) {
      signedPayload.value = null;
      failureKind.value = 'assistant_forbidden';
      errorCode.value = 'aifina.auth.ai_execution_forbidden';
      errorMessage.value = TAX_MSG_ASSISTANT_FORBIDDEN;
      return false;
    }
    if (!scope.value.canSign || scope.value.sessionExpired) {
      clearSensitiveDetails(true);
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    if (!isWriteAllowed.value) {
      failureKind.value = 'incompatible_client';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = TAX_MSG_OLD_CLIENT;
      return false;
    }
    const ctx = prepareContext.value;
    if (!ctx || ctx.status !== 'READY_FOR_SIGN') {
      failureKind.value = 'ks_critical_refusal';
      errorMessage.value = TAX_MSG_KS_REFUSAL;
      return false;
    }
    if (!isAuthorityCode(authorityCode.value)) {
      failureKind.value = 'validation';
      errorMessage.value = TAX_MSG_BAD_AUTHORITY;
      return false;
    }
    if (ctx.mandate && (ctx.mandate.revoked || ctx.mandate.validUntilEpochMs <= clockMs())) {
      failureKind.value = 'mandate_revoked';
      errorCode.value = 'aifina.crypto.mandate_revoked';
      errorMessage.value = TAX_MSG_MANDATE_REVOKED;
      return false;
    }
    if (ctx.confirmationExpiresAtMs !== null && ctx.confirmationExpiresAtMs <= clockMs()) {
      failureKind.value = 'mandate_revoked';
      errorCode.value = 'aifina.auth.confirmation_expired';
      errorMessage.value = TAX_MSG_MANDATE_REVOKED;
      return false;
    }
    if (!signerRef.available) {
      failureKind.value = 'no_signer';
      errorCode.value = 'aifina.crypto.provider_unavailable';
      errorMessage.value = TAX_MSG_NO_SIGNER;
      return false;
    }
    const thumbprint = selectedCertThumbprint.value.trim();
    const cert = certificates.value.find((c) => c.thumbprint === thumbprint && !c.revoked);
    if (!cert) {
      failureKind.value = 'validation';
      errorMessage.value = TAX_MSG_SELECT_CERT;
      return false;
    }
    const callEpoch = epoch;
    const callAuthority = authorityCode.value.trim();
    const callReturnId = ctx.aggregateId;
    const callSha = ctx.contentSha256;
    const callDigest = ctx.digestToSign;
    const signal = cancelInFlight();
    busy.value = true;
    clearError();
    try {
      const { signatureB64 } = await signerRef.signDigest(
        {
          returnId: callReturnId,
          contentSha256: callSha,
          digestToSign: callDigest,
          authorityCode: callAuthority,
          certThumbprint: cert.thumbprint,
        },
        signal,
      );
      // Drop stale signature if scope, role, returnId, or authorityCode changed in flight.
      if (
        signal.aborted ||
        callEpoch !== epoch ||
        authorityCode.value.trim() !== callAuthority ||
        prepareContext.value?.aggregateId !== callReturnId ||
        prepareContext.value?.contentSha256 !== callSha
      ) {
        signedPayload.value = null;
        return false;
      }
      const mchd =
        ctx.mandate && ctx.mandate.xmlB64 && ctx.mandate.signatureB64
          ? {
              formatVersion: ctx.mandate.formatVersion,
              mchdGuid: ctx.mandate.mchdGuid,
              xmlB64: ctx.mandate.xmlB64,
              signatureB64: ctx.mandate.signatureB64,
            }
          : undefined;
      signedPayload.value = {
        returnId: callReturnId,
        contentSha256: callSha,
        digestToSign: callDigest,
        authorityCode: callAuthority,
        certThumbprint: cert.thumbprint,
        certLabel: cert.subjectLabel,
        signatureB64,
        signedAtMs: clockMs(),
        mchdGuid: ctx.mandate?.mchdGuid ?? '',
        ...(mchd ? { mchd } : {}),
      };
      notice.value = 'Файл подписан выбранным сертификатом. В очередь отправки ещё НЕ поставлено.';
      activeTab.value = 'submit';
      syncRoute('push');
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      signedPayload.value = null;
      applyError(err);
      return false;
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function confirmAndSubmit(input: {
    attemptKey: string;
    submissionId: string;
    humanProofToken: string;
    expectedReturnId?: string;
    expectedContentSha256?: string;
  }): Promise<boolean> {
    if (pendingSubmission.value && (pendingSubmission.value.status === 'unknown_outcome' || pendingSubmission.value.status === 'submitting')) {
      failureKind.value = 'unknown_outcome';
      errorMessage.value = TAX_MSG_UNKNOWN_OUTCOME;
      return false;
    }
    if (scope.value.isAssistantActor) {
      failureKind.value = 'assistant_forbidden';
      errorCode.value = 'aifina.auth.ai_execution_forbidden';
      errorMessage.value = TAX_MSG_ASSISTANT_FORBIDDEN;
      return false;
    }
    if (!scope.value.canSubmit || scope.value.sessionExpired) {
      clearSensitiveDetails(true);
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    if (!isWriteAllowed.value) {
      failureKind.value = 'incompatible_client';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = TAX_MSG_OLD_CLIENT;
      return false;
    }
    const signed = signedPayload.value;
    if (!signed) {
      failureKind.value = 'validation';
      errorMessage.value = 'Сначала подпишите выбранную версию декларации.';
      return false;
    }
    if (
      (input.expectedReturnId && input.expectedReturnId !== signed.returnId) ||
      (input.expectedContentSha256 && input.expectedContentSha256 !== signed.contentSha256) ||
      signed.authorityCode !== authorityCode.value.trim() ||
      (prepareContext.value && prepareContext.value.contentSha256 !== signed.contentSha256)
    ) {
      failureKind.value = 'binding_mismatch';
      errorCode.value = 'aifina.tax.return_binding_mismatch';
      errorMessage.value = TAX_MSG_BINDING_MISMATCH;
      return false;
    }
    if (!input.humanProofToken.trim()) {
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.auth.ai_execution_forbidden';
      errorMessage.value = TAX_MSG_MISSING_HUMAN_PROOF;
      return false;
    }
    const attemptKey = input.attemptKey.trim();
    const submissionId = input.submissionId.trim();
    if (!attemptKey || !submissionId) {
      failureKind.value = 'validation';
      errorMessage.value = 'Требуются ключи Q2 (attemptKey) и S2 (submissionId).';
      return false;
    }
    if (!isTaxId(submissionId)) {
      failureKind.value = 'validation';
      errorCode.value = 'aifina.validation.invalid_payload';
      errorMessage.value = 'Идентификатор отправления S2 (submissionId) должен быть валидным TaxId (tax_ + 26 символов Crockford Base32).';
      return false;
    }
    if (!isSha256Hex(signed.contentSha256)) {
      failureKind.value = 'binding_mismatch';
      errorMessage.value = TAX_MSG_BINDING_MISMATCH;
      return false;
    }

    lastAttemptKey.value = attemptKey;
    lastSubmissionId.value = submissionId;
    pendingSubmission.value = {
      attemptKey,
      submissionId,
      returnId: signed.returnId,
      contentSha256: signed.contentSha256,
      authorityCode: signed.authorityCode,
      status: 'submitting',
      deliveryConfirmed: false,
      operatorVerified: false,
      retryAllowed: false,
      cmdReceiptId: '',
      sendCount: 1,
      errorCode: '',
      note: 'Фиксация постановки в очередь…',
    };
    syncRoute('push');

    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    const startedAt = clockMs();
    busy.value = true;
    clearError();
    try {
      const res = await opts.port.submitSignedReturn(
        {
          scope: callScope,
          returnId: signed.returnId,
          submissionId,
          attemptKey,
          authorityCode: signed.authorityCode,
          signatureB64: signed.signatureB64,
          humanProofToken: input.humanProofToken.trim(),
          ...(signed.mchd ? { mchd: signed.mchd } : {}),
        },
        signal,
      );
      if (signal.aborted || callEpoch !== epoch) return false;
      pendingSubmission.value = {
        attemptKey: res.attemptKey,
        submissionId: res.aggregateId,
        returnId: res.returnId,
        contentSha256: res.artifactSha256 || signed.contentSha256,
        authorityCode: signed.authorityCode,
        status: 'queued',
        deliveryConfirmed: false,
        operatorVerified: false,
        retryAllowed: false,
        cmdReceiptId: res.cmdReceiptId,
        sendCount: 1,
        errorCode: '',
        note: TAX_MSG_QUEUED_ONLY,
      };
      notice.value = TAX_MSG_QUEUED_ONLY;
      lastRecoverySeconds.value = Math.max(0, (clockMs() - startedAt) / 1000);
      syncRoute('replace');
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      const info = classifyFailure(err);
      if (info.kind === 'forbidden' || info.kind === 'org_mismatch') {
        applyError(err);
        return false;
      }
      if (info.kind === 'unknown_outcome') {
        pendingSubmission.value = {
          ...pendingSubmission.value!,
          status: 'unknown_outcome',
          retryAllowed: false,
          errorCode: info.code,
          note: TAX_MSG_UNKNOWN_OUTCOME,
        };
        failureKind.value = 'unknown_outcome';
        errorCode.value = info.code;
        errorMessage.value = TAX_MSG_UNKNOWN_OUTCOME;
        supportRef.value = info.supportRef;
        activeTab.value = 'receipts';
        syncRoute('replace');
        return false;
      }
      pendingSubmission.value = {
        ...pendingSubmission.value!,
        status: 'rejected',
        retryAllowed: false,
        errorCode: info.code,
        note: info.message,
      };
      failureKind.value = info.kind;
      errorCode.value = info.code;
      errorMessage.value = info.kind === 'unavailable' ? TAX_MSG_SUBMIT_DISABLED : info.message;
      supportRef.value = info.supportRef;
      return false;
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function lookupReceiptByKey(attemptKey?: string): Promise<boolean> {
    const key = (attemptKey ?? pendingSubmission.value?.attemptKey ?? lastAttemptKey.value).trim();
    if (!key) return false;
    if (!scope.value.canRead || scope.value.sessionExpired) {
      clearSensitiveDetails(true);
      failureKind.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return false;
    }
    const callEpoch = epoch;
    const callScope = { ...scope.value };
    const signal = cancelInFlight();
    const startedAt = clockMs();
    busy.value = true;
    clearError();
    try {
      const rec = await opts.port.lookupReceiptByKey({ scope: callScope, attemptKey: key }, signal);
      if (signal.aborted || callEpoch !== epoch) return false;
      receiptLookup.value = rec;
      lastAttemptKey.value = rec.attemptKey || key;
      if (rec.submissionId) lastSubmissionId.value = rec.submissionId;
      if (rec.result === 'queued') {
        pendingSubmission.value = {
          attemptKey: rec.attemptKey,
          submissionId: rec.submissionId || pendingSubmission.value?.submissionId || '',
          returnId: rec.returnId || pendingSubmission.value?.returnId || selectedReturnId.value,
          contentSha256: pendingSubmission.value?.contentSha256 || '',
          authorityCode: pendingSubmission.value?.authorityCode || authorityCode.value,
          status: 'queued',
          deliveryConfirmed: false,
          operatorVerified: false,
          retryAllowed: false,
          cmdReceiptId: rec.receiptId,
          sendCount: pendingSubmission.value?.sendCount ?? 0,
          errorCode: '',
          note: TAX_MSG_QUEUED_ONLY,
        };
        notice.value = TAX_MSG_QUEUED_ONLY;
      } else if (rec.result === 'not_found') {
        notice.value = 'По ключу Q2 постановка не найдена (до фиксации заданий нет).';
      } else if (rec.result === 'unknown_outcome') {
        notice.value = TAX_MSG_UNKNOWN_OUTCOME;
      }
      lastRecoverySeconds.value = Math.max(0, (clockMs() - startedAt) / 1000);
      syncRoute('replace');
      return true;
    } catch (err) {
      if (signal.aborted || callEpoch !== epoch) return false;
      applyError(err);
      return false;
    } finally {
      if (callEpoch === epoch) busy.value = false;
    }
  }

  async function restoreFromRoute(route: TaxReturnRouteState): Promise<void> {
    activeTab.value = route.view;
    filterText.value = route.filter;
    selectedReturnId.value = route.returnId;
    lastAttemptKey.value = route.attemptKey;
    lastSubmissionId.value = route.submissionId;
    focusTargetKey.value = route.focusKey;
    if (!scope.value.canRead || scope.value.sessionExpired) {
      clearSensitiveDetails(false);
      failureKind.value = 'forbidden';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return;
    }
    await loadSnapshots();
    if (route.view === 'receipts' && route.attemptKey) {
      await lookupReceiptByKey(route.attemptKey);
    } else if (route.view === 'export' && route.returnId) {
      await exportSelectedReturn({ returnId: route.returnId });
    }
    if (route.view === 'receipts' && (route.attemptKey || route.submissionId || route.returnId)) {
      receipts.setQuery({
        attemptKey: route.attemptKey,
        submissionId: route.submissionId,
        returnId: route.returnId,
      });
      if (opts.port.lookupHistory) {
        await receipts.lookupHistory({
          ...(route.attemptKey ? { attemptKey: route.attemptKey } : {}),
          ...(route.submissionId ? { submissionId: route.submissionId } : {}),
          ...(route.returnId ? { returnId: route.returnId } : {}),
          preserveUncertainty: true,
        });
      }
    }
  }

  function openRejectedReturn(item: TaxReceiptHistoryItem): void {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      failureKind.value = 'forbidden';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return;
    }
    receipts.rememberPreviousReceipt(item);
    selectedReturnId.value = item.returnId;
    activeTab.value = 'export';
    const snap = snapshots.value.find((s) => s.returnId === item.returnId);
    const firstBasis = snap?.registers[0] ?? null;
    activeDrilldown.value = firstBasis;
    focusTargetKey.value = firstBasis ? `drill:${firstBasis.id}` : `row:${item.returnId}`;
    clearError();
    notice.value = `Открыт отклонённый отчёт ${item.returnId}. Прежняя квитанция ${item.submissionId} сохранена для возврата.`;
    syncRoute('push');
  }

  function startCorrectionFromRejected(
    item: TaxReceiptHistoryItem,
    input?: { correctionReturnId?: string; attemptKey?: string; submissionId?: string },
  ): { attemptKey: string; submissionId: string; returnId: string } | null {
    if (!isWriteAllowed.value) {
      failureKind.value = 'incompatible_client';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = TAX_MSG_OLD_CLIENT;
      return null;
    }
    if (!scope.value.canRead || scope.value.sessionExpired) {
      failureKind.value = 'forbidden';
      errorMessage.value = TAX_MSG_FORBIDDEN;
      return null;
    }
    receipts.rememberPreviousReceipt(item);
    const newAttemptKey = (input?.attemptKey ?? `corr-${clockMs()}-${item.returnId.slice(-4)}`).trim();
    const newSubmissionId = (input?.submissionId ?? generateTaxId()).trim();
    const targetReturnId = (input?.correctionReturnId ?? '').trim();
    // Do NOT mutate R2/S2 receipt history — start a separate correction draft with fresh keys.
    clearSigningState(false);
    pendingSubmission.value = null;
    receiptLookup.value = null;
    lastAttemptKey.value = newAttemptKey;
    lastSubmissionId.value = newSubmissionId;
    if (targetReturnId) {
      selectedReturnId.value = targetReturnId;
    }
    activeTab.value = 'export';
    clearError();
    notice.value = `Подготовлен новый черновик исправления с ключом ${newAttemptKey} и отправлением ${newSubmissionId}. Прежняя версия ${item.returnId} (${item.submissionId}) не изменена.`;
    syncRoute('push');
    return { attemptKey: newAttemptKey, submissionId: newSubmissionId, returnId: targetReturnId || item.returnId };
  }

  async function returnToPreviousReceipt(): Promise<boolean> {
    const prev = receipts.previousReceipt.value;
    if (!prev) return false;
    activeTab.value = 'receipts';
    activeDrilldown.value = null;
    syncRoute('push');
    if (opts.port.lookupHistory) {
      return await receipts.lookupHistory({
        ...(prev.attemptKey ? { attemptKey: prev.attemptKey } : {}),
        ...(prev.submissionId ? { submissionId: prev.submissionId } : {}),
        ...(prev.returnId ? { returnId: prev.returnId } : {}),
        preserveUncertainty: true,
      });
    }
    if (prev.attemptKey) {
      return await lookupReceiptByKey(prev.attemptKey);
    }
    return false;
  }

  async function openOutboxItem(row: TaxOutboxRow): Promise<boolean> {
    activeTab.value = 'receipts';
    receipts.setQuery({
      attemptKey: '',
      submissionId: row.id,
      returnId: row.snapshotId,
    });
    if (!opts.port.lookupHistory) return false;
    return await receipts.lookupHistory({
      submissionId: row.id,
      ...(row.snapshotId ? { returnId: row.snapshotId } : {}),
      preserveUncertainty: true,
    });
  }

  return {
    scope,
    activeTab,
    filterText,
    selectedReturnId,
    focusTargetKey,
    activeDrilldown,
    snapshots,
    filteredSnapshots,
    selectedSnapshot,
    exportArtifact,
    lastExportAttemptKey,
    archiveSummary,
    archiveError,
    prepareContext,
    certificates,
    selectedCertThumbprint,
    authorityCode,
    signedPayload,
    pendingSubmission,
    receiptLookup,
    lastAttemptKey,
    lastSubmissionId,
    busy,
    failureKind,
    errorCode,
    errorMessage,
    supportRef,
    controlIssues,
    missingParts,
    notice,
    lastRecoverySeconds,
    isReadAllowed,
    isWriteAllowed,
    setSigner,
    switchScope,
    setTab,
    setFilter,
    selectReturn,
    openDrilldown,
    returnFromDrilldown,
    setAuthorityCode,
    selectCertificate,
    loadSnapshots,
    exportSelectedReturn,
    reconcileExport,
    inspectArchive,
    openPrepare,
    signSelectedReturn,
    confirmAndSubmit,
    lookupReceiptByKey,
    restoreFromRoute,
    clearSensitiveDetails,
    receipts,
    openRejectedReturn,
    startCorrectionFromRejected,
    returnToPreviousReceipt,
    openOutboxItem,
  };
}
