import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import {
  formatMoneyDto,
  parseMoneyDto,
  type CurrencyCode,
  type MoneyDto,
} from '../transport/apiClient';

/** Compatibility mode aligned with `crates/aifina-api/src/routes/action_results.rs`. */
export type UkepCompatibilityMode =
  | 'new_client_new_core'
  | 'old_client_new_core'
  | 'incompatible_client_core';

/** View lifecycle status for UKEP certificate selection and receipt verification. */
export type UkepSignViewStatus =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'read_only'
  | 'no_signer_device'
  | 'signing'
  | 'cancelled'
  | 'pending_recovery'
  | 'confirmed'
  | 'conflict'
  | 'incompatible'
  | 'forbidden'
  | 'unavailable'
  | 'not_found'
  | 'error';

/** Signature status strictly derived from a verified server receipt (never local click). */
export type VerifiedSignatureStatus = 'none' | 'pending_receipt' | 'verified';

/** Delivery status tracked separately from signature confirmation (B62b checklist). */
export type SeparateDeliveryStatus = 'not_requested' | 'queued' | 'accepted_by_operator' | 'rejected';

/** Enrolled signing certificate returned by the local/native provider. */
export interface UkepCertificateOption {
  readonly thumbprint: string;
  readonly subjectLabel: string;
  readonly issuerLabel: string;
  readonly validUntil: string;
  readonly isTestActor?: boolean;
}

/** Signing intent context aligned with `crates/aifina-api/src/routes/ukep/device.rs`. */
export interface UkepSigningContext {
  readonly orgId: string;
  readonly orgTitle: string;
  readonly actorId: string;
  readonly signerLabel: string;
  readonly envelopeId: string;
  readonly documentTitle: string;
  readonly documentRevision: string;
  readonly recipient: string;
  readonly amount: MoneyDto;
  readonly mandateId: string;
  readonly mandateVersion: string;
  readonly permissionVersion: string;
  readonly draftPath: string;
  readonly signedOriginalRef: string | null;
  readonly printedViewRef: string | null;
  readonly expiresAtSecs: number | null;
  readonly lastConfirmedVersion: string;
  readonly deliveryStatus: SeparateDeliveryStatus;
  readonly prepareDisabled?: boolean;
}

/** Verified server receipt returned by `GET /api/v1/actions/{attemptKey}/result` and `GET /api/v1/edo/signatures`. */
export interface UkepReceiptRecord {
  readonly orgId: string;
  readonly envelopeId: string;
  readonly attemptKey: string;
  readonly receiptId: string | null;
  readonly signatureId: string | null;
  readonly signatureStatus: string;
  readonly certThumbprint: string;
  readonly mandateId: string | null;
  readonly payloadStreebog256: string | null;
  readonly signedOriginalRef: string | null;
  readonly printedViewRef: string | null;
  readonly deliveryStatus: SeparateDeliveryStatus;
  readonly verified: boolean;
  readonly effects: number;
  readonly idempotencyReplayed: boolean;
  readonly permissionVersion: string;
}

/** Authenticated session scope passed into the UKEP controller. */
export interface UkepReviewScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly permissionVersion: string;
  readonly clientVersion: string;
  readonly sessionExpired: boolean;
  readonly canRead: boolean;
  readonly canSign: boolean;
}

/** Structured transport error envelope from `aifina-api`. */
export interface UkepTransportError {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly restrictedNoSigner?: boolean;
  readonly draftPath?: string;
  readonly currentVersion?: string;
  readonly retryable?: boolean;
  readonly requestId?: string;
}

/** Pending/unknown_outcome record kept outside destroyed Vue panels. */
export interface UkepPendingAttempt {
  readonly attemptKey: string;
  readonly orgId: string;
  readonly envelopeId: string;
  readonly documentRevision: string;
  readonly certThumbprint: string;
  readonly lastConfirmedVersion: string;
  readonly focusReturnKey: string;
  readonly state: 'pending' | 'unknown_outcome';
  readonly recordedAtMs: number;
}

/** One-time signing challenge matching `aifina_ports::OneTimeSignChallenge`. */
export interface UkepSignChallenge {
  readonly challengeId: string;
  readonly jwsCompact: string;
  readonly issuedAtEpochSeconds: number;
  readonly ttlSeconds: number;
}

/** Optional intent binding matching `routes/ukep/device.rs::IntentBinding`. */
export interface UkepIntentBinding {
  readonly documentRevision: string;
  readonly recipient: string;
  readonly title: string;
  readonly mandateVersion: string;
  readonly amount: MoneyDto;
}

/** Hardware/SKZI signing device port (returns no certs in clean browser). */
export interface UkepDevicePort {
  probeAvailable(): Promise<boolean>;
  listCertificates(): Promise<readonly UkepCertificateOption[]>;
  signChallenge(input: {
    readonly envelopeId: string;
    readonly certThumbprint: string;
    readonly signingIntentJws: string;
    readonly challenge?: UkepSignChallenge | undefined;
    readonly payloadB64?: string | undefined;
  }): Promise<
    | {
        readonly status: 'signed';
        readonly cmsBytes: string;
        readonly cmsByteArray?: readonly number[] | undefined;
        readonly signedAtEpochSeconds?: number | undefined;
        readonly signingApproval?: string | undefined;
      }
    | { readonly status: 'cancelled' }
  >;
}

/** Backend transport port aligned with `ukep.rs` and `action_results.rs`. */
export interface UkepTransportPort {
  loadContext(
    input: { readonly orgId: string; readonly envelopeId: string },
    signal?: AbortSignal,
  ): Promise<UkepSigningContext>;
  prepareSign(
    input: {
      readonly orgId: string;
      readonly envelopeId: string;
      readonly certThumbprint: string;
      readonly documentRevision: string;
      readonly mandateVersion: string;
      readonly recipient?: string | undefined;
      readonly title?: string | undefined;
      readonly amount?: MoneyDto | undefined;
      readonly attemptKey: string;
      readonly clientVersion: string;
    },
    signal?: AbortSignal,
  ): Promise<{
    readonly signingIntentJws: string;
    readonly expiresAtSecs: number;
    readonly challenge?: UkepSignChallenge | undefined;
    readonly payloadB64?: string | undefined;
    readonly binding?: UkepIntentBinding | undefined;
    readonly context: UkepSigningContext;
  }>;
  submitSignature(
    input: {
      readonly orgId: string;
      readonly envelopeId: string;
      readonly certThumbprint: string;
      readonly signingIntentJws: string;
      readonly cmsBytes: string;
      readonly cmsByteArray?: readonly number[] | undefined;
      readonly challenge?: UkepSignChallenge | undefined;
      readonly binding?: UkepIntentBinding | undefined;
      readonly signedAtEpochSeconds?: number | undefined;
      readonly signingApproval?: string | undefined;
      readonly attemptKey: string;
      readonly clientVersion: string;
    },
    signal?: AbortSignal,
  ): Promise<UkepReceiptRecord>;
  readReceipt(
    input: {
      readonly orgId: string;
      readonly attemptKey: string;
      readonly envelopeId: string;
      readonly clientVersion: string;
    },
    signal?: AbortSignal,
  ): Promise<UkepReceiptRecord>;
}

/** URL route parameters enabling direct-link reload and safe focus return. */
export interface UkepSignRouteState {
  readonly section: string;
  readonly envelopeId: string;
  readonly attemptKey: string;
  readonly focusKey: string;
}

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;

function sanitizeToken(raw: string | null | undefined): string {
  const trimmed = (raw ?? '').trim();
  return SAFE_TOKEN_RE.test(trimmed) ? trimmed : '';
}

/** Matches `evaluate_compatibility` in `crates/aifina-api/src/routes/action_results.rs`. */
export function evaluateUkepClientCompatibility(clientVersion: string): {
  readonly mode: UkepCompatibilityMode;
  readonly writeAllowed: boolean;
  readonly readAllowed: boolean;
  readonly actionPrompt: string | null;
} {
  const v = clientVersion.trim();
  if (v === '1' || v === '1.0') {
    return {
      mode: 'new_client_new_core',
      writeAllowed: true,
      readAllowed: true,
      actionPrompt: null,
    };
  }
  if (v === '0.9') {
    return {
      mode: 'old_client_new_core',
      writeAllowed: false,
      readAllowed: true,
      actionPrompt: 'Чтение прежней квитанции разрешено; обновите клиент для новой подписи.',
    };
  }
  return {
    mode: 'incompatible_client_core',
    writeAllowed: false,
    readAllowed: false,
    actionPrompt: 'Используйте поддерживаемый вход для контракта v1.',
  };
}

function asTransportError(err: unknown): UkepTransportError {
  if (err && typeof err === 'object') {
    const rec = err as Partial<UkepTransportError>;
    if (typeof rec.status === 'number' && typeof rec.code === 'string' && typeof rec.message === 'string') {
      return {
        status: rec.status,
        code: rec.code,
        message: rec.message,
        ...(typeof rec.restrictedNoSigner === 'boolean'
          ? { restrictedNoSigner: rec.restrictedNoSigner }
          : {}),
        ...(typeof rec.draftPath === 'string' ? { draftPath: rec.draftPath } : {}),
        ...(typeof rec.currentVersion === 'string' ? { currentVersion: rec.currentVersion } : {}),
        ...(typeof rec.retryable === 'boolean' ? { retryable: rec.retryable } : {}),
        ...(typeof rec.requestId === 'string' ? { requestId: rec.requestId } : {}),
      };
    }
  }
  if (err instanceof Error) {
    return {
      status: 0,
      code: 'aifina.network.disconnected',
      message: err.message || 'Ответ потерян. Проверьте квитанцию в истории по ключу попытки.',
      retryable: true,
    };
  }
  return {
    status: 0,
    code: 'aifina.network.disconnected',
    message: 'Ответ потерян.',
    retryable: true,
  };
}

/** Formats money using the shared strict DTO parser/formatter. */
export function formatUkepMoney(amount: MoneyDto): string {
  const dto = parseMoneyDto({
    minor: String(amount.minor).trim(),
    currency: amount.currency as CurrencyCode,
  });
  return formatMoneyDto(dto);
}

/** Reads direct-link parameters safely without throwing on malformed input. */
export function readUkepSignRoute(search?: string): UkepSignRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  const params = new URLSearchParams(rawSearch);
  return {
    section: sanitizeToken(params.get('section')),
    envelopeId: sanitizeToken(params.get('ukepEnv')),
    attemptKey: sanitizeToken(params.get('attemptKey')),
    focusKey: sanitizeToken(params.get('focusKey')),
  };
}

/** Writes direct-link parameters without dropping unrelated params. */
export function writeUkepSignRoute(
  next: Partial<UkepSignRouteState>,
  mode: 'replace' | 'push' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const map: readonly [keyof UkepSignRouteState, string][] = [
    ['section', 'section'],
    ['envelopeId', 'ukepEnv'],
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
  if (mode === 'push') window.history.pushState({ afUkepEnv: next.envelopeId ?? '' }, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

/** Options to create the B62b UKEP certificate selection controller. */
export interface UkepSigningControllerOptions {
  readonly transport: UkepTransportPort;
  readonly device: UkepDevicePort;
  readonly initialScope: UkepReviewScope;
  readonly rollbackMode?: boolean;
  readonly clockSecs?: () => number;
  readonly clockMs?: () => number;
}

/** Stateful controller surviving panel resize/unmount for pending signing keys. */
export interface UkepSigningController {
  readonly status: Ref<UkepSignViewStatus>;
  readonly scope: ShallowRef<UkepReviewScope>;
  readonly context: ShallowRef<UkepSigningContext | null>;
  readonly certificates: ShallowRef<readonly UkepCertificateOption[]>;
  readonly selectedCertThumbprint: Ref<string>;
  readonly signatureStatus: Ref<VerifiedSignatureStatus>;
  readonly deliveryStatus: Ref<SeparateDeliveryStatus>;
  readonly receipt: ShallowRef<UkepReceiptRecord | null>;
  readonly activeArtifactKind: Ref<'signed_original' | 'printed_view'>;
  readonly compatibilityMode: Ref<UkepCompatibilityMode>;
  readonly draftPath: Ref<string>;
  readonly pendingAttempt: ShallowRef<UkepPendingAttempt | null>;
  readonly focusTargetKey: Ref<string>;
  readonly errorCode: Ref<string>;
  readonly errorMessage: Ref<string>;
  readonly noticeMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly rollbackMode: Ref<boolean>;
  readonly recoveryDurationSecs: Ref<string>;
  readonly localSuccessIgnored: Ref<boolean>;
  readonly confirmedSignatureCount: Ref<number>;
  openEnvelope(envelopeId: string): Promise<boolean>;
  selectCertificate(thumbprint: string): boolean;
  signAndConfirm(attemptKey: string): Promise<boolean>;
  cancelSigning(reason?: string): void;
  recordUntrustedLocalSuccessEvent(): void;
  readReceiptFromHistory(attemptKey?: string): Promise<boolean>;
  openArtifactView(kind: 'signed_original' | 'printed_view'): void;
  switchScope(nextScope: UkepReviewScope): void;
  expireSession(): void;
  restoreSession(nextScope: UkepReviewScope): Promise<boolean>;
  restoreFromRoute(search?: string): Promise<boolean>;
  scrubForRevocation(message?: string, permissionVersion?: string): void;
  dispose(): void;
}

/** Creates the B62b UKEP signing controller enforcing explicit cert choice & receipt verification. */
export function createUkepSigningController(
  opts: UkepSigningControllerOptions,
): UkepSigningController {
  const clockSecs = opts.clockSecs ?? (() => Math.floor(Date.now() / 1000));
  const clockMs = opts.clockMs ?? (() => Date.now());

  const status = ref<UkepSignViewStatus>('idle');
  const scope = shallowRef<UkepReviewScope>(opts.initialScope);
  const context = shallowRef<UkepSigningContext | null>(null);
  const certificates = shallowRef<readonly UkepCertificateOption[]>([]);
  // Strictly empty initially — never auto-select the first certificate!
  const selectedCertThumbprint = ref('');
  const signatureStatus = ref<VerifiedSignatureStatus>('none');
  const deliveryStatus = ref<SeparateDeliveryStatus>('not_requested');
  const receipt = shallowRef<UkepReceiptRecord | null>(null);
  const activeArtifactKind = ref<'signed_original' | 'printed_view'>('signed_original');
  const compatibilityMode = ref<UkepCompatibilityMode>(
    evaluateUkepClientCompatibility(opts.initialScope.clientVersion).mode,
  );
  const draftPath = ref('');
  const pendingAttempt = shallowRef<UkepPendingAttempt | null>(null);
  const focusTargetKey = ref('');
  const errorCode = ref('');
  const errorMessage = ref('');
  const noticeMessage = ref('');
  const supportRef = ref('');
  const rollbackMode = ref(Boolean(opts.rollbackMode));
  const recoveryDurationSecs = ref('');
  const localSuccessIgnored = ref(false);
  const confirmedSignatureCount = ref(0);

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

  const scrubForRevocation = (
    message = 'Полномочие или доступ отозваны. Черновик сохранён, подтверждённых подписей нет.',
    permissionVersion?: string,
  ): void => {
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    const keptDraft = draftPath.value || context.value?.draftPath || '';
    context.value = null;
    certificates.value = [];
    selectedCertThumbprint.value = '';
    receipt.value = null;
    signatureStatus.value = 'none';
    confirmedSignatureCount.value = 0;
    pendingAttempt.value = null;
    draftPath.value = keptDraft;
    if (permissionVersion) {
      scope.value = { ...scope.value, permissionVersion, canRead: false, canSign: false };
    }
    status.value = 'forbidden';
    errorCode.value = 'aifina.auth.permission_revoked';
    errorMessage.value = message;
    writeUkepSignRoute({ envelopeId: '', attemptKey: '', focusKey: '' }, 'replace');
  };

  const applyReceipt = (rec: UkepReceiptRecord): boolean => {
    if (rec.orgId !== scope.value.orgId) {
      scrubForRevocation('Обнаружено несоответствие организации при чтении квитанции.');
      return false;
    }
    if (!rec.verified || !rec.receiptId) {
      // Only a verified server receipt grants signature status.
      receipt.value = rec;
      signatureStatus.value = 'pending_receipt';
      deliveryStatus.value = rec.deliveryStatus;
      noticeMessage.value = 'Квитанция ещё не подтверждена сервером. Статус подписи не присвоен.';
      return false;
    }
    receipt.value = rec;
    signatureStatus.value = 'verified';
    deliveryStatus.value = rec.deliveryStatus;
    confirmedSignatureCount.value = rec.effects > 0 ? rec.effects : 1;
    pendingAttempt.value = null;
    status.value = 'confirmed';
    errorCode.value = '';
    errorMessage.value = '';
    noticeMessage.value = `Подпись подтверждена квитанцией ${rec.receiptId} (сертификат ${rec.certThumbprint}). Статус доставки отдельный: ${rec.deliveryStatus}.`;
    return true;
  };

  const openEnvelope: UkepSigningController['openEnvelope'] = async (envelopeId) => {
    const compat = evaluateUkepClientCompatibility(scope.value.clientVersion);
    compatibilityMode.value = compat.mode;
    if (!compat.readAllowed) {
      status.value = 'incompatible';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = compat.actionPrompt ?? 'Несовместимая версия клиента.';
      return false;
    }
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canRead) {
      scrubForRevocation('Недостаточно прав для просмотра электронного документа.');
      return false;
    }
    const cleanEnv = sanitizeToken(envelopeId);
    if (!cleanEnv) {
      status.value = 'not_found';
      errorMessage.value = 'Некорректная ссылка на конверт.';
      return false;
    }
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'loading';
    errorMessage.value = '';
    noticeMessage.value = '';
    // Clear prior selection so the user always picks a certificate explicitly.
    selectedCertThumbprint.value = '';
    try {
      const ctx = await opts.transport.loadContext(
        { orgId: expectedOrg, envelopeId: cleanEnv },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      if (ctx.orgId !== expectedOrg) {
        scrubForRevocation('Ответ относится к другой организации.');
        return false;
      }
      if (
        scope.value.permissionVersion &&
        ctx.permissionVersion &&
        ctx.permissionVersion !== scope.value.permissionVersion
      ) {
        scrubForRevocation('Версия прав изменилась.', ctx.permissionVersion);
        return false;
      }
      context.value = ctx;
      draftPath.value = ctx.draftPath;
      deliveryStatus.value = ctx.deliveryStatus;
      writeUkepSignRoute({ section: 'edo', envelopeId: cleanEnv }, 'replace');

      if (!compat.writeAllowed) {
        // Compatible read-only client (0.9): show document context & receipt reads, block writes.
        certificates.value = [];
        status.value = 'read_only';
        noticeMessage.value =
          compat.actionPrompt ?? 'Доступно только чтение прежнего результата.';
        return true;
      }

      if (ctx.prepareDisabled || rollbackMode.value) {
        certificates.value = [];
        status.value = 'unavailable';
        errorCode.value = 'aifina.edo.prepare_disabled';
        errorMessage.value =
          'Создание новой подписи временно отключено. Просмотр квитанций и черновик сохранены.';
        return false;
      }

      const available = await opts.device.probeAvailable();
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      if (!available) {
        certificates.value = [];
        status.value = 'no_signer_device';
        errorCode.value = 'aifina.edo.no_signer_device';
        errorMessage.value =
          'В чистом браузере нет средства подписи. Черновик сохранён — откройте поддерживаемую установку.';
        return false;
      }
      // Exclude test/fake executors explicitly.
      const rawCerts = await opts.device.listCertificates();
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const realCerts = rawCerts.filter((c) => !c.isTestActor);
      certificates.value = realCerts;
      if (realCerts.length === 0) {
        status.value = 'no_signer_device';
        errorCode.value = 'aifina.edo.no_certificates';
        errorMessage.value =
          'Не найдено действующих сертификатов подписи. Черновик сохранён.';
        return false;
      }
      status.value = 'ready';
      return true;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const prob = asTransportError(err);
      supportRef.value = prob.requestId ?? '';
      if (prob.status === 401) {
        expireSession();
        return false;
      }
      if (prob.status === 403 && prob.restrictedNoSigner) {
        draftPath.value = prob.draftPath || `/edo/envelopes/${cleanEnv}`;
        certificates.value = [];
        status.value = 'no_signer_device';
        errorCode.value = prob.code;
        errorMessage.value = prob.message;
        return false;
      }
      if (prob.status === 403 || prob.code.startsWith('aifina.auth.')) {
        scrubForRevocation(prob.message);
        return false;
      }
      if (prob.status === 404) {
        context.value = null;
        status.value = 'not_found';
        errorCode.value = prob.code;
        errorMessage.value = 'Конверт не найден. Подстановка другого объекта запрещена.';
        return false;
      }
      if (prob.status === 503) {
        status.value = 'unavailable';
        errorCode.value = prob.code;
        errorMessage.value = prob.message;
        return false;
      }
      status.value = 'error';
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      return false;
    }
  };

  const selectCertificate = (thumbprint: string): boolean => {
    const found = certificates.value.find((c) => c.thumbprint === thumbprint && !c.isTestActor);
    if (!found) {
      errorCode.value = 'aifina.edo.invalid_certificate';
      errorMessage.value = 'Выбранный сертификат недоступен или является тестовым.';
      return false;
    }
    selectedCertThumbprint.value = found.thumbprint;
    focusTargetKey.value = `cert:${found.thumbprint}`;
    errorMessage.value = '';
    return true;
  };

  const signAndConfirm: UkepSigningController['signAndConfirm'] = async (attemptKey) => {
    const compat = evaluateUkepClientCompatibility(scope.value.clientVersion);
    compatibilityMode.value = compat.mode;
    if (!compat.writeAllowed) {
      status.value = 'incompatible';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = compat.actionPrompt ?? 'Запись запрещена для этой версии клиента.';
      return false;
    }
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canSign) {
      scrubForRevocation('Полномочие на подписание отозвано. Черновик сохранён.');
      return false;
    }
    const ctx = context.value;
    if (!ctx) return false;
    if (rollbackMode.value || ctx.prepareDisabled) {
      status.value = 'unavailable';
      errorCode.value = 'aifina.edo.prepare_disabled';
      errorMessage.value = 'Подписание отключено. Используйте просмотр квитанции.';
      return false;
    }
    if (!selectedCertThumbprint.value) {
      errorCode.value = 'aifina.edo.certificate_required';
      errorMessage.value = 'Выберите сертификат явно. Автоматический выбор первого сертификата запрещён.';
      focusTargetKey.value = 'cert:select';
      return false;
    }
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const cert = selectedCertThumbprint.value;
    const ctrl = nextAbort();
    pendingAttempt.value = {
      attemptKey,
      orgId: expectedOrg,
      envelopeId: ctx.envelopeId,
      documentRevision: ctx.documentRevision,
      certThumbprint: cert,
      lastConfirmedVersion: ctx.lastConfirmedVersion,
      focusReturnKey: `cert:${cert}`,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    writeUkepSignRoute(
      { attemptKey, envelopeId: ctx.envelopeId, focusKey: `cert:${cert}` },
      'replace',
    );
    status.value = 'signing';
    errorMessage.value = '';
    try {
      const prepared = await opts.transport.prepareSign(
        {
          orgId: expectedOrg,
          envelopeId: ctx.envelopeId,
          certThumbprint: cert,
          documentRevision: ctx.documentRevision,
          mandateVersion: ctx.mandateVersion,
          recipient: ctx.recipient,
          title: ctx.documentTitle,
          amount: ctx.amount,
          attemptKey,
          clientVersion: scope.value.clientVersion,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      if (prepared.expiresAtSecs <= clockSecs()) {
        pendingAttempt.value = null;
        status.value = 'conflict';
        errorCode.value = 'aifina.edo.challenge_expired';
        errorMessage.value = 'Срок действия запроса на подпись истёк. Черновик сохранён.';
        return false;
      }
      const signed = await opts.device.signChallenge({
        envelopeId: ctx.envelopeId,
        certThumbprint: cert,
        signingIntentJws: prepared.signingIntentJws,
        ...(prepared.challenge ? { challenge: prepared.challenge } : {}),
        ...(prepared.payloadB64 ? { payloadB64: prepared.payloadB64 } : {}),
      });
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      if (signed.status === 'cancelled') {
        pendingAttempt.value = null;
        signatureStatus.value = 'none';
        confirmedSignatureCount.value = 0;
        status.value = 'cancelled';
        noticeMessage.value = 'Действие отменено в средстве подписи. Черновик сохранён.';
        return false;
      }
      if (prepared.expiresAtSecs <= clockSecs()) {
        pendingAttempt.value = null;
        signatureStatus.value = 'none';
        status.value = 'conflict';
        errorCode.value = 'aifina.edo.challenge_expired';
        errorMessage.value = 'Запрос на подпись истёк до подтверждения. Черновик сохранён.';
        return false;
      }
      const confirmed = await opts.transport.submitSignature(
        {
          orgId: expectedOrg,
          envelopeId: ctx.envelopeId,
          certThumbprint: cert,
          signingIntentJws: prepared.signingIntentJws,
          cmsBytes: signed.cmsBytes,
          ...(signed.cmsByteArray ? { cmsByteArray: signed.cmsByteArray } : {}),
          ...(prepared.challenge ? { challenge: prepared.challenge } : {}),
          ...(prepared.binding ? { binding: prepared.binding } : {}),
          ...(signed.signedAtEpochSeconds !== undefined
            ? { signedAtEpochSeconds: signed.signedAtEpochSeconds }
            : {}),
          ...(signed.signingApproval ? { signingApproval: signed.signingApproval } : {}),
          attemptKey,
          clientVersion: scope.value.clientVersion,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      return applyReceipt(confirmed);
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const prob = asTransportError(err);
      supportRef.value = prob.requestId ?? '';
      if (prob.status === 401) {
        expireSession();
        return false;
      }
      if (prob.status === 403 && prob.restrictedNoSigner) {
        pendingAttempt.value = null;
        draftPath.value = prob.draftPath || ctx.draftPath;
        status.value = 'no_signer_device';
        errorCode.value = prob.code;
        errorMessage.value = prob.message;
        return false;
      }
      if (prob.status === 403 || prob.code.startsWith('aifina.auth.')) {
        pendingAttempt.value = null;
        scrubForRevocation(prob.message);
        return false;
      }
      if (prob.status === 409) {
        pendingAttempt.value = null;
        status.value = 'conflict';
        errorCode.value = prob.code;
        errorMessage.value = `${prob.message} (попытка: ${attemptKey}, последняя версия: ${ctx.lastConfirmedVersion}, текущая: ${prob.currentVersion ?? '—'})`;
        return false;
      }
      if (prob.status === 426) {
        pendingAttempt.value = null;
        status.value = 'incompatible';
        errorCode.value = prob.code;
        errorMessage.value = prob.message;
        return false;
      }
      if (prob.status === 0 || prob.retryable) {
        pendingAttempt.value = {
          attemptKey,
          orgId: expectedOrg,
          envelopeId: ctx.envelopeId,
          documentRevision: ctx.documentRevision,
          certThumbprint: cert,
          lastConfirmedVersion: ctx.lastConfirmedVersion,
          focusReturnKey: `cert:${cert}`,
          state: 'unknown_outcome',
          recordedAtMs: clockMs(),
        };
        signatureStatus.value = 'pending_receipt';
        status.value = 'pending_recovery';
        errorCode.value = prob.code;
        errorMessage.value =
          'Ответ потерян. Локальное событие не подтверждает подпись — проверьте квитанцию в истории.';
        return false;
      }
      pendingAttempt.value = null;
      status.value = 'error';
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      return false;
    }
  };

  const cancelSigning = (reason = 'Действие отменено пользователем. Черновик сохранён.'): void => {
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    pendingAttempt.value = null;
    signatureStatus.value = 'none';
    confirmedSignatureCount.value = 0;
    status.value = 'cancelled';
    noticeMessage.value = reason;
    errorMessage.value = '';
  };

  const recordUntrustedLocalSuccessEvent = (): void => {
    // Local success event MUST NEVER set signatureStatus = 'verified'.
    localSuccessIgnored.value = true;
    if (signatureStatus.value !== 'verified') {
      signatureStatus.value = 'pending_receipt';
      noticeMessage.value =
        'Локальное событие успеха недостаточно. Ожидается проверенная серверная квитанция.';
    }
  };

  const readReceiptFromHistory: UkepSigningController['readReceiptFromHistory'] = async (
    explicitKey,
  ) => {
    const compat = evaluateUkepClientCompatibility(scope.value.clientVersion);
    compatibilityMode.value = compat.mode;
    if (!compat.readAllowed) {
      status.value = 'incompatible';
      errorCode.value = 'aifina.contract.incompatible_version';
      errorMessage.value = compat.actionPrompt ?? 'Несовместимая версия клиента.';
      return false;
    }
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
    const envId = pendingAttempt.value?.envelopeId || context.value?.envelopeId || '';
    status.value = 'loading';
    try {
      const rec = await opts.transport.readReceipt(
        {
          orgId: expectedOrg,
          attemptKey: key,
          envelopeId: envId,
          clientVersion: scope.value.clientVersion,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      recoveryDurationSecs.value = ((clockMs() - startedMs) / 1000).toFixed(4);
      return applyReceipt(rec);
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const prob = asTransportError(err);
      if (prob.status === 401) {
        expireSession();
        return false;
      }
      if (prob.status === 403) {
        scrubForRevocation(prob.message);
        return false;
      }
      status.value = prob.status === 503 ? 'unavailable' : 'error';
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      return false;
    }
  };

  const openArtifactView = (kind: 'signed_original' | 'printed_view'): void => {
    activeArtifactKind.value = kind;
  };

  const switchScope = (nextScope: UkepReviewScope): void => {
    const orgChanged = nextScope.orgId !== scope.value.orgId;
    const roleChanged = nextScope.roleId !== scope.value.roleId;
    const permChanged = nextScope.permissionVersion !== scope.value.permissionVersion;
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    scope.value = nextScope;
    compatibilityMode.value = evaluateUkepClientCompatibility(nextScope.clientVersion).mode;
    if (orgChanged || roleChanged || permChanged || !nextScope.canRead) {
      context.value = null;
      certificates.value = [];
      selectedCertThumbprint.value = '';
      receipt.value = null;
      signatureStatus.value = 'none';
      confirmedSignatureCount.value = 0;
      pendingAttempt.value = null;
      focusTargetKey.value = '';
      draftPath.value = '';
      noticeMessage.value = '';
      status.value = nextScope.canRead ? 'idle' : 'forbidden';
      errorMessage.value = nextScope.canRead
        ? permChanged
          ? 'Версия прав изменилась. Откройте документ заново.'
          : ''
        : 'Доступ к документам компании отсутствует.';
      writeUkepSignRoute({ envelopeId: '', attemptKey: '', focusKey: '' }, 'replace');
    }
  };

  const expireSession = (): void => {
    const returnKey = pendingAttempt.value?.focusReturnKey || focusTargetKey.value;
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    scope.value = { ...scope.value, sessionExpired: true };
    context.value = null;
    certificates.value = [];
    receipt.value = null;
    focusTargetKey.value = returnKey;
    status.value = 'forbidden';
    errorCode.value = 'aifina.auth.session_expired';
    errorMessage.value = 'Сессия истекла. Войдите в разрешённой компании для возврата фокуса по ключу.';
  };

  const restoreSession: UkepSigningController['restoreSession'] = async (nextScope) => {
    if (nextScope.orgId !== scope.value.orgId) {
      switchScope(nextScope);
      return false;
    }
    if (!nextScope.canRead) {
      scrubForRevocation('Права отозваны после повторного входа.', nextScope.permissionVersion);
      return false;
    }
    scope.value = { ...nextScope, sessionExpired: false };
    const savedKey = pendingAttempt.value?.attemptKey ?? readUkepSignRoute().attemptKey;
    const savedFocus = pendingAttempt.value?.focusReturnKey || focusTargetKey.value;
    if (savedKey) {
      const ok = await readReceiptFromHistory(savedKey);
      if (savedFocus) focusTargetKey.value = savedFocus;
      return ok;
    }
    const routeEnv = readUkepSignRoute().envelopeId;
    if (routeEnv) {
      const ok = await openEnvelope(routeEnv);
      if (savedFocus) focusTargetKey.value = savedFocus;
      return ok;
    }
    status.value = 'idle';
    return true;
  };

  const restoreFromRoute = async (search?: string): Promise<boolean> => {
    const route = readUkepSignRoute(search);
    if (route.attemptKey) {
      return readReceiptFromHistory(route.attemptKey);
    }
    if (route.envelopeId) {
      return openEnvelope(route.envelopeId);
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
    context,
    certificates,
    selectedCertThumbprint,
    signatureStatus,
    deliveryStatus,
    receipt,
    activeArtifactKind,
    compatibilityMode,
    draftPath,
    pendingAttempt,
    focusTargetKey,
    errorCode,
    errorMessage,
    noticeMessage,
    supportRef,
    rollbackMode,
    recoveryDurationSecs,
    localSuccessIgnored,
    confirmedSignatureCount,
    openEnvelope,
    selectCertificate,
    signAndConfirm,
    cancelSigning,
    recordUntrustedLocalSuccessEvent,
    readReceiptFromHistory,
    openArtifactView,
    switchScope,
    expireSession,
    restoreSession,
    restoreFromRoute,
    scrubForRevocation,
    dispose,
  };
}
