import {
  formatMoneyDto,
  parseMoneyDto,
  parsePrefixedUlid,
  type CurrencyCode,
  type MinorUnitsStr,
  type MoneyDto,
} from '../transport/apiClient';

export const TAX_EXPORT_VIEW_KEY = 'ru.tks.export';
export const TAX_PREPARE_VIEW_KEY = 'ru.tks.prepare';
export const TAX_OUTBOX_VIEW_KEY = 'ru.tks.outbox';
export const TAX_OUTBOX_PAGE_VIEW_KEY = 'ru.tks.outbox.page';
export const TAX_HISTORY_PATH = '/api/v1/tax/returns/history';
export const TAX_FILING_CLIENT_VERSION = '1.0';

export const TAX_MSG_FORBIDDEN = 'Доступ к декларации или выгрузке отозван. Детали и незавершённый файл скрыты.';
export const TAX_MSG_ARCHIVE_DENIED = 'Доступ к архиву документов настраивается отдельно от отчёта и недоступен.';
export const TAX_MSG_BINDING_MISMATCH = 'Файл отчёта или его хэш не совпадают с выбранной версией. Подмена заблокирована до подписи.';
export const TAX_MSG_INCOMPLETE_PARTS = 'Набор частей периода неполон. Выгрузка и подготовка подписи удержаны до проведения недостающих частей.';
export const TAX_MSG_KS_REFUSAL = 'Обнаружена критическая ошибка контрольных соотношений формы. Подпись недоступна.';
export const TAX_MSG_STALE_RULE = 'Правило или канал обновления неприменимы для нового расчёта. Ранее сохранённый снимок доступен для чтения по праву.';
export const TAX_MSG_INSTALLER_CANNOT_PUBLISH = 'Установщик пакета не может одобрять публикацию и не продлевает лицензию.';
export const TAX_MSG_NO_SIGNER = 'Штатное средство подписи не подключено. Подпись не выполнена; вернитесь к этой же форме на поддерживаемой установке.';
export const TAX_MSG_SELECT_CERT = 'Выберите сертификат явно. Автоматический выбор первого сертификата запрещён.';
export const TAX_MSG_ASSISTANT_FORBIDDEN = 'Помощник не может подписывать или отправлять декларацию. Требуется личное подтверждение подписанта.';
export const TAX_MSG_MANDATE_REVOKED = 'Доверенность или подтверждение подписанта просрочены либо отозваны. Очередь не изменена.';
export const TAX_MSG_CONSENT_INVALIDATED = 'Состав, версия, сумма или адресат изменились. Подпись сброшена; подтвердите отправку заново.';
export const TAX_MSG_UNKNOWN_OUTCOME = 'Ответ сервера не получен. Не повторяйте отправку из этого окна — выполните сверку по ключу Q2.';
export const TAX_MSG_SUBMIT_DISABLED = 'Постановка новых отправок временно закрыта (503). Сверка по ключу Q2 остаётся доступной.';
export const TAX_MSG_EXPORT_DISABLED = 'Выгрузка временно недоступна (503). Проверьте статус позже.';
export const TAX_MSG_OLD_CLIENT = 'Старая версия клиента работает только на чтение истории. Создание и отправка новых версий заблокированы.';
export const TAX_MSG_ORG_MISMATCH = 'Получены данные другой организации. Просмотр заблокирован.';
export const TAX_MSG_BAD_AUTHORITY = 'Код налогового органа должен состоять ровно из 4 цифр.';
export const TAX_MSG_MISSING_HUMAN_PROOF = 'Требуется действующее подтверждение подписанта (HumanActorProof). Очередь не изменена.';
export const TAX_MSG_INVALID_RESPONSE = 'Ответ сервера не соответствует контракту декларации.';
export const TAX_MSG_QUEUED_ONLY = 'Принято в очередь (QUEUED). Внешняя передача и приём оператором НЕ подтверждены.';
export const TAX_MSG_RECEIPTS_READ_ONLY =
  'Поиск квитанций выполнен без исходящей отправки и без повторной подписи.';
export const TAX_MSG_INCOMPLETE_TAIL =
  'Ответ списка исходящих неполон (курсор не продвинут или нет nextCursor). Хвост очереди не отброшен — повторите чтение.';
export const TAX_MSG_HISTORY_SIDE_EFFECT =
  'Ответ истории нарушает контракт чтения (обнаружен признак отправки или требования подписи).';
export const TAX_MSG_EMPTY_HISTORY_UNCERTAIN =
  'Ответ поиска пуст. Неопределённость по отправлению сохраняется — не повторяйте отправку, выполните сверку позже.';
export const TAX_MSG_CONFLICT_HOLD =
  'Обнаружено противоречие в квитанциях (CONFLICT_HOLD). Требуется ручной разбор дежурным.';
export const TAX_MSG_SENT_RECONCILE =
  'Статус SENT — исход у оператора неизвестен. Требуется сверка без повторной отправки.';
export const TAX_MSG_SELECTOR_REQUIRED =
  'Укажите хотя бы один идентификатор поиска: ключ Q2, отправление S2 или версию R2.';

export type TaxFilingTab = 'export' | 'sign' | 'submit' | 'receipts';
export type TaxReturnStatus = 'DRAFT' | 'READY_FOR_SIGN' | 'FILED_LOCKED' | 'REJECTED';
export type TaxFailureKind =
  | ''
  | 'forbidden'
  | 'incomplete_parts'
  | 'ks_critical_refusal'
  | 'binding_mismatch'
  | 'stale_rule'
  | 'installer_denied'
  | 'unavailable'
  | 'incompatible_client'
  | 'org_mismatch'
  | 'no_signer'
  | 'mandate_revoked'
  | 'assistant_forbidden'
  | 'unknown_outcome'
  | 'validation';

export type TaxReturnControlIssue = Readonly<{
  code: string;
  severity: 'critical' | 'warning';
  message: string;
  field?: string | undefined;
}>;

export type TaxReturnRegisterLink = Readonly<{
  id: string;
  kind: 'rule' | 'register' | 'operation' | 'lot';
  label: string;
  targetRef: string;
}>;

export type TaxReturnSnapshotItem = Readonly<{
  returnId: string;
  label: string;
  orgId: string;
  formKnd: string;
  formVersion: string;
  reportingPeriod: string;
  monthSlice: string;
  ruleRevision: string;
  knowledgeAt?: string | undefined;
  status: TaxReturnStatus;
  contentSha256: string;
  baseAmount: MoneyDto | null;
  taxAmount: MoneyDto | null;
  deltaAmount?: MoneyDto | null | undefined;
  receiptId: string;
  operatorName: string;
  operatorDocflowId: string;
  state: string;
  ruleStale?: boolean | undefined;
  staleReason?: string | undefined;
  missingParts?: readonly string[] | undefined;
  controlIssues?: readonly TaxReturnControlIssue[] | undefined;
  registers: readonly TaxReturnRegisterLink[];
}>;

export type TaxReturnExportArtifact = Readonly<{
  aggregateId: string;
  status: TaxReturnStatus;
  contentSha256: string;
  formKnd: string;
  formVersion: string;
  xmlB64: string;
  pdfB64: string;
  historical: boolean;
  signingAllowed: boolean;
  archiveAccess: boolean;
  digestToSign: string;
  authorityCode: string;
}>;

export type TaxReturnArchiveSummary = Readonly<{
  archiveId: string;
  originalCount: number;
  totalAmount: MoneyDto | null;
}>;

export type TaxReturnCertificate = Readonly<{
  thumbprint: string;
  subjectLabel: string;
  issuerLabel: string;
  validUntil: string;
  revoked?: boolean | undefined;
}>;

export type TaxReturnMchdAttachment = Readonly<{
  formatVersion: 'FNS_5_02' | 'FNS_5_03' | 'EMCHD_1_003';
  mchdGuid: string;
  xmlB64: string;
  signatureB64: string;
}>;

export type TaxReturnMandate = Readonly<{
  mchdGuid: string;
  formatVersion: 'FNS_5_02' | 'FNS_5_03' | 'EMCHD_1_003';
  validUntilEpochMs: number;
  revoked: boolean;
  holderLabel: string;
  xmlB64?: string | undefined;
  signatureB64?: string | undefined;
}>;

export type TaxReturnPrepareContext = Readonly<{
  aggregateId: string;
  status: TaxReturnStatus;
  contentSha256: string;
  formKnd: string;
  formVersion: string;
  xmlB64: string;
  digestToSign: string;
  authorityCode: string;
  amount: MoneyDto | null;
  periodLabel: string;
  mandate: TaxReturnMandate | null;
  confirmationExpiresAtMs: number | null;
}>;

export type TaxReturnSignedPayload = Readonly<{
  returnId: string;
  contentSha256: string;
  digestToSign: string;
  authorityCode: string;
  certThumbprint: string;
  certLabel: string;
  signatureB64: string;
  signedAtMs: number;
  mchdGuid: string;
  mchd?: TaxReturnMchdAttachment | undefined;
}>;

export type TaxReturnSubmitResult = Readonly<{
  aggregateId: string;
  attemptKey: string;
  returnId: string;
  artifactSha256: string;
  status: 'QUEUED';
  deliveryConfirmed: false;
  operatorVerified: false;
  cmdReceiptId: string;
  idempotencyReplayed: boolean;
}>;

export type TaxReturnReceiptLookup = Readonly<{
  result: 'queued' | 'unknown_outcome' | 'rejected_no_effect' | 'accepted' | 'not_found';
  attemptKey: string;
  submissionId: string;
  returnId: string;
  deliveryConfirmed: boolean;
  operatorVerified: boolean;
  retryAllowed: boolean;
  cancelAllowed: boolean;
  receiptId: string;
  effects: number;
  code: string;
}>;

export type TaxChannelNoticeKind =
  | 'none'
  | 'operator_unconfigured'
  | 'queued_waiting'
  | 'sent_needs_reconcile'
  | 'clarification_requested'
  | 'conflict_hold'
  | 'accepted'
  | 'rejected';

export type TaxReceiptStageEvent = Readonly<{
  id: string;
  messageId: string;
  stage: string;
  evidenceStatus: string;
  schemaVersion: number | null;
  evidenceSha256: string;
  evidenceRef: string;
  sourceKind: string;
  reasonCode: string;
  occurredAtMs: number | null;
  recordedAtMs: number | null;
}>;

export type TaxReceiptDiscrepancy = Readonly<{
  id: string;
  discrepancyKind: string;
  originalAttemptKey: string;
  existingTerminalStage: string;
  incomingStage: string;
  messageId: string;
  detail: string;
  recordedAtMs: number | null;
}>;

export type TaxReceiptHistoryItem = Readonly<{
  attemptKey: string;
  submissionId: string;
  returnId: string;
  fnsAuthorityCode: string;
  formKnd: string;
  artifactSha256: string;
  docflowId: string;
  operatorName: string;
  operatorDocflowId: string;
  rawState: string;
  confirmedTerminalStage: string | null;
  evidenceStatus: string;
  needsReconciliation: boolean;
  outboxStatus: string;
  updatedAtMs: number | null;
  confirmedEventCount: number;
  legacyEventCount: number;
  discrepancyCount: number;
  events: readonly TaxReceiptStageEvent[];
  discrepancies: readonly TaxReceiptDiscrepancy[];
}>;

export type TaxReceiptHistoryResult = Readonly<{
  items: readonly TaxReceiptHistoryItem[];
  checkedAtMs: number | null;
  outboundTriggered: boolean;
  signingRequired: boolean;
}>;

export type TaxOutboxRow = Readonly<{
  id: string;
  snapshotId: string;
  artifactSha256: string;
  state: string;
  operatorName: string;
  operatorDocflowId: string;
}>;

export type TaxOutboxPageResult = Readonly<{
  items: readonly TaxOutboxRow[];
  nextCursor: string | null;
  hasMore: boolean;
  complete: boolean;
  requestedLimit: number;
}>;

export type TaxPreviousReceiptPointer = Readonly<{
  attemptKey: string;
  submissionId: string;
  returnId: string;
}>;

export function isReceiptRejected(item: TaxReceiptHistoryItem): boolean {
  return item.confirmedTerminalStage === 'REJECTED' || item.rawState === 'REJECTED';
}

export function hasReceiptConflict(item: TaxReceiptHistoryItem): boolean {
  return (
    item.evidenceStatus === 'CONFLICT_HOLD' ||
    item.discrepancyCount > 0 ||
    item.discrepancies.length > 0
  );
}

export function classifyTaxChannelNotice(item: TaxReceiptHistoryItem): TaxChannelNoticeKind {
  if (hasReceiptConflict(item)) return 'conflict_hold';
  if (item.confirmedTerminalStage === 'REJECTED') return 'rejected';
  if (item.confirmedTerminalStage === 'ACCEPTED') return 'accepted';
  if (
    item.rawState === 'CLARIFICATION_REQUESTED' ||
    item.events.some((ev) => ev.stage === 'CLARIFICATION_REQUESTED')
  ) {
    return 'clarification_requested';
  }
  if (item.needsReconciliation || item.rawState === 'SENT') return 'sent_needs_reconcile';
  if (item.rawState === 'OPERATOR_UNCONFIGURED') return 'operator_unconfigured';
  if (item.rawState === 'QUEUED') return 'queued_waiting';
  return 'none';
}

export function taxChannelNoticeLabel(kind: TaxChannelNoticeKind): string {
  switch (kind) {
    case 'operator_unconfigured':
      return 'Не настроен канал оператора — ответственный: администратор организации';
    case 'queued_waiting':
      return 'В очереди (QUEUED) — внешняя передача ещё не подтверждена';
    case 'sent_needs_reconcile':
      return 'Передано в канал (SENT) — нужна сверка, повтор запрещён';
    case 'clarification_requested':
      return 'Запрос уточнения — требуется ответ уполномоченного сотрудника';
    case 'conflict_hold':
      return 'Конфликт квитанций — передано на ручной разбор';
    case 'accepted':
      return 'Принято (конечная квитанция ACCEPTED)';
    case 'rejected':
      return 'Отказ (конечная квитанция REJECTED) — откройте отчёт для отдельного исправления';
    case 'none':
      return 'Статус зафиксирован без подтверждённого итога';
  }
}

export function taxChannelResponsibleLabel(kind: TaxChannelNoticeKind): string {
  switch (kind) {
    case 'operator_unconfigured':
      return 'Администратор организации';
    case 'conflict_hold':
    case 'sent_needs_reconcile':
      return 'Дежурный по обмену ТКС';
    case 'clarification_requested':
      return 'Главный бухгалтер';
    case 'rejected':
      return 'Главный бухгалтер (исправление)';
    case 'accepted':
      return 'Завершено';
    case 'queued_waiting':
    case 'none':
      return 'Ожидание оператора';
  }
}

export function formatTaxCheckedAt(epochMs: number | null): string {
  if (epochMs === null || !Number.isFinite(epochMs) || epochMs <= 0) return '—';
  try {
    return new Date(epochMs).toISOString();
  } catch {
    return '—';
  }
}

export type TaxReturnPendingSubmission = Readonly<{
  attemptKey: string;
  submissionId: string;
  returnId: string;
  contentSha256: string;
  authorityCode: string;
  status: 'submitting' | 'queued' | 'unknown_outcome' | 'rejected';
  deliveryConfirmed: false;
  operatorVerified: false;
  retryAllowed: false;
  cmdReceiptId: string;
  sendCount: number;
  errorCode: string;
  note: string;
}>;

export type TaxReturnScope = Readonly<{
  orgId: string;
  actorId: string;
  roleId: string;
  permissionVersion: string;
  clientVersion: string;
  sessionExpired: boolean;
  canRead: boolean;
  canExport: boolean;
  canSign: boolean;
  canSubmit: boolean;
  canReadArchive: boolean;
  isAssistantActor: boolean;
  archiveDocumentId?: string | undefined;
}>;

export type TaxReturnRouteState = Readonly<{
  view: TaxFilingTab;
  returnId: string;
  filter: string;
  attemptKey: string;
  submissionId: string;
  focusKey: string;
}>;

export class TaxFilingProblem extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryable: boolean;
  readonly supportRef: string;
  readonly issues: readonly TaxReturnControlIssue[];
  readonly missingParts: readonly string[];

  constructor(opts: {
    message: string;
    status: number;
    code: string;
    retryable?: boolean;
    supportRef?: string;
    issues?: readonly TaxReturnControlIssue[];
    missingParts?: readonly string[];
  }) {
    super(opts.message);
    this.name = 'TaxFilingProblem';
    this.status = opts.status;
    this.code = opts.code;
    this.retryable = Boolean(opts.retryable);
    this.supportRef = opts.supportRef ?? '';
    this.issues = opts.issues ?? [];
    this.missingParts = opts.missingParts ?? [];
  }
}

export interface TaxReturnFilingPort {
  listOutbox(scope: TaxReturnScope, signal?: AbortSignal): Promise<readonly TaxReturnSnapshotItem[]>;
  exportReturn(
    input: {
      scope: TaxReturnScope;
      returnId: string;
      expectedContentSha256: string;
      attemptKey: string;
    },
    signal?: AbortSignal,
  ): Promise<TaxReturnExportArtifact>;
  reconcileExport(
    input: { scope: TaxReturnScope; attemptKey: string },
    signal?: AbortSignal,
  ): Promise<TaxReturnExportArtifact | null>;
  inspectArchive(
    input: { scope: TaxReturnScope; documentId: string },
    signal?: AbortSignal,
  ): Promise<TaxReturnArchiveSummary>;
  prepareForSigning(
    input: {
      scope: TaxReturnScope;
      returnId: string;
      expectedContentSha256: string;
      authorityCode?: string;
    },
    signal?: AbortSignal,
  ): Promise<TaxReturnPrepareContext>;
  submitSignedReturn(
    input: {
      scope: TaxReturnScope;
      returnId: string;
      submissionId: string;
      attemptKey: string;
      authorityCode: string;
      signatureB64: string;
      humanProofToken: string;
      mchd?: TaxReturnMchdAttachment;
    },
    signal?: AbortSignal,
  ): Promise<TaxReturnSubmitResult>;
  lookupReceiptByKey(
    input: { scope: TaxReturnScope; attemptKey: string },
    signal?: AbortSignal,
  ): Promise<TaxReturnReceiptLookup>;
  lookupHistory?(
    input: {
      scope: TaxReturnScope;
      attemptKey?: string;
      submissionId?: string;
      returnId?: string;
    },
    signal?: AbortSignal,
  ): Promise<TaxReceiptHistoryResult>;
  loadOutboxPage?(
    input: { scope: TaxReturnScope; afterId?: string; limit?: number },
    signal?: AbortSignal,
  ): Promise<TaxOutboxPageResult>;
}

export interface TaxReturnSignerPort {
  readonly available: boolean;
  readonly providerLabel: string;
  listCertificates(signal?: AbortSignal): Promise<readonly TaxReturnCertificate[]>;
  signDigest(
    input: {
      returnId: string;
      contentSha256: string;
      digestToSign: string;
      authorityCode: string;
      certThumbprint: string;
    },
    signal?: AbortSignal,
  ): Promise<{ signatureB64: string }>;
}

const SHA256_RE = /^[0-9a-f]{64}$/;
const TAX_ID_RE = /^tax_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;
const CROCKFORD_B32 = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const AUTHORITY_CODE_RE = /^\d{4}$/;
const SAFE_KEY_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const MINOR_STR_RE = /^(?:0|-?[1-9][0-9]{0,18})$/;
const ISO_CURRENCY_RE = /^[A-Z]{3}$/;

export function isTaxId(raw: string): boolean {
  return TAX_ID_RE.test(raw.trim());
}

export function generateTaxId(): string {
  let time = BigInt(Date.now());
  const chars = new Array<string>(26);
  for (let i = 9; i >= 0; i -= 1) {
    chars[i] = CROCKFORD_B32[Number(time & 31n)] ?? '0';
    time >>= 5n;
  }
  const randomBytes = new Uint8Array(10);
  if (typeof globalThis.crypto !== 'undefined' && typeof globalThis.crypto.getRandomValues === 'function') {
    globalThis.crypto.getRandomValues(randomBytes);
  } else {
    for (let i = 0; i < randomBytes.length; i += 1) {
      randomBytes[i] = Math.floor(Math.random() * 256);
    }
  }
  let rand = 0n;
  for (const byte of randomBytes) {
    rand = (rand << 8n) | BigInt(byte);
  }
  for (let i = 25; i >= 10; i -= 1) {
    chars[i] = CROCKFORD_B32[Number(rand & 31n)] ?? '0';
    rand >>= 5n;
  }
  return parsePrefixedUlid(`tax_${chars.join('')}`);
}

export function isSha256Hex(raw: string): boolean {
  return SHA256_RE.test(raw);
}

export function isAuthorityCode(raw: string): boolean {
  return AUTHORITY_CODE_RE.test(raw.trim());
}

export function isSafeTaxRef(raw: string): boolean {
  return SAFE_KEY_RE.test(raw.trim());
}

export function parseOptionalMoney(raw: unknown, fallbackCurrency = 'RUB'): MoneyDto | null {
  if (raw === null || raw === undefined) return null;
  if (typeof raw === 'object') {
    try {
      return parseMoneyDto(raw);
    } catch {
      return null;
    }
  }
  if (typeof raw === 'string' && MINOR_STR_RE.test(raw) && ISO_CURRENCY_RE.test(fallbackCurrency)) {
    return {
      minor: raw as MinorUnitsStr,
      currency: fallbackCurrency as CurrencyCode,
    };
  }
  return null;
}

export function formatTaxMoney(amount: MoneyDto | null | undefined): string {
  if (!amount) return '—';
  try {
    return formatMoneyDto(amount);
  } catch {
    return '—';
  }
}

export function isClientWriteAllowed(clientVersion: string): boolean {
  const v = clientVersion.trim();
  return v === '1' || v === '1.0' || v === '';
}

export function isClientReadAllowed(clientVersion: string): boolean {
  const v = clientVersion.trim();
  return v === '1' || v === '1.0' || v === '0.9' || v === '';
}

export function readTaxFilingRoute(search?: string): TaxReturnRouteState {
  const raw = search ?? (typeof window === 'undefined' ? '' : window.location.search);
  const params = new URLSearchParams(raw);
  const rawView = (params.get('taxView') ?? '').trim();
  const view: TaxFilingTab =
    rawView === 'sign' || rawView === 'submit' || rawView === 'receipts' || rawView === 'export'
      ? rawView
      : 'export';
  const safe = (name: string): string => {
    const val = (params.get(name) ?? '').trim();
    return val.length <= 128 ? val : '';
  };
  return {
    view,
    returnId: safe('taxReturnId'),
    filter: safe('taxFilter'),
    attemptKey: safe('taxAttempt'),
    submissionId: safe('taxSubId'),
    focusKey: safe('taxFocus'),
  };
}

export function writeTaxFilingRoute(
  next: Partial<TaxReturnRouteState> & { clear?: boolean },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const keys = ['taxView', 'taxReturnId', 'taxFilter', 'taxAttempt', 'taxSubId', 'taxFocus'] as const;
  if (next.clear) {
    for (const k of keys) url.searchParams.delete(k);
  } else {
    const set = (key: string, val: string | undefined): void => {
      if (val === undefined) return;
      const trimmed = val.trim();
      if (trimmed) url.searchParams.set(key, trimmed);
      else url.searchParams.delete(key);
    };
    set('taxView', next.view);
    set('taxReturnId', next.returnId);
    set('taxFilter', next.filter);
    set('taxAttempt', next.attemptKey);
    set('taxSubId', next.submissionId);
    set('taxFocus', next.focusKey);
  }
  const target = `${url.pathname}${url.search}${url.hash}`;
  const current = `${window.location.pathname}${window.location.search}${window.location.hash}`;
  if (target === current) return;
  if (mode === 'push') window.history.pushState(window.history.state, '', target);
  else window.history.replaceState(window.history.state, '', target);
}
