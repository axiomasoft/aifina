import {
  F1_CONTRACT_VERSION,
  F1_UI_SCHEMA_VERSION,
  SIBLING_INVOICE_READ_ACTIONS,
  assertNoF1ForbiddenPayload,
  createF1InvoiceOpenTarget,
  type F1InvoiceOpenTarget,
} from '../transport/apiClient';
import type { F1HostGateway } from '../transport/f1HostGateway';

export const F1_HOST_ADAPTER_VERSION = 'v1' as const;
export const F1_MANIFEST_SCHEMA_VERSION = '2.0' as const;
export const F1_LEGACY_SLOT_ID = 'aifina.nav.accounting' as const;
export const F1_MAIN_NAV_I18N_KEY = 'apps.aifina.nav.accounting' as const;

export const F1_ALL_V2_PLACEMENT_CODES = [
  'aifina_main_nav',
  'aifina_counterparty_balance_widget',
  'aifina_company_reconciliation_tab',
  'aifina_deal_postings_tab',
  'aifina_ks2_accounting_tab',
  'aifina_settings_panel',
] as const;

export type F1PlacementCode = (typeof F1_ALL_V2_PLACEMENT_CODES)[number];

export const F1_ENABLED_READ_PLACEMENTS: ReadonlySet<F1PlacementCode> = new Set([
  'aifina_main_nav',
  'aifina_deal_postings_tab',
]);

export type F1SurfaceKind = 'trusted_component' | 'widget' | 'isolated_extension';

export interface F1SurfaceClassification {
  readonly kind: F1SurfaceKind;
  readonly allowsHostShellReuse: boolean;
  readonly allowsSiblingToken: boolean;
  readonly allowsAccountingCommands: boolean;
  readonly isolatedReceiver: boolean;
}

export const F1_SURFACE_POLICIES: Readonly<Record<F1SurfaceKind, F1SurfaceClassification>> =
  Object.freeze({
    trusted_component: Object.freeze({
      kind: 'trusted_component',
      allowsHostShellReuse: true,
      allowsSiblingToken: false,
      allowsAccountingCommands: false,
      isolatedReceiver: false,
    }),
    widget: Object.freeze({
      kind: 'widget',
      allowsHostShellReuse: false,
      allowsSiblingToken: true,
      allowsAccountingCommands: false,
      isolatedReceiver: false,
    }),
    isolated_extension: Object.freeze({
      kind: 'isolated_extension',
      allowsHostShellReuse: false,
      allowsSiblingToken: false,
      allowsAccountingCommands: false,
      isolatedReceiver: true,
    }),
  });

export function classifyF1Surface(descriptor: {
  readonly placementCode: string;
  readonly surface: F1SurfaceKind;
  readonly legacyMount?: boolean;
}): F1SurfaceClassification {
  if (descriptor.legacyMount === true) {
    return Object.freeze({
      kind: 'widget',
      allowsHostShellReuse: false,
      allowsSiblingToken: true,
      allowsAccountingCommands: false,
      isolatedReceiver: false,
    });
  }
  if (descriptor.placementCode === 'aifina_counterparty_balance_widget' && descriptor.surface === 'widget') {
    return F1_SURFACE_POLICIES.widget;
  }
  if (descriptor.surface === 'isolated_extension') {
    return F1_SURFACE_POLICIES.isolated_extension;
  }
  if (descriptor.surface === 'trusted_component') {
    return F1_SURFACE_POLICIES.trusted_component;
  }
  return F1_SURFACE_POLICIES.widget;
}

export interface F1HostVersionTuple {
  readonly adapterVersion: string;
  readonly manifestSchemaVersion: string;
  readonly uiSchemaVersion: string;
  readonly transportVersion: string;
}

export const F1_SUPPORTED_VERSIONS: F1HostVersionTuple = Object.freeze({
  adapterVersion: F1_HOST_ADAPTER_VERSION,
  manifestSchemaVersion: F1_MANIFEST_SCHEMA_VERSION,
  uiSchemaVersion: F1_UI_SCHEMA_VERSION,
  transportVersion: F1_CONTRACT_VERSION,
});

export type F1ThemeMode = 'light' | 'dark';
export type F1DensityMode = 'comfortable' | 'compact';

export interface F1HostNavigatorPort {
  navigate(target: F1InvoiceOpenTarget): void;
  requestReturn(context?: { readonly returnKey?: string; readonly invoiceId?: string }): void;
  focusReturn(): void;
}

export interface F1HostComponentBindingsV1 {
  readonly versions: F1HostVersionTuple;
  readonly placementId: F1PlacementCode;
  readonly nodeId: string;
  readonly generation: number;
  readonly target: F1InvoiceOpenTarget | null;
  readonly theme: F1ThemeMode;
  readonly locale: string;
  readonly density: F1DensityMode;
  readonly navigator: F1HostNavigatorPort;
  readonly transport: F1HostGateway;
  readonly signal: AbortSignal;
  readonly checkUnsavedChanges: () => boolean | Promise<boolean>;
}

export type F1ReadMessageKind =
  | 'invoice_screen'
  | 'invoice_list'
  | 'invoice_detail'
  | 'invoice_grid_window'
  | 'invoice_form_preview';

export const F1_ALLOWED_READ_KINDS: ReadonlySet<string> = new Set<F1ReadMessageKind>([
  'invoice_screen',
  'invoice_list',
  'invoice_detail',
  'invoice_grid_window',
  'invoice_form_preview',
]);

export type F1CompletionOutcome =
  | 'ok'
  | 'cancelled'
  | 'unsupported_version'
  | 'receiver_missing'
  | 'denied'
  | 'network_error'
  | 'version_conflict';

export interface F1ReadRequestV1 {
  readonly contractVersion: 'v1';
  readonly adapterVersion: 'v1';
  readonly callId: string;
  readonly nodeId: string;
  readonly generation: number;
  readonly surface: 'trusted_component';
  readonly kind: F1ReadMessageKind;
  readonly dealUuid: string;
  readonly invoiceId?: string;
  readonly snapshot?: string;
  readonly revision?: string;
}

export type F1FallbackAction = 'standalone_entry_without_ticket' | 'contact_admin' | 'retry_read' | 'none';

export interface F1ReadResponseV1 {
  readonly contractVersion: 'v1';
  readonly adapterVersion: 'v1';
  readonly callId: string;
  readonly nodeId: string;
  readonly generation: number;
  readonly outcome: F1CompletionOutcome;
  readonly allowedActions?: readonly string[];
  readonly dirty?: boolean;
  readonly title?: string;
  readonly errorCode?: string;
  readonly message?: string;
  readonly retryable?: boolean;
  readonly fallback?: F1FallbackAction;
}

export interface F1HostComponentEventsV1 {
  readonly onTitleChange?: (title: string) => void;
  readonly onAllowedActionsChange?: (actions: readonly string[]) => void;
  readonly onDirtyStateChange?: (dirty: boolean) => void;
  readonly onNavigateRequest?: (target: F1InvoiceOpenTarget) => void;
  readonly onCompleted?: (event: F1ReadResponseV1) => void;
}

export type F1ContractRejectCode =
  | 'UNSUPPORTED_ADAPTER_VERSION'
  | 'VERSION_MISMATCH'
  | 'INVALID_PLACEMENT_CODE'
  | 'PLACEMENT_CLOSED_IN_F1'
  | 'INVALID_NODE_ID'
  | 'INVALID_GENERATION'
  | 'UNKNOWN_READ_KIND'
  | 'FORBIDDEN_SURFACE_FOR_F1'
  | 'FORBIDDEN_SECOND_SHELL'
  | 'FORBIDDEN_TOKEN_PROVIDER'
  | 'FORBIDDEN_COMMAND'
  | 'FORBIDDEN_ACTION'
  | 'MISSING_RECEIVER'
  | 'STALE_GENERATION'
  | 'NODE_MISMATCH'
  | 'CALL_ID_MISMATCH'
  | 'INVALID_TARGET';

export class F1HostContractError extends Error {
  constructor(
    readonly code: F1ContractRejectCode,
    message: string,
    readonly fallback: F1FallbackAction = 'none',
  ) {
    super(message);
    this.name = 'F1HostContractError';
  }
}

const CALL_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const NODE_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const UUIDV7_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const INVOICE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const FORBIDDEN_SECOND_SHELL_KEYS: ReadonlySet<string> = new Set([
  'secondnavigator',
  'secondtransport',
  'router',
  'pinia',
  'queryclient',
  'appshell',
  'createroot',
  'mountshell',
]);

const FORBIDDEN_TOKEN_KEYS: ReadonlySet<string> = new Set([
  'getsiblingtoken',
  'siblingtoken',
  'ticket',
  'assertion',
  'dispatchcommand',
  'legacytransport',
]);

const ALLOWED_REQUEST_KEYS: ReadonlySet<string> = new Set([
  'contractVersion',
  'adapterVersion',
  'callId',
  'nodeId',
  'generation',
  'surface',
  'kind',
  'dealUuid',
  'invoiceId',
  'snapshot',
  'revision',
]);

const ALLOWED_RESPONSE_KEYS: ReadonlySet<string> = new Set([
  'contractVersion',
  'adapterVersion',
  'callId',
  'nodeId',
  'generation',
  'outcome',
  'allowedActions',
  'dirty',
  'title',
  'errorCode',
  'message',
  'retryable',
  'fallback',
]);

const ALLOWED_OUTCOMES: ReadonlySet<string> = new Set<F1CompletionOutcome>([
  'ok',
  'cancelled',
  'unsupported_version',
  'receiver_missing',
  'denied',
  'network_error',
  'version_conflict',
]);

const ALLOWED_FALLBACKS: ReadonlySet<string> = new Set<F1FallbackAction>([
  'standalone_entry_without_ticket',
  'contact_admin',
  'retry_read',
  'none',
]);

export function assertF1VersionActivation(
  clientVersions: F1HostVersionTuple,
  serverIssuedVersions: F1HostVersionTuple = F1_SUPPORTED_VERSIONS,
): void {
  const keys = [
    'adapterVersion',
    'manifestSchemaVersion',
    'uiSchemaVersion',
    'transportVersion',
  ] as const;
  for (const key of keys) {
    if (clientVersions[key] !== F1_SUPPORTED_VERSIONS[key]) {
      throw new F1HostContractError(
        'UNSUPPORTED_ADAPTER_VERSION',
        `Неподдерживаемая версия компонента (${key}=${clientVersions[key]}). Доступен самостоятельный вход без билета.`,
        'standalone_entry_without_ticket',
      );
    }
    if (clientVersions[key] !== serverIssuedVersions[key]) {
      throw new F1HostContractError(
        'VERSION_MISMATCH',
        `Версия ${key} не совпадает с серверной выдачей. Доступен самостоятельный вход без билета.`,
        'standalone_entry_without_ticket',
      );
    }
  }
}

function assertNoForbiddenEnvelopeKeys(raw: Record<string, unknown>): void {
  for (const key of Object.keys(raw)) {
    const lower = key.toLowerCase();
    if (FORBIDDEN_SECOND_SHELL_KEYS.has(lower)) {
      throw new F1HostContractError(
        'FORBIDDEN_SECOND_SHELL',
        `Запрещена вторая оболочка/навигатор/транспорт: ${key}`,
      );
    }
    if (FORBIDDEN_TOKEN_KEYS.has(lower)) {
      throw new F1HostContractError(
        'FORBIDDEN_TOKEN_PROVIDER',
        `Запрещён токен-провайдер или команда в F1: ${key}`,
      );
    }
  }
  try {
    assertNoF1ForbiddenPayload(raw);
  } catch (err) {
    throw new F1HostContractError(
      'FORBIDDEN_COMMAND',
      err instanceof Error ? err.message : 'FORBIDDEN_F1_PAYLOAD',
    );
  }
}

export function validateF1PlacementCode(
  placementId: string,
  options?: { readonly requireEnabledInF1?: boolean },
): F1PlacementCode {
  if (!(F1_ALL_V2_PLACEMENT_CODES as readonly string[]).includes(placementId)) {
    throw new F1HostContractError(
      'INVALID_PLACEMENT_CODE',
      `Недопустимый placement_code (произвольная нормализация запрещена): ${placementId}`,
    );
  }
  const code = placementId as F1PlacementCode;
  if (options?.requireEnabledInF1 && !F1_ENABLED_READ_PLACEMENTS.has(code)) {
    throw new F1HostContractError(
      'PLACEMENT_CLOSED_IN_F1',
      `Размещение ${code} закрыто в профиле F1`,
    );
  }
  return code;
}

export function assertValidGeneration(generation: unknown): number {
  if (typeof generation !== 'number' || !Number.isSafeInteger(generation) || generation < 1) {
    throw new F1HostContractError('INVALID_GENERATION', 'Поколение C21 должно быть целым числом >= 1');
  }
  return generation;
}

export function validateF1ReadRequest(
  raw: unknown,
  serverIssuedVersions: F1HostVersionTuple = F1_SUPPORTED_VERSIONS,
): F1ReadRequestV1 {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new F1HostContractError('INVALID_TARGET', 'Ожидался объект запроса чтения F1');
  }
  const rec = raw as Record<string, unknown>;
  assertNoForbiddenEnvelopeKeys(rec);
  for (const key of Object.keys(rec)) {
    if (!ALLOWED_REQUEST_KEYS.has(key)) {
      throw new F1HostContractError('FORBIDDEN_COMMAND', `Неизвестное поле запроса F1: ${key}`);
    }
  }
  assertF1VersionActivation(
    {
      adapterVersion: String(rec['adapterVersion'] ?? ''),
      manifestSchemaVersion: serverIssuedVersions.manifestSchemaVersion,
      uiSchemaVersion: serverIssuedVersions.uiSchemaVersion,
      transportVersion: String(rec['contractVersion'] ?? ''),
    },
    serverIssuedVersions,
  );
  if (rec['surface'] !== 'trusted_component') {
    throw new F1HostContractError(
      'FORBIDDEN_SURFACE_FOR_F1',
      `Обычное чтение F1 доступно только trusted_component (получено ${String(rec['surface'])})`,
    );
  }
  const callId = rec['callId'];
  if (typeof callId !== 'string' || !CALL_ID_RE.test(callId)) {
    throw new F1HostContractError('CALL_ID_MISMATCH', 'Недопустимый callId');
  }
  const nodeId = rec['nodeId'];
  if (typeof nodeId !== 'string' || !NODE_ID_RE.test(nodeId)) {
    throw new F1HostContractError('INVALID_NODE_ID', 'Недопустимый nodeId');
  }
  const generation = assertValidGeneration(rec['generation']);
  const kind = rec['kind'];
  if (typeof kind !== 'string' || !F1_ALLOWED_READ_KINDS.has(kind)) {
    throw new F1HostContractError('UNKNOWN_READ_KIND', `Неизвестный тип чтения F1: ${String(kind)}`);
  }
  const dealUuid = rec['dealUuid'];
  if (typeof dealUuid !== 'string' || !UUIDV7_RE.test(dealUuid)) {
    throw new F1HostContractError('INVALID_TARGET', 'Недопустимый UUIDv7 сделки');
  }
  if (rec['invoiceId'] !== undefined && (typeof rec['invoiceId'] !== 'string' || !INVOICE_ID_RE.test(rec['invoiceId']))) {
    throw new F1HostContractError('INVALID_TARGET', 'Недопустимый идентификатор счёта b');
  }
  if (rec['snapshot'] !== undefined && (typeof rec['snapshot'] !== 'string' || !rec['snapshot'])) {
    throw new F1HostContractError('INVALID_TARGET', 'Недопустимый снимок snapshot');
  }
  if (rec['revision'] !== undefined && (typeof rec['revision'] !== 'string' || !rec['revision'])) {
    throw new F1HostContractError('INVALID_TARGET', 'Недопустимая редакция revision');
  }
  return Object.freeze({
    contractVersion: F1_CONTRACT_VERSION,
    adapterVersion: F1_HOST_ADAPTER_VERSION,
    callId,
    nodeId,
    generation,
    surface: 'trusted_component',
    kind: kind as F1ReadMessageKind,
    dealUuid,
    ...(typeof rec['invoiceId'] === 'string' ? { invoiceId: rec['invoiceId'] } : {}),
    ...(typeof rec['snapshot'] === 'string' ? { snapshot: rec['snapshot'] } : {}),
    ...(typeof rec['revision'] === 'string' ? { revision: rec['revision'] } : {}),
  });
}

export function validateF1ReadResponse(
  raw: unknown,
  expected: { readonly callId: string; readonly nodeId: string; readonly generation: number },
  serverIssuedVersions: F1HostVersionTuple = F1_SUPPORTED_VERSIONS,
): F1ReadResponseV1 {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new F1HostContractError('INVALID_TARGET', 'Ожидался объект ответа чтения F1');
  }
  const rec = raw as Record<string, unknown>;
  assertNoForbiddenEnvelopeKeys(rec);
  for (const key of Object.keys(rec)) {
    if (!ALLOWED_RESPONSE_KEYS.has(key)) {
      throw new F1HostContractError('FORBIDDEN_COMMAND', `Неизвестное поле ответа F1: ${key}`);
    }
  }
  assertF1VersionActivation(
    {
      adapterVersion: String(rec['adapterVersion'] ?? ''),
      manifestSchemaVersion: serverIssuedVersions.manifestSchemaVersion,
      uiSchemaVersion: serverIssuedVersions.uiSchemaVersion,
      transportVersion: String(rec['contractVersion'] ?? ''),
    },
    serverIssuedVersions,
  );
  if (rec['callId'] !== expected.callId) {
    throw new F1HostContractError('CALL_ID_MISMATCH', 'Ответ адресован другому callId');
  }
  if (rec['nodeId'] !== expected.nodeId) {
    throw new F1HostContractError('NODE_MISMATCH', 'Ответ адресован другому узлу');
  }
  const generation = assertValidGeneration(rec['generation']);
  if (generation !== expected.generation) {
    throw new F1HostContractError('STALE_GENERATION', 'Ответ от устаревшего поколения C21');
  }
  const outcome = rec['outcome'];
  if (typeof outcome !== 'string' || !ALLOWED_OUTCOMES.has(outcome)) {
    throw new F1HostContractError('INVALID_TARGET', `Недопустимый outcome: ${String(outcome)}`);
  }
  if (rec['allowedActions'] !== undefined) {
    if (
      !Array.isArray(rec['allowedActions']) ||
      !rec['allowedActions'].every((a) => typeof a === 'string' && SIBLING_INVOICE_READ_ACTIONS.has(a))
    ) {
      throw new F1HostContractError('FORBIDDEN_ACTION', 'Недопустимое действие в ответе F1');
    }
  }
  if (rec['fallback'] !== undefined && (typeof rec['fallback'] !== 'string' || !ALLOWED_FALLBACKS.has(rec['fallback']))) {
    throw new F1HostContractError('INVALID_TARGET', `Недопустимый fallback: ${String(rec['fallback'])}`);
  }
  return Object.freeze({
    contractVersion: F1_CONTRACT_VERSION,
    adapterVersion: F1_HOST_ADAPTER_VERSION,
    callId: expected.callId,
    nodeId: expected.nodeId,
    generation,
    outcome: outcome as F1CompletionOutcome,
    ...(Array.isArray(rec['allowedActions']) ? { allowedActions: [...(rec['allowedActions'] as string[])] } : {}),
    ...(typeof rec['dirty'] === 'boolean' ? { dirty: rec['dirty'] } : {}),
    ...(typeof rec['title'] === 'string' ? { title: rec['title'] } : {}),
    ...(typeof rec['errorCode'] === 'string' ? { errorCode: rec['errorCode'] } : {}),
    ...(typeof rec['message'] === 'string' ? { message: rec['message'] } : {}),
    ...(typeof rec['retryable'] === 'boolean' ? { retryable: rec['retryable'] } : {}),
    ...(typeof rec['fallback'] === 'string'
      ? { fallback: rec['fallback'] as F1FallbackAction }
      : {}),
  });
}

export function buildF1OutcomeResponse(
  request: F1ReadRequestV1,
  outcome: Exclude<F1CompletionOutcome, 'ok'>,
  message: string,
  errorCode: string,
): F1ReadResponseV1 {
  const fallback: F1FallbackAction =
    outcome === 'unsupported_version'
      ? 'standalone_entry_without_ticket'
      : outcome === 'denied'
        ? 'contact_admin'
        : outcome === 'network_error'
          ? 'retry_read'
          : 'none';
  return Object.freeze({
    contractVersion: F1_CONTRACT_VERSION,
    adapterVersion: F1_HOST_ADAPTER_VERSION,
    callId: request.callId,
    nodeId: request.nodeId,
    generation: request.generation,
    outcome,
    errorCode,
    message,
    retryable: outcome === 'network_error',
    fallback,
  });
}

export function validateF1BindingsSnapshot(
  raw: Record<string, unknown>,
  serverIssuedVersions: F1HostVersionTuple = F1_SUPPORTED_VERSIONS,
): {
  readonly placementId: F1PlacementCode;
  readonly nodeId: string;
  readonly generation: number;
  readonly target: F1InvoiceOpenTarget | null;
  readonly theme: F1ThemeMode;
  readonly locale: string;
  readonly density: F1DensityMode;
} {
  assertNoForbiddenEnvelopeKeys(raw);
  const versions = raw['versions'] as Partial<F1HostVersionTuple> | undefined;
  assertF1VersionActivation(
    {
      adapterVersion: String(versions?.adapterVersion ?? ''),
      manifestSchemaVersion: String(versions?.manifestSchemaVersion ?? ''),
      uiSchemaVersion: String(versions?.uiSchemaVersion ?? ''),
      transportVersion: String(versions?.transportVersion ?? ''),
    },
    serverIssuedVersions,
  );
  const placementId = validateF1PlacementCode(String(raw['placementId'] ?? ''), {
    requireEnabledInF1: true,
  });
  const nodeId = raw['nodeId'];
  if (typeof nodeId !== 'string' || !NODE_ID_RE.test(nodeId)) {
    throw new F1HostContractError('INVALID_NODE_ID', 'Недопустимый nodeId');
  }
  const generation = assertValidGeneration(raw['generation']);
  if (typeof raw['navigator'] !== 'object' || raw['navigator'] === null) {
    throw new F1HostContractError('MISSING_RECEIVER', 'Отсутствует единственный навигатор хоста');
  }
  if (typeof raw['transport'] !== 'object' || raw['transport'] === null) {
    throw new F1HostContractError('MISSING_RECEIVER', 'Отсутствует единственный транспорт C19');
  }
  if (typeof raw['checkUnsavedChanges'] !== 'function') {
    throw new F1HostContractError('MISSING_RECEIVER', 'Отсутствует проверка несохранённых правок');
  }
  const theme = raw['theme'];
  if (theme !== 'light' && theme !== 'dark') {
    throw new F1HostContractError('INVALID_TARGET', `Недопустимая тема: ${String(theme)}`);
  }
  const density = raw['density'];
  if (density !== 'comfortable' && density !== 'compact') {
    throw new F1HostContractError('INVALID_TARGET', `Недопустимая плотность: ${String(density)}`);
  }
  const locale = raw['locale'];
  if (typeof locale !== 'string' || !locale.trim()) {
    throw new F1HostContractError('INVALID_TARGET', 'Недопустимый язык интерфейса');
  }
  let target: F1InvoiceOpenTarget | null = null;
  if (raw['target'] !== null && raw['target'] !== undefined) {
    try {
      const t = raw['target'] as Omit<F1InvoiceOpenTarget, 'kind'>;
      target = createF1InvoiceOpenTarget({
        dealUuid: t.dealUuid,
        invoiceId: t.invoiceId,
        orgId: t.orgId,
        role: t.role,
        snapshot: t.snapshot,
        revision: t.revision,
        version: t.version,
      });
    } catch (err) {
      throw new F1HostContractError(
        'INVALID_TARGET',
        err instanceof Error ? err.message : 'INVALID_F1_TARGET',
      );
    }
  }
  return Object.freeze({ placementId, nodeId, generation, target, theme, locale, density });
}

export async function dispatchF1ReadThroughSingleReceiver(
  request: F1ReadRequestV1,
  receiver: ((req: F1ReadRequestV1, signal: AbortSignal) => Promise<F1ReadResponseV1>) | null | undefined,
  signal: AbortSignal,
  activeGeneration: () => number,
): Promise<F1ReadResponseV1> {
  const validated = validateF1ReadRequest(request);
  if (signal.aborted || activeGeneration() !== validated.generation) {
    return buildF1OutcomeResponse(validated, 'cancelled', 'Запрос отменён', 'aifina.f1.cancelled');
  }
  if (typeof receiver !== 'function') {
    return buildF1OutcomeResponse(
      validated,
      'receiver_missing',
      'Получатель чтения F1 недоступен',
      'aifina.f1.receiver_missing',
    );
  }
  try {
    const raw = await receiver(validated, signal);
    if (signal.aborted || activeGeneration() !== validated.generation) {
      return buildF1OutcomeResponse(validated, 'cancelled', 'Запрос отменён', 'aifina.f1.cancelled');
    }
    return validateF1ReadResponse(raw, {
      callId: validated.callId,
      nodeId: validated.nodeId,
      generation: validated.generation,
    });
  } catch (err) {
    if (signal.aborted || activeGeneration() !== validated.generation) {
      return buildF1OutcomeResponse(validated, 'cancelled', 'Запрос отменён', 'aifina.f1.cancelled');
    }
    if (err instanceof F1HostContractError) {
      const outcome: Exclude<F1CompletionOutcome, 'ok'> =
        err.code === 'UNSUPPORTED_ADAPTER_VERSION' || err.code === 'VERSION_MISMATCH'
          ? 'unsupported_version'
          : err.code === 'STALE_GENERATION'
            ? 'cancelled'
            : 'version_conflict';
      return buildF1OutcomeResponse(validated, outcome, err.message, err.code);
    }
    const status = typeof (err as { status?: unknown })?.status === 'number'
      ? (err as { status: number }).status
      : 0;
    if (status === 403) {
      return buildF1OutcomeResponse(
        validated,
        'denied',
        'Недостаточно прав. Обратитесь к администратору.',
        'aifina.authz.denied',
      );
    }
    if (status === 409) {
      return buildF1OutcomeResponse(
        validated,
        'version_conflict',
        'Конфликт версий. Повторите выбор цели.',
        'aifina.conflict.snapshot_stale',
      );
    }
    return buildF1OutcomeResponse(
      validated,
      'network_error',
      'Не удалось выполнить чтение. Повторите попытку.',
      'aifina.f1.network_error',
    );
  }
}
