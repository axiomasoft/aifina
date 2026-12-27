import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import {
  formatMoneyDto,
  parseMoneyDto,
  type CurrencyCode,
  type MoneyDto,
} from '../transport/apiClient';

/** Source channel matching `aifina_docs::ocr::scan_edo_dedup::OriginalSource`. */
export type OcrOriginalSource = 'scan' | 'edo';

/** File intake modality for separate PDF vs photo verification (Z148). */
export type OcrSourceKind = 'pdf' | 'photo';

/** Dedup action matching `aifina_docs::ocr::scan_edo_dedup::DedupAction`. */
export type OcrDedupActionKind =
  | 'distinct'
  | 'possible_duplicate_hard_block'
  | 'attach_edo_original_to_existing_record';

/** View lifecycle status for the OCR upload & scan/EDO comparison panel. */
export type OcrMatchViewStatus =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'saving'
  | 'conflict'
  | 'ocr_error'
  | 'pending_recovery'
  | 'forbidden'
  | 'unavailable'
  | 'not_found'
  | 'error';

/** Single OCR field overlay aligned with `crates/aifina-store-sqlite/src/engines/ocr/verified_fields.rs`. */
export interface OcrFieldOverlay {
  readonly fieldName: string;
  readonly page: number;
  readonly sourceBlobRef: string;
  readonly proposedValue: string;
  readonly confirmedValue: string;
  readonly currency: CurrencyCode;
  readonly authorId: string;
  readonly confirmedRevision: number;
  readonly confirmedAtSecs: number;
}

/** Immutable artifact reference separating scan, EDO original, and printed representation (Z149). */
export interface OcrArtifactRef {
  readonly artifactId: string;
  readonly kind: 'scan' | 'edo_original' | 'printed_view';
  readonly sourceBlobRef: string;
  readonly filename: string;
  readonly previewLabel: string;
  readonly viewable: boolean;
}

/** Distinct operator/sync event recorded against a single document (Z149). */
export interface OcrDocumentEvent {
  readonly eventId: string;
  readonly eventKind: string;
  readonly source: OcrOriginalSource;
  readonly recordedAtSecs: number;
  readonly idempotentReplay: boolean;
}

/** Side-by-side scan/EDO comparison candidate aligned with `pair_resolution.rs` (Z150). */
export interface OcrPairComparison {
  readonly pairId: string;
  readonly existingDocId: string;
  readonly existingRevision: number;
  readonly existingSource: OcrOriginalSource;
  readonly existingTotal: MoneyDto;
  readonly existingNumber: string;
  readonly candidateDocId: string;
  readonly candidateRevision: number;
  readonly candidateSource: OcrOriginalSource;
  readonly candidateTotal: MoneyDto;
  readonly candidateNumber: string;
  readonly dedupAction: OcrDedupActionKind;
  readonly blockReason: string | null;
  readonly lineCount: number;
  readonly resolvedBasisDocId: string | null;
  readonly resolvedReason: string | null;
  readonly resolvedBy: string | null;
  readonly resolvedAtSecs: number | null;
  readonly groupCount: number;
}

/** Draft snapshot returned by the OCR review contract (`GET /api/v1/docs/ocr/drafts/{docId}`). */
export interface OcrDraftRecord {
  readonly orgId: string;
  readonly draftId: string;
  readonly sourceBlobRef: string;
  readonly contentDigestSha256: string;
  readonly filename: string;
  readonly sourceKind: OcrSourceKind;
  readonly revision: number;
  readonly lastConfirmedRevision: number;
  readonly factsHash: string;
  readonly posted: boolean;
  readonly postingGroupCount: number;
  readonly ocrHistoryCount: number;
  readonly latestOcrProposedMinor: string;
  readonly verifiedFields: Readonly<Record<string, OcrFieldOverlay>>;
  readonly artifacts: readonly OcrArtifactRef[];
  readonly events: readonly OcrDocumentEvent[];
  readonly pendingPair: OcrPairComparison | null;
  readonly lastConfirmedVersion: string;
  readonly thumbnailUrl: string | null;
  readonly permissionVersion: string;
  readonly manualDocPath: string;
}

/** Context scope passed by the authenticated shell session. */
export interface OcrReviewScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly permissionVersion: string;
  readonly sessionExpired: boolean;
  readonly canDraft: boolean;
  readonly canRead: boolean;
  readonly canResolvePair: boolean;
  readonly canPost: boolean;
}

/** Upload request aligned with `POST /api/v1/docs/ocr/intake`. */
export interface OcrIntakeRequest {
  readonly orgId: string;
  readonly filename: string;
  readonly sourceKind: OcrSourceKind;
  readonly sourceBlobRef: string;
  readonly contentDigestSha256: string;
  readonly attemptKey: string;
}

/** Explicit manual correction request for an OCR field before saving. */
export interface OcrFieldSaveRequest {
  readonly orgId: string;
  readonly draftId: string;
  readonly fieldName: string;
  readonly expectedRevision: number;
  readonly confirmedValueMinor: string;
  readonly currency: CurrencyCode;
  readonly attemptKey: string;
}

/** Explicit manual resolution request for a stopped scan/EDO pair (`Z150`). */
export interface OcrPairResolveRequest {
  readonly orgId: string;
  readonly pairId: string;
  readonly existingDocId: string;
  readonly expectedExistingRevision: number;
  readonly candidateDocId: string;
  readonly expectedCandidateRevision: number;
  readonly chosenDocId: string;
  readonly rationale: string;
  readonly attemptKey: string;
}

/** Explicit separate posting request (never automatic from OCR/sync). */
export interface OcrSeparatePostRequest {
  readonly orgId: string;
  readonly draftId: string;
  readonly expectedRevision: number;
  readonly attemptKey: string;
}

/** Problem envelope produced by transport failures (403/409/503/unreadable/disconnect). */
export interface OcrTransportError {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly currentVersion?: string;
  readonly currentFieldValueMinor?: string;
  readonly retryable?: boolean;
  readonly requestId?: string;
}

/** Transport port separating pure Vue state from HTTP/mocked backends. */
export interface OcrMatchTransportPort {
  intakeFile(req: OcrIntakeRequest, signal?: AbortSignal): Promise<OcrDraftRecord>;
  loadDraft(
    input: { readonly orgId: string; readonly draftId: string; readonly attemptKey?: string },
    signal?: AbortSignal,
  ): Promise<OcrDraftRecord>;
  saveField(req: OcrFieldSaveRequest, signal?: AbortSignal): Promise<OcrDraftRecord>;
  reconcileAttempt(
    input: { readonly orgId: string; readonly attemptKey: string; readonly draftId?: string },
    signal?: AbortSignal,
  ): Promise<OcrDraftRecord>;
  resolvePair(req: OcrPairResolveRequest, signal?: AbortSignal): Promise<OcrDraftRecord>;
  postDocument(req: OcrSeparatePostRequest, signal?: AbortSignal): Promise<OcrDraftRecord>;
  recheckPermission?(orgId: string, signal?: AbortSignal): Promise<{ readonly permissionVersion: string; readonly canRead: boolean; readonly canDraft: boolean; readonly canResolvePair: boolean; readonly canPost: boolean }>;
}

/** URL route parameters enabling direct-link reload and safe focus restoration. */
export interface OcrMatchRouteState {
  readonly section: string;
  readonly docId: string;
  readonly pairId: string;
  readonly attemptKey: string;
  readonly focusKey: string;
}

/** Pending/unknown_outcome record kept inside the controller across panel unmounts. */
export interface OcrPendingAttempt {
  readonly attemptKey: string;
  readonly kind: 'intake' | 'save_field' | 'resolve_pair' | 'post';
  readonly orgId: string;
  readonly draftId: string;
  readonly fieldName: string;
  readonly editedMinor: string;
  readonly expectedRevision: number;
  readonly lastConfirmedVersion: string;
  readonly focusReturnKey: string;
  readonly state: 'pending' | 'unknown_outcome';
  readonly recordedAtMs: number;
}

/** Conflict comparison payload shown when concurrent edit/save fails. */
export interface OcrConflictDetails {
  readonly attemptKey: string;
  readonly fieldName: string;
  readonly localEditedMinor: string;
  readonly remoteCurrentMinor: string;
  readonly expectedRevision: number;
  readonly lastConfirmedVersion: string;
  readonly currentVersion: string;
  readonly reason: string;
}

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const CANONICAL_I64_RE = /^(?:0|-?[1-9]\d*)$/;
const I64_MIN = -9223372036854775808n;
const I64_MAX = 9223372036854775807n;

function isCanonicalI64Minor(raw: string): boolean {
  const trimmed = raw.trim();
  if (!CANONICAL_I64_RE.test(trimmed)) return false;
  try {
    const val = BigInt(trimmed);
    return val >= I64_MIN && val <= I64_MAX;
  } catch {
    return false;
  }
}

function sanitizeToken(raw: string | null | undefined): string {
  const trimmed = (raw ?? '').trim();
  return SAFE_TOKEN_RE.test(trimmed) ? trimmed : '';
}

function asTransportError(err: unknown): OcrTransportError {
  if (err && typeof err === 'object') {
    const rec = err as Partial<OcrTransportError>;
    if (typeof rec.status === 'number' && typeof rec.code === 'string' && typeof rec.message === 'string') {
      return {
        status: rec.status,
        code: rec.code,
        message: rec.message,
        ...(typeof rec.currentVersion === 'string' ? { currentVersion: rec.currentVersion } : {}),
        ...(typeof rec.currentFieldValueMinor === 'string'
          ? { currentFieldValueMinor: rec.currentFieldValueMinor }
          : {}),
        ...(typeof rec.retryable === 'boolean' ? { retryable: rec.retryable } : {}),
        ...(typeof rec.requestId === 'string' ? { requestId: rec.requestId } : {}),
      };
    }
  }
  if (err instanceof Error) {
    return {
      status: 0,
      code: 'aifina.network.disconnected',
      message: err.message || 'Соединение прервано. Проверьте черновик по ключу попытки.',
      retryable: true,
    };
  }
  return {
    status: 0,
    code: 'aifina.network.disconnected',
    message: 'Соединение прервано.',
    retryable: true,
  };
}

/** Formats integer minor units as human-readable currency using the shared API formatter. */
export function formatOcrMoney(minor: string, currency: CurrencyCode): string {
  const trimmed = minor.trim();
  if (!isCanonicalI64Minor(trimmed)) return '—';
  const dto = parseMoneyDto({ minor: trimmed, currency });
  return formatMoneyDto(dto);
}

/** Reads direct-link query parameters safely without throwing on malformed input. */
export function readOcrMatchRoute(search?: string): OcrMatchRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  const params = new URLSearchParams(rawSearch);
  return {
    section: sanitizeToken(params.get('section')),
    docId: sanitizeToken(params.get('ocrDoc')),
    pairId: sanitizeToken(params.get('ocrPair')),
    attemptKey: sanitizeToken(params.get('attemptKey')),
    focusKey: sanitizeToken(params.get('focusKey')),
  };
}

/** Writes direct-link query parameters while preserving unrelated params. */
export function writeOcrMatchRoute(
  next: Partial<OcrMatchRouteState>,
  mode: 'replace' | 'push' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const map: readonly [keyof OcrMatchRouteState, string][] = [
    ['section', 'section'],
    ['docId', 'ocrDoc'],
    ['pairId', 'ocrPair'],
    ['attemptKey', 'attemptKey'],
    ['focusKey', 'focusKey'],
  ];
  let changed = false;
  for (const [k, param] of map) {
    if (!(k in next)) continue;
    const clean = sanitizeToken(next[k]);
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') window.history.pushState({ afOcrMatch: next.docId ?? '' }, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

/** Controller options including optional rollback switch keeping preview & manual doc path. */
export interface OcrMatchControllerOptions {
  readonly transport: OcrMatchTransportPort;
  readonly initialScope: OcrReviewScope;
  readonly rollbackMode?: boolean;
  readonly clockMs?: () => number;
}

/** Stateful controller kept outside destroyed Vue panels so drafts & pending keys survive resizes/unmounts. */
export interface OcrMatchReviewController {
  readonly status: Ref<OcrMatchViewStatus>;
  readonly scope: ShallowRef<OcrReviewScope>;
  readonly draft: ShallowRef<OcrDraftRecord | null>;
  readonly activeFieldName: Ref<string>;
  readonly editedMinor: Ref<string>;
  readonly selectedArtifactId: Ref<string>;
  readonly chosenBasisDocId: Ref<string>;
  readonly pairRationale: Ref<string>;
  readonly errorMessage: Ref<string>;
  readonly errorCode: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly noticeMessage: Ref<string>;
  readonly conflict: ShallowRef<OcrConflictDetails | null>;
  readonly pendingAttempt: ShallowRef<OcrPendingAttempt | null>;
  readonly focusTargetKey: Ref<string>;
  readonly rollbackMode: Ref<boolean>;
  readonly recoveryDurationSecs: Ref<string>;
  readonly historyStack: ShallowRef<readonly string[]>;
  intakeUpload(input: {
    readonly filename: string;
    readonly sourceKind: OcrSourceKind;
    readonly sourceBlobRef: string;
    readonly contentDigestSha256: string;
    readonly attemptKey: string;
  }): Promise<boolean>;
  openDraft(draftId: string, opts?: { readonly attemptKey?: string; readonly pushHistory?: boolean }): Promise<boolean>;
  selectField(fieldName: string): void;
  updateEditedValue(rawMinor: string): void;
  saveConfirmedField(attemptKey: string): Promise<boolean>;
  reconcileAfterDisconnect(attemptKey?: string): Promise<boolean>;
  selectArtifact(artifactId: string): void;
  resolvePairConflict(chosenDocId: string, rationale: string, attemptKey: string): Promise<boolean>;
  postSeparately(attemptKey: string): Promise<boolean>;
  replaceUnreadableFile(input: {
    readonly filename: string;
    readonly sourceKind: OcrSourceKind;
    readonly sourceBlobRef: string;
    readonly contentDigestSha256: string;
    readonly attemptKey: string;
  }): Promise<boolean>;
  switchScope(nextScope: OcrReviewScope): void;
  expireSession(): void;
  restoreSession(nextScope: OcrReviewScope): Promise<boolean>;
  goBackHistory(): Promise<boolean>;
  restoreFromRoute(search?: string): Promise<boolean>;
  scrubForRevocation(message?: string, permissionVersion?: string): void;
  dispose(): void;
}

/** Creates the B60b OCR review & scan/EDO comparison controller. */
export function createOcrMatchReviewController(
  opts: OcrMatchControllerOptions,
): OcrMatchReviewController {
  const clockMs = opts.clockMs ?? (() => Date.now());
  const status = ref<OcrMatchViewStatus>('idle');
  const scope = shallowRef<OcrReviewScope>(opts.initialScope);
  const draft = shallowRef<OcrDraftRecord | null>(null);
  const activeFieldName = ref('gross_total');
  const editedMinor = ref('');
  const selectedArtifactId = ref('');
  const chosenBasisDocId = ref('');
  const pairRationale = ref('');
  const errorMessage = ref('');
  const errorCode = ref('');
  const supportRef = ref('');
  const noticeMessage = ref('');
  const conflict = shallowRef<OcrConflictDetails | null>(null);
  const pendingAttempt = shallowRef<OcrPendingAttempt | null>(null);
  const focusTargetKey = ref('');
  const rollbackMode = ref(Boolean(opts.rollbackMode));
  const recoveryDurationSecs = ref('');
  const historyStack = shallowRef<readonly string[]>([]);

  // Preserve per-doc local draft text across layout/navigation changes inside the allowed org.
  const localDraftEdits = new Map<string, { readonly orgId: string; readonly fieldName: string; readonly editedMinor: string }>();
  let requestSeq = 0;
  let activeAbort: AbortController | null = null;
  let disposed = false;

  const isCurrent = (seq: number, expectedOrg: string, expectedPerm: string): boolean =>
    !disposed &&
    seq === requestSeq &&
    scope.value.orgId === expectedOrg &&
    scope.value.permissionVersion === expectedPerm;

  const nextAbort = (): AbortController => {
    activeAbort?.abort();
    const ctrl = new AbortController();
    activeAbort = ctrl;
    return ctrl;
  };

  /** Removes every thumbnail, field value, artifact, pending attempt, and foreign link on revocation. */
  const scrubForRevocation = (
    message = 'Доступ к документу и источникам отозван. Миниатюра, значения полей и ссылки скрыты.',
    permissionVersion?: string,
  ): void => {
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    draft.value = null;
    editedMinor.value = '';
    selectedArtifactId.value = '';
    chosenBasisDocId.value = '';
    pairRationale.value = '';
    conflict.value = null;
    pendingAttempt.value = null;
    noticeMessage.value = '';
    localDraftEdits.clear();
    if (permissionVersion) {
      scope.value = {
        ...scope.value,
        permissionVersion,
        canRead: false,
        canDraft: false,
        canResolvePair: false,
        canPost: false,
      };
    }
    status.value = 'forbidden';
    errorCode.value = 'aifina.auth.permission_revoked';
    errorMessage.value = message;
    writeOcrMatchRoute({ docId: '', pairId: '', attemptKey: '', focusKey: '' }, 'replace');
  };

  const applyDraft = (rec: OcrDraftRecord, preserveLocalEdit: boolean): boolean => {
    if (rec.orgId !== scope.value.orgId) {
      scrubForRevocation('Обнаружено несоответствие организации. Доступ к документу закрыт.');
      return false;
    }
    if (
      scope.value.permissionVersion &&
      rec.permissionVersion &&
      rec.permissionVersion !== scope.value.permissionVersion
    ) {
      scrubForRevocation(
        'Версия прав изменилась. Повторите вход для проверки доступа к документу.',
        rec.permissionVersion,
      );
      return false;
    }
    draft.value = rec;
    const savedLocal = localDraftEdits.get(rec.draftId);
    const chosenField =
      (preserveLocalEdit && savedLocal?.orgId === scope.value.orgId ? savedLocal.fieldName : activeFieldName.value) ||
      Object.keys(rec.verifiedFields)[0] ||
      'gross_total';
    activeFieldName.value = chosenField;
    const overlay = rec.verifiedFields[chosenField];
    if (preserveLocalEdit && savedLocal?.orgId === scope.value.orgId) {
      editedMinor.value = savedLocal.editedMinor;
    } else if (overlay) {
      editedMinor.value = overlay.confirmedValue;
    } else {
      editedMinor.value = rec.latestOcrProposedMinor;
    }
    const firstViewable = rec.artifacts.find((a) => a.viewable);
    if (!rec.artifacts.some((a) => a.artifactId === selectedArtifactId.value && a.viewable)) {
      selectedArtifactId.value = firstViewable?.artifactId ?? '';
    }
    if (rec.pendingPair?.resolvedBasisDocId) {
      chosenBasisDocId.value = rec.pendingPair.resolvedBasisDocId;
    } else if (
      chosenBasisDocId.value !== rec.pendingPair?.existingDocId &&
      chosenBasisDocId.value !== rec.pendingPair?.candidateDocId
    ) {
      chosenBasisDocId.value = '';
    }
    status.value = 'ready';
    errorCode.value = '';
    errorMessage.value = '';
    supportRef.value = '';
    conflict.value = null;
    writeOcrMatchRoute(
      {
        section: 'primary_docs',
        docId: rec.draftId,
        pairId: rec.pendingPair?.pairId ?? '',
        ...(pendingAttempt.value ? { attemptKey: pendingAttempt.value.attemptKey } : {}),
      },
      'replace',
    );
    return true;
  };

  const handleFailure = (err: unknown, context: { readonly kind: 'read' | 'intake' | 'save' | 'pair' | 'post'; readonly attemptKey?: string; readonly fieldName?: string; readonly editedMinor?: string; readonly expectedRevision?: number }): void => {
    const prob = asTransportError(err);
    supportRef.value = prob.requestId ?? '';
    if (prob.status === 401) {
      // Session expired: keep focus/attempt key strictly inside current org, hide data.
      expireSession();
      return;
    }
    if (prob.status === 403 || prob.code.startsWith('aifina.auth.')) {
      scrubForRevocation(prob.message);
      return;
    }
    if (prob.status === 404) {
      // Never auto-substitute a different document when target disappeared.
      draft.value = null;
      selectedArtifactId.value = '';
      errorCode.value = prob.code;
      errorMessage.value = prob.message || 'Запрошенный документ не найден. Подстановка другого объекта запрещена.';
      status.value = 'not_found';
      return;
    }
    if (prob.status === 409 || prob.code.includes('conflict') || prob.code.includes('revision')) {
      const currentDraft = draft.value;
      const fld = context.fieldName ?? activeFieldName.value;
      const localVal = context.editedMinor ?? editedMinor.value;
      conflict.value = {
        attemptKey: context.attemptKey ?? pendingAttempt.value?.attemptKey ?? '',
        fieldName: fld,
        localEditedMinor: localVal,
        remoteCurrentMinor:
          prob.currentFieldValueMinor ??
          currentDraft?.verifiedFields[fld]?.confirmedValue ??
          currentDraft?.latestOcrProposedMinor ??
          '',
        expectedRevision: context.expectedRevision ?? currentDraft?.revision ?? 0,
        lastConfirmedVersion: currentDraft?.lastConfirmedVersion ?? '',
        currentVersion: prob.currentVersion ?? currentDraft?.lastConfirmedVersion ?? '',
        reason: prob.message,
      };
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      status.value = 'conflict';
      focusTargetKey.value = `field:${fld}`;
      return;
    }
    if (prob.status === 422 && prob.code.includes('ocr')) {
      errorCode.value = prob.code;
      errorMessage.value = prob.message || 'Нечитаемый файл: замените источник.';
      status.value = 'ocr_error';
      focusTargetKey.value = 'upload:replace';
      return;
    }
    if (prob.status === 503) {
      errorCode.value = prob.code;
      errorMessage.value = prob.message || 'Сервис временно недоступен (503).';
      status.value = 'unavailable';
      return;
    }
    if (prob.status === 0 || prob.retryable) {
      if (context.kind !== 'read' && context.attemptKey) {
        const cur = draft.value;
        pendingAttempt.value = {
          attemptKey: context.attemptKey,
          kind:
            context.kind === 'intake'
              ? 'intake'
              : context.kind === 'save'
                ? 'save_field'
                : context.kind === 'pair'
                  ? 'resolve_pair'
                  : 'post',
          orgId: scope.value.orgId,
          draftId: cur?.draftId ?? '',
          fieldName: context.fieldName ?? activeFieldName.value,
          editedMinor: context.editedMinor ?? editedMinor.value,
          expectedRevision: context.expectedRevision ?? cur?.revision ?? 0,
          lastConfirmedVersion: cur?.lastConfirmedVersion ?? '',
          focusReturnKey: context.fieldName ? `field:${context.fieldName}` : `doc:${cur?.draftId ?? ''}`,
          state: 'unknown_outcome',
          recordedAtMs: clockMs(),
        };
        if (cur) {
          localDraftEdits.set(cur.draftId, {
            orgId: scope.value.orgId,
            fieldName: context.fieldName ?? activeFieldName.value,
            editedMinor: context.editedMinor ?? editedMinor.value,
          });
        }
        writeOcrMatchRoute(
          { attemptKey: context.attemptKey, focusKey: pendingAttempt.value.focusReturnKey },
          'replace',
        );
        status.value = 'pending_recovery';
        errorCode.value = prob.code;
        errorMessage.value = prob.message || 'Связь прервана. Найдите прежний черновик по ключу попытки.';
        return;
      }
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      status.value = 'error';
      return;
    }
    errorCode.value = prob.code;
    errorMessage.value = prob.message;
    status.value = 'error';
  };

  const intakeUpload: OcrMatchReviewController['intakeUpload'] = async (input) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canDraft) {
      scrubForRevocation('Недостаточно прав для загрузки документа.');
      return false;
    }
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'loading';
    errorMessage.value = '';
    noticeMessage.value = '';
    try {
      const rec = await opts.transport.intakeFile(
        {
          orgId: expectedOrg,
          filename: input.filename,
          sourceKind: input.sourceKind,
          sourceBlobRef: input.sourceBlobRef,
          contentDigestSha256: input.contentDigestSha256,
          attemptKey: input.attemptKey,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const hadExisting = pendingAttempt.value?.draftId === rec.draftId;
      const applied = applyDraft(rec, hadExisting);
      if (applied && hadExisting) {
        pendingAttempt.value = null;
        noticeMessage.value = 'Найден существующий черновик по неизменному источнику. Ручная правка сохранена.';
      }
      return applied;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      handleFailure(err, { kind: 'intake', attemptKey: input.attemptKey });
      return false;
    }
  };

  const openDraft: OcrMatchReviewController['openDraft'] = async (draftId, openOpts) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canRead) {
      scrubForRevocation('Недостаточно прав для просмотра документа.');
      return false;
    }
    const cleanId = sanitizeToken(draftId);
    if (!cleanId) {
      errorMessage.value = 'Некорректная ссылка на документ.';
      status.value = 'not_found';
      return false;
    }
    if (openOpts?.pushHistory && draft.value && draft.value.draftId !== cleanId) {
      historyStack.value = [...historyStack.value, draft.value.draftId];
    }
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'loading';
    errorMessage.value = '';
    try {
      const rec = await opts.transport.loadDraft(
        {
          orgId: expectedOrg,
          draftId: cleanId,
          ...(openOpts?.attemptKey ? { attemptKey: openOpts.attemptKey } : {}),
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      return applyDraft(rec, true);
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      handleFailure(err, { kind: 'read' });
      return false;
    }
  };

  const selectField = (fieldName: string): void => {
    const rec = draft.value;
    if (!rec) return;
    activeFieldName.value = fieldName;
    const savedLocal = localDraftEdits.get(rec.draftId);
    if (savedLocal?.orgId === scope.value.orgId && savedLocal.fieldName === fieldName) {
      editedMinor.value = savedLocal.editedMinor;
    } else {
      editedMinor.value = rec.verifiedFields[fieldName]?.confirmedValue ?? rec.latestOcrProposedMinor;
    }
    focusTargetKey.value = `field:${fieldName}`;
  };

  const updateEditedValue = (rawMinor: string): void => {
    editedMinor.value = rawMinor;
    const rec = draft.value;
    if (rec) {
      localDraftEdits.set(rec.draftId, {
        orgId: scope.value.orgId,
        fieldName: activeFieldName.value,
        editedMinor: rawMinor,
      });
    }
  };

  const saveConfirmedField: OcrMatchReviewController['saveConfirmedField'] = async (attemptKey) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canDraft) {
      scrubForRevocation('Нет права на сохранение черновика.');
      return false;
    }
    const rec = draft.value;
    if (!rec) return false;
    if (rollbackMode.value) {
      noticeMessage.value = 'Режим отката: изменение отключено. Доступны просмотр файла и ручной переход к документу.';
      return false;
    }
    const cleanMinor = editedMinor.value.trim();
    if (!isCanonicalI64Minor(cleanMinor)) {
      errorCode.value = 'aifina.validation.invalid_minor';
      errorMessage.value = 'Введите сумму каноническим целым числом в младших единицах.';
      return false;
    }
    const fld = activeFieldName.value;
    const currency = rec.verifiedFields[fld]?.currency ?? ('RUB' as CurrencyCode);
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    pendingAttempt.value = {
      attemptKey,
      kind: 'save_field',
      orgId: expectedOrg,
      draftId: rec.draftId,
      fieldName: fld,
      editedMinor: cleanMinor,
      expectedRevision: rec.revision,
      lastConfirmedVersion: rec.lastConfirmedVersion,
      focusReturnKey: `field:${fld}`,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    localDraftEdits.set(rec.draftId, {
      orgId: expectedOrg,
      fieldName: fld,
      editedMinor: cleanMinor,
    });
    status.value = 'saving';
    errorMessage.value = '';
    try {
      const updated = await opts.transport.saveField(
        {
          orgId: expectedOrg,
          draftId: rec.draftId,
          fieldName: fld,
          expectedRevision: rec.revision,
          confirmedValueMinor: cleanMinor,
          currency,
          attemptKey,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      localDraftEdits.delete(rec.draftId);
      pendingAttempt.value = null;
      const applied = applyDraft(updated, false);
      if (applied) {
        noticeMessage.value = `Подтверждённое значение сохранено (редакция ${updated.revision}).`;
      }
      return applied;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      handleFailure(err, {
        kind: 'save',
        attemptKey,
        fieldName: fld,
        editedMinor: cleanMinor,
        expectedRevision: rec.revision,
      });
      return false;
    }
  };

  const reconcileAfterDisconnect: OcrMatchReviewController['reconcileAfterDisconnect'] = async (
    explicitKey,
  ) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    const key = sanitizeToken(explicitKey ?? pendingAttempt.value?.attemptKey ?? '');
    if (!key) return false;
    const startedMs = clockMs();
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'loading';
    try {
      const targetDraftId = pendingAttempt.value?.draftId || draft.value?.draftId || '';
      const rec = await opts.transport.reconcileAttempt(
        {
          orgId: expectedOrg,
          attemptKey: key,
          ...(targetDraftId ? { draftId: targetDraftId } : {}),
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const focusKey = pendingAttempt.value?.focusReturnKey ?? `field:${activeFieldName.value}`;
      pendingAttempt.value = null;
      recoveryDurationSecs.value = ((clockMs() - startedMs) / 1000).toFixed(4);
      const applied = applyDraft(rec, true);
      if (applied) {
        focusTargetKey.value = focusKey;
        noticeMessage.value = `Черновик восстановлен по ключу ${key}.`;
      }
      return applied;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      handleFailure(err, { kind: 'read' });
      return false;
    }
  };

  const selectArtifact = (artifactId: string): void => {
    const rec = draft.value;
    if (!rec) return;
    const target = rec.artifacts.find((a) => a.artifactId === artifactId && a.viewable);
    if (!target) {
      errorMessage.value = 'Выбранный файл недоступен для просмотра.';
      return;
    }
    selectedArtifactId.value = target.artifactId;
  };

  const resolvePairConflict: OcrMatchReviewController['resolvePairConflict'] = async (
    chosenDocId,
    rationale,
    attemptKey,
  ) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canResolvePair) {
      scrubForRevocation('Нет права на ручное решение по совпадению документов.');
      return false;
    }
    const rec = draft.value;
    const pair = rec?.pendingPair;
    if (!rec || !pair) return false;
    if (chosenDocId !== pair.existingDocId && chosenDocId !== pair.candidateDocId) {
      errorCode.value = 'aifina.validation.invalid_basis';
      errorMessage.value = 'Основание должно указывать на одну из двух версий документа.';
      return false;
    }
    if (!rationale.trim()) {
      errorCode.value = 'aifina.validation.missing_rationale';
      errorMessage.value = 'Укажите основание ручного решения.';
      return false;
    }
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    chosenBasisDocId.value = chosenDocId;
    pairRationale.value = rationale.trim();
    status.value = 'saving';
    try {
      const updated = await opts.transport.resolvePair(
        {
          orgId: expectedOrg,
          pairId: pair.pairId,
          existingDocId: pair.existingDocId,
          expectedExistingRevision: pair.existingRevision,
          candidateDocId: pair.candidateDocId,
          expectedCandidateRevision: pair.candidateRevision,
          chosenDocId,
          rationale: rationale.trim(),
          attemptKey,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const applied = applyDraft(updated, false);
      if (applied) {
        noticeMessage.value = `Ручное решение подтверждено для основания ${chosenDocId}.`;
        focusTargetKey.value = `pair:${pair.pairId}`;
      }
      return applied;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      handleFailure(err, { kind: 'pair', attemptKey });
      return false;
    }
  };

  const postSeparately: OcrMatchReviewController['postSeparately'] = async (attemptKey) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canPost) {
      scrubForRevocation('Недостаточно прав для проведения документа.');
      return false;
    }
    const rec = draft.value;
    if (!rec) return false;
    if (rollbackMode.value) {
      noticeMessage.value = 'Режим отката: проведение отключено. Ручной переход к документу сохранён.';
      return false;
    }
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'saving';
    try {
      const updated = await opts.transport.postDocument(
        {
          orgId: expectedOrg,
          draftId: rec.draftId,
          expectedRevision: rec.revision,
          attemptKey,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const applied = applyDraft(updated, false);
      if (applied) {
        noticeMessage.value = `Документ проведён отдельной командой (групп: ${updated.postingGroupCount}).`;
      }
      return applied;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      handleFailure(err, { kind: 'post', attemptKey, expectedRevision: rec.revision });
      return false;
    }
  };

  const replaceUnreadableFile: OcrMatchReviewController['replaceUnreadableFile'] = async (input) =>
    intakeUpload(input);

  const switchScope = (nextScope: OcrReviewScope): void => {
    const orgChanged = nextScope.orgId !== scope.value.orgId;
    const permChanged = nextScope.permissionVersion !== scope.value.permissionVersion;
    const roleChanged = nextScope.roleId !== scope.value.roleId;
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    scope.value = nextScope;
    if (orgChanged || roleChanged || !nextScope.canRead) {
      // Never leak drafts, thumbnails, or pending keys across organizations/roles.
      draft.value = null;
      editedMinor.value = '';
      selectedArtifactId.value = '';
      chosenBasisDocId.value = '';
      pairRationale.value = '';
      conflict.value = null;
      pendingAttempt.value = null;
      focusTargetKey.value = '';
      localDraftEdits.clear();
      historyStack.value = [];
      noticeMessage.value = '';
      if (!nextScope.canRead) {
        status.value = 'forbidden';
        errorCode.value = 'aifina.auth.permission_revoked';
        errorMessage.value = 'Доступ к документам компании отсутствует.';
      } else {
        status.value = 'idle';
        errorCode.value = '';
        errorMessage.value = '';
      }
      writeOcrMatchRoute({ docId: '', pairId: '', attemptKey: '', focusKey: '' }, 'replace');
      return;
    }
    if (permChanged) {
      scrubForRevocation('Версия прав изменилась. Требуется повторное открытие документа.', nextScope.permissionVersion);
    }
  };

  const expireSession = (): void => {
    const returnKey =
      pendingAttempt.value?.focusReturnKey ||
      (draft.value ? `field:${activeFieldName.value}` : focusTargetKey.value);
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    scope.value = { ...scope.value, sessionExpired: true };
    draft.value = null;
    selectedArtifactId.value = '';
    conflict.value = null;
    focusTargetKey.value = returnKey;
    status.value = 'forbidden';
    errorCode.value = 'aifina.auth.session_expired';
    errorMessage.value = 'Сессия истекла. Войдите снова в разрешённой компании для возврата фокуса по ключу.';
  };

  const restoreSession: OcrMatchReviewController['restoreSession'] = async (nextScope) => {
    if (nextScope.orgId !== scope.value.orgId) {
      // Strictly refuse restoring focus into another organization.
      switchScope(nextScope);
      return false;
    }
    if (!nextScope.canRead) {
      scrubForRevocation('Права отозваны после повторного входа.', nextScope.permissionVersion);
      return false;
    }
    scope.value = { ...nextScope, sessionExpired: false };
    const savedKey = pendingAttempt.value?.attemptKey ?? readOcrMatchRoute().attemptKey;
    const savedFocus = pendingAttempt.value?.focusReturnKey || focusTargetKey.value;
    if (savedKey) {
      const ok = await reconcileAfterDisconnect(savedKey);
      if (ok && savedFocus) focusTargetKey.value = savedFocus;
      return ok;
    }
    const routeDoc = readOcrMatchRoute().docId;
    if (routeDoc) {
      const ok = await openDraft(routeDoc);
      if (ok && savedFocus) focusTargetKey.value = savedFocus;
      return ok;
    }
    status.value = 'idle';
    return true;
  };

  const goBackHistory = async (): Promise<boolean> => {
    if (historyStack.value.length === 0) return false;
    const prevId = historyStack.value[historyStack.value.length - 1] ?? '';
    historyStack.value = historyStack.value.slice(0, -1);
    if (!prevId) return false;
    return openDraft(prevId, { pushHistory: false });
  };

  const restoreFromRoute = async (search?: string): Promise<boolean> => {
    const route = readOcrMatchRoute(search);
    if (route.attemptKey) {
      const ok = await reconcileAfterDisconnect(route.attemptKey);
      if (ok && route.focusKey) focusTargetKey.value = route.focusKey;
      return ok;
    }
    if (route.docId) {
      const ok = await openDraft(route.docId);
      if (ok && route.focusKey) focusTargetKey.value = route.focusKey;
      return ok;
    }
    return false;
  };

  const dispose = (): void => {
    disposed = true;
    activeAbort?.abort();
    activeAbort = null;
  };

  return {
    status,
    scope,
    draft,
    activeFieldName,
    editedMinor,
    selectedArtifactId,
    chosenBasisDocId,
    pairRationale,
    errorMessage,
    errorCode,
    supportRef,
    noticeMessage,
    conflict,
    pendingAttempt,
    focusTargetKey,
    rollbackMode,
    recoveryDurationSecs,
    historyStack,
    intakeUpload,
    openDraft,
    selectField,
    updateEditedValue,
    saveConfirmedField,
    reconcileAfterDisconnect,
    selectArtifact,
    resolvePairConflict,
    postSeparately,
    replaceUnreadableFile,
    switchScope,
    expireSession,
    restoreSession,
    goBackHistory,
    restoreFromRoute,
    scrubForRevocation,
    dispose,
  };
}
