import {
  createApp,
  defineComponent,
  h,
  onBeforeUnmount,
  ref,
  shallowRef,
  watch,
  type App,
  type PropType,
} from 'vue';
import {AfFormRenderer} from '../ui-schema/AfFormRenderer';
import {
  AifinaApiClient,
  F1_CONTRACT_VERSION,
  F1_UI_SCHEMA_VERSION,
  SIBLING_INVOICE_READ_ACTIONS,
  createF1InvoiceOpenTarget,
  formatMoneyDto,
  validateF1UiSchemaV2,
  type CurrencyCode,
  type F1InvoiceOpenTarget,
  type MinorUnitsStr,
  type MoneyDto,
  type UiSchemaV2,
} from '../transport/apiClient';
import {
  GridWindowError,
  siblingFormTransport,
  type F1HostGateway,
  type F1InvoiceRow,
  type FormTransport,
  type WindowPage,
} from '../grid/gridTransport';
import type {F1GridFilterKey} from '../transport/f1HostGateway';

export const slotId = 'aifina.nav.accounting';
export const F2_NAV_CATALOG_VERSION = '1.0' as const;
export const F2_ENABLED_ROLE = 'primary_accountant' as const;
export const F2_ENABLED_ROUTE_KEY = 'primary_docs' as const;
export const F2_ENABLED_DIRECTION = 'outgoing' as const;
export const F2_MAPPING_VERSION = 'm3' as const;
export const F2_STANDALONE_ENTRY_PATH = '/app/accounting/invoices' as const;
export const F2_ALLOWED_LOCAL_ACTIONS = Object.freeze(['view', 'open', 'pdf'] as const);
export const F2_FORBIDDEN_ACTIONS: ReadonlySet<string> = new Set([
  'new_receipt',
  'create_invoice',
  'create_document',
  'post_entry',
  'edit_invoice',
  'delete_invoice',
  'confirmInvoice',
  'ledger.manual_memo',
  'aifina_create_payment_order_draft',
  'dispatch_command',
]);

const FORBIDDEN_URL_PARAMS: ReadonlySet<string> = new Set([
  'token',
  'ticket',
  'assertion',
  'session_id',
  'sessionid',
  'jti',
  'siblingtoken',
  'returnto',
  'returnurl',
  'redirect',
  'next',
  'confirminvoice',
]);
const PERIOD_RE = /^(\d{4})-(0[1-9]|1[0-2])$/;
const UUIDV7_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const INT_STR_RE = /^-?\d+$/;

export interface F2OutgoingSlotFilter {
  readonly period?: string | null;
  readonly direction?: string | null;
  readonly status?: string | null;
  readonly number?: string | null;
  readonly currency?: string | null;
}

export interface F2AllowedNavFilter {
  readonly period: string | null;
  readonly direction: typeof F2_ENABLED_DIRECTION;
}

export type F2SlotState =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'empty_confirmed'
  | 'denied'
  | 'cancelled'
  | 'error';

export interface F2OutgoingSlotStatusEvent {
  readonly state: F2SlotState;
  readonly errorCode: string | null;
  readonly permissionsVersion: string;
  readonly backPath: string;
  readonly standaloneEntryPath: string;
  readonly effectsCount: 0;
  readonly staleHidden: boolean;
  readonly totalHidden: boolean;
  readonly totalBalance: MoneyDto | null;
  readonly snapshot: string | null;
  readonly rowCount: number;
  readonly restoredFilter: F2AllowedNavFilter | null;
}

/** Converts `YYYY-MM` to exact calendar `dateFrom`/`dateTo` bounds without float math. */
export function resolvePeriodDateBounds(
  period: string | null | undefined,
): { readonly dateFrom: string; readonly dateTo: string } | null {
  if (period === null || period === undefined || period === '') return null;
  const match = PERIOD_RE.exec(period);
  if (!match) {
    throw new Error('f2.nav.invalid_period');
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  const lastDay = new Date(Date.UTC(year, month, 0)).getUTCDate();
  const mm = String(month).padStart(2, '0');
  const dd = String(lastDay).padStart(2, '0');
  return {
    dateFrom: `${year}-${mm}-01`,
    dateTo: `${year}-${mm}-${dd}`,
  };
}

/** Maps host filter to allowlisted backend `invoice.grid_window` keys (never forwards `direction`). */
export function buildGridWindowFilter(
  filter: F2OutgoingSlotFilter | undefined,
): Partial<Record<F1GridFilterKey, string>> {
  const out: Partial<Record<F1GridFilterKey, string>> = {};
  const bounds = resolvePeriodDateBounds(filter?.period);
  if (bounds) {
    out.dateFrom = bounds.dateFrom;
    out.dateTo = bounds.dateTo;
  }
  if (filter?.status) out.status = filter.status;
  if (filter?.number) out.number = filter.number;
  if (filter?.currency) out.currency = filter.currency;
  return out;
}

/** Sanitizes a relative navigation path and strips/rejects session, ticket, and redirect params. */
export function sanitizeF2RelativePath(raw: string | undefined, fallback: string): string {
  if (!raw || !raw.startsWith('/') || raw.startsWith('//') || /[\\]/.test(raw)) {
    return fallback;
  }
  try {
    const parsed = new URL(raw, location.origin);
    if (parsed.origin !== location.origin) return fallback;
    for (const key of [...parsed.searchParams.keys()]) {
      if (FORBIDDEN_URL_PARAMS.has(key.toLowerCase())) {
        parsed.searchParams.delete(key);
      }
    }
    const qs = parsed.searchParams.toString();
    return `${parsed.pathname}${qs ? `?${qs}` : ''}`;
  } catch {
    return fallback;
  }
}

/** Computes exact BigInt balance total when visible, complete, and single-currency; otherwise null. */
export function computeVerifiedPeriodTotal(
  rows: readonly F1InvoiceRow[],
  options: { readonly balanceVisible: boolean; readonly hasMorePages: boolean },
): MoneyDto | null {
  if (!options.balanceVisible || options.hasMorePages || rows.length === 0) {
    return null;
  }
  let currency: string | null = null;
  let sum = 0n;
  for (const row of rows) {
    if (
      !INT_STR_RE.test(row.totalGross.minor) ||
      !INT_STR_RE.test(row.paid.minor) ||
      !INT_STR_RE.test(row.balance.minor)
    ) {
      return null;
    }
    if (
      row.totalGross.currency !== row.currency ||
      row.paid.currency !== row.currency ||
      row.balance.currency !== row.currency
    ) {
      return null;
    }
    if (BigInt(row.totalGross.minor) - BigInt(row.paid.minor) !== BigInt(row.balance.minor)) {
      return null;
    }
    if (currency === null) {
      currency = row.currency;
    } else if (currency !== row.currency) {
      return null;
    }
    sum += BigInt(row.balance.minor);
  }
  if (currency === null) return null;
  return {
    minor: sum.toString() as MinorUnitsStr,
    currency: currency as CurrencyCode,
  };
}

/** Validates that a local action is strictly read-only in the F2 catalog. */
export function isF2AllowedLocalAction(action: string): boolean {
  return (
    !F2_FORBIDDEN_ACTIONS.has(action) &&
    SIBLING_INVOICE_READ_ACTIONS.has(action) &&
    (F2_ALLOWED_LOCAL_ACTIONS as readonly string[]).includes(action)
  );
}

const roots = new WeakMap<Element, App>();
export function unmount(container: Element): void {
  roots.get(container)?.unmount();
  roots.delete(container);
}

function f1ReadOnlyFormTransport(
  gateway: F1HostGateway,
  dealUuid: string,
  version: 'v1' = 'v1',
  hostFilter?: F2OutgoingSlotFilter,
  hostSignal?: AbortSignal,
): FormTransport {
  const denyWrite = () =>
    Promise.reject(
      new GridWindowError('F1 delegated read forbids commands and edits', {
        status: 403,
        code: 'aifina.authz.denied',
      }),
    );
  return {
    async window(input, signal): Promise<WindowPage> {
      if (hostSignal?.aborted || signal?.aborted) {
        throw new DOMException('Aborted', 'AbortError');
      }
      if (
        hostFilter?.direction !== undefined &&
        hostFilter.direction !== null &&
        hostFilter.direction !== F2_ENABLED_DIRECTION
      ) {
        throw new GridWindowError('F2 direction forbidden', {
          status: 403,
          code: 'f2.nav.direction_forbidden',
        });
      }
      const filter = buildGridWindowFilter(hostFilter);
      const limit = Math.min(Math.max(1, input.limit), 50);
      const combined =
        hostSignal && signal
          ? AbortSignal.any([hostSignal, signal])
          : (hostSignal ?? signal);
      const page = await gateway.gridWindow(
        {
          dealUuid,
          version,
          limit,
          ...(Object.keys(filter).length > 0 ? { filter } : {}),
        },
        combined,
      );
      return {
        rows: page.rows.map((row) => ({
          key: { sortKey: `${row.date}:${row.number}`, ulid: row.invoiceId },
          cells: {
            invoiceId: { text: row.invoiceId },
            number: { text: row.number },
            date: { text: row.date },
            status: { text: row.status },
            totalGross: row.totalGross,
            paid: row.paid,
            balance: row.balance,
            currency: { text: row.currency },
            revision: { text: row.revision },
          },
        })),
        pinnedFooterRows: [],
        queryEpoch: input.queryEpoch,
        pinnedWatermark: page.snapshot,
        cursor: page.nextCursor ? { sortKey: page.snapshot, ulid: page.nextCursor } : null,
      };
    },
    edit: denyWrite,
    editRef: denyWrite,
    paste: denyWrite,
    rangeKeys: denyWrite,
  };
}

function f2ReadOnlyFormTransport(getSiblingToken?: () => Promise<string>): FormTransport {
  const denyWrite = () =>
    Promise.reject(
      new GridWindowError('F2 read-only profile forbids commands, confirmations, and edits', {
        status: 403,
        code: 'aifina.authz.denied',
      }),
    );
  const base = getSiblingToken
    ? siblingFormTransport(new AifinaApiClient('', undefined, getSiblingToken))
    : null;
  return {
    window: (input, signal) => (base ? base.window(input, signal) : denyWrite()),
    edit: denyWrite,
    editRef: denyWrite,
    paste: denyWrite,
    rangeKeys: denyWrite,
  };
}

/**
 * Pure Vue read-only outgoing invoices component for embedding inside a host shell
 * without creating a second Vue root, Router, Pinia store, or duplicate shell header.
 */
export const FederatedOutgoingAccountingSlot = defineComponent({
  name: 'FederatedOutgoingAccountingSlot',
  props: {
    gateway: {
      type: Object as PropType<F1HostGateway>,
      required: true,
    },
    dealUuid: {
      type: String,
      required: true,
    },
    role: {
      type: String,
      default: F2_ENABLED_ROLE,
    },
    routeKey: {
      type: String,
      default: F2_ENABLED_ROUTE_KEY,
    },
    catalogVersion: {
      type: String,
      default: F2_NAV_CATALOG_VERSION,
    },
    uiSchemaVersion: {
      type: String,
      default: F1_UI_SCHEMA_VERSION,
    },
    transportVersion: {
      type: String,
      default: F1_CONTRACT_VERSION,
    },
    mappingVersion: {
      type: String,
      default: F2_MAPPING_VERSION,
    },
    permissionsVersion: {
      type: String,
      default: 'p0',
    },
    filter: {
      type: Object as PropType<F2OutgoingSlotFilter>,
      default: () => ({ period: null, direction: F2_ENABLED_DIRECTION }),
    },
    signal: {
      type: Object as PropType<AbortSignal | undefined>,
      default: undefined,
    },
    mode: {
      type: String as PropType<'embedded' | 'standalone'>,
      default: 'embedded',
    },
    backPath: {
      type: String,
      default: undefined,
    },
    standaloneHref: {
      type: String,
      default: F2_STANDALONE_ENTRY_PATH,
    },
    expectedSnapshot: {
      type: String,
      default: undefined,
    },
    expectedOrgId: {
      type: String,
      default: undefined,
    },
    revoked: {
      type: Boolean,
      default: false,
    },
    onOpenDocument: {
      type: Function as PropType<(target: F1InvoiceOpenTarget) => void>,
      default: undefined,
    },
    onStatusChange: {
      type: Function as PropType<(event: F2OutgoingSlotStatusEvent) => void>,
      default: undefined,
    },
    onRestoreFilter: {
      type: Function as PropType<(filter: F2AllowedNavFilter) => void>,
      default: undefined,
    },
  },
  setup(props) {
    const state = shallowRef<F2SlotState>('idle');
    const errorCode = shallowRef<string | null>(null);
    const errorMessage = shallowRef('');
    const rows = shallowRef<readonly F1InvoiceRow[]>([]);
    const totalBalance = shallowRef<MoneyDto | null>(null);
    const totalHidden = shallowRef(true);
    const staleHidden = shallowRef(false);
    const snapshot = shallowRef<string | null>(null);
    const orgId = shallowRef('');
    const activeRole = shallowRef('');
    const allowedActions = shallowRef<readonly string[]>([]);
    const backBtnRef = ref<HTMLButtonElement | null>(null);
    const lastAllowedFilter = shallowRef<F2AllowedNavFilter | null>(null);

    let localAbort: AbortController | null = null;
    let boundSignal: AbortSignal | null = null;
    let needsFilterRestore = false;
    let seq = 0;

    function safeBackPath(): string {
      const fallback = UUIDV7_RE.test(props.dealUuid)
        ? `/sales/deals/${props.dealUuid}`
        : '/sales/deals';
      return sanitizeF2RelativePath(props.backPath, fallback);
    }

    function safeStandaloneHref(): string {
      const candidate = sanitizeF2RelativePath(props.standaloneHref, F2_STANDALONE_ENTRY_PATH);
      return candidate.startsWith('/app/accounting/') ? candidate : F2_STANDALONE_ENTRY_PATH;
    }

    function emitStatus(): void {
      props.onStatusChange?.({
        state: state.value,
        errorCode: errorCode.value,
        permissionsVersion: props.permissionsVersion,
        backPath: safeBackPath(),
        standaloneEntryPath: safeStandaloneHref(),
        effectsCount: 0,
        staleHidden: staleHidden.value,
        totalHidden: totalHidden.value,
        totalBalance: totalBalance.value,
        snapshot: snapshot.value,
        rowCount: rows.value.length,
        restoredFilter: lastAllowedFilter.value,
      });
    }

    function clearDisplayedData(markStaleHidden: boolean): void {
      rows.value = [];
      totalBalance.value = null;
      totalHidden.value = true;
      snapshot.value = null;
      orgId.value = '';
      activeRole.value = '';
      allowedActions.value = [];
      staleHidden.value = markStaleHidden;
    }

    function abortCurrent(): void {
      if (localAbort) {
        localAbort.abort();
        localAbort = null;
      }
    }

    function detachHostSignal(): void {
      if (boundSignal) {
        boundSignal.removeEventListener('abort', onHostAbort);
        boundSignal = null;
      }
    }

    function onHostAbort(): void {
      seq++;
      abortCurrent();
      clearDisplayedData(true);
      state.value = 'cancelled';
      errorCode.value = 'f2.nav.cancelled';
      errorMessage.value = 'Запрос отменён хостом. Устаревший ответ скрыт.';
      emitStatus();
    }

    function attachHostSignal(next: AbortSignal | undefined): void {
      if (boundSignal === next) return;
      detachHostSignal();
      if (next) {
        boundSignal = next;
        next.addEventListener('abort', onHostAbort);
      }
    }

    function deny(code: string, message: string, markStaleHidden = true): void {
      abortCurrent();
      clearDisplayedData(markStaleHidden);
      state.value = 'denied';
      errorCode.value = code;
      errorMessage.value = message;
      emitStatus();
    }

    function fail(code: string, message: string): void {
      abortCurrent();
      clearDisplayedData(true);
      state.value = 'error';
      errorCode.value = code;
      errorMessage.value = message;
      emitStatus();
    }

    async function load(): Promise<void> {
      const runSeq = ++seq;
      abortCurrent();
      clearDisplayedData(false);
      errorCode.value = null;
      errorMessage.value = '';

      if (props.revoked) {
        needsFilterRestore = lastAllowedFilter.value !== null;
        deny('f2.nav.revoked_or_stale', 'Раздел или направление отозваны. Устаревший ответ скрыт.');
        return;
      }
      if (props.signal?.aborted) {
        onHostAbort();
        return;
      }
      if (
        props.catalogVersion !== F2_NAV_CATALOG_VERSION ||
        props.uiSchemaVersion !== F1_UI_SCHEMA_VERSION ||
        props.transportVersion !== F1_CONTRACT_VERSION
      ) {
        deny(
          'f2.nav.unsupported_version',
          'Неподдерживаемая версия каталога или схемы. Откройте автономный вход без билета.',
        );
        return;
      }
      if (props.mappingVersion !== F2_MAPPING_VERSION) {
        deny('f2.nav.mapping_mismatch', 'Требуется повторный выбор компании для текущей привязки.');
        return;
      }
      if (props.role !== F2_ENABLED_ROLE || props.routeKey !== F2_ENABLED_ROUTE_KEY) {
        deny('f2.nav.pair_not_enabled', 'Пара роли и раздела не разрешена в каталоге чтения F2.');
        return;
      }
      if (!UUIDV7_RE.test(props.dealUuid)) {
        deny('aifina.f1.invalid_deal_uuid', 'Недопустимый идентификатор сделки.');
        return;
      }
      const direction = props.filter?.direction ?? F2_ENABLED_DIRECTION;
      if (direction !== F2_ENABLED_DIRECTION) {
        deny('f2.nav.direction_forbidden', 'Направление не разрешено в слоте исходящих документов.');
        return;
      }
      let gridFilter: Partial<Record<F1GridFilterKey, string>>;
      try {
        gridFilter = buildGridWindowFilter(props.filter);
      } catch {
        deny('f2.nav.invalid_period', 'Недопустимый формат периода (ожидается YYYY-MM).');
        return;
      }

      const controller = new AbortController();
      localAbort = controller;
      const runRole = props.role;
      const runPerm = props.permissionsVersion;
      const runPeriod = props.filter?.period ?? null;
      const isStale = () =>
        runSeq !== seq ||
        controller.signal.aborted ||
        Boolean(props.signal?.aborted) ||
        props.revoked ||
        props.role !== runRole ||
        props.permissionsVersion !== runPerm;

      state.value = 'loading';
      try {
        const screen = await props.gateway.getInvoiceScreen(
          { version: F1_UI_SCHEMA_VERSION },
          controller.signal,
        );
        if (isStale()) return;
        if (screen.role !== F2_ENABLED_ROLE) {
          deny('f2.nav.pair_not_enabled', 'Ответ относится к другой роли. Устаревший ответ скрыт.');
          return;
        }
        if (props.expectedOrgId && screen.orgId !== props.expectedOrgId) {
          deny('aifina.f1.scope_mismatch', 'Организация ответа не совпадает с текущей областью.');
          return;
        }

        const safeActions = screen.allowedActions.filter(isF2AllowedLocalAction);
        const page = await props.gateway.gridWindow(
          {
            dealUuid: props.dealUuid,
            version: F1_CONTRACT_VERSION,
            limit: 50,
            ...(props.expectedSnapshot ? { snapshot: props.expectedSnapshot } : {}),
            ...(Object.keys(gridFilter).length > 0 ? { filter: gridFilter } : {}),
          },
          controller.signal,
        );
        if (isStale()) return;
        if (
          page.orgId !== screen.orgId ||
          page.role !== screen.role ||
          page.role !== F2_ENABLED_ROLE
        ) {
          deny('aifina.f1.scope_mismatch', 'Область строк не совпадает с текущим допуском.');
          return;
        }
        if (props.expectedSnapshot && page.snapshot !== props.expectedSnapshot) {
          deny('aifina.conflict.snapshot_stale', 'Снимок данных изменился. Повторите чтение.');
          return;
        }

        const balanceVisible = screen.fields.includes('balance');
        const computedTotal = computeVerifiedPeriodTotal(page.rows, {
          balanceVisible,
          hasMorePages: page.nextCursor !== null,
        });

        orgId.value = page.orgId;
        activeRole.value = page.role;
        allowedActions.value = safeActions;
        snapshot.value = page.snapshot;
        rows.value = page.rows;
        totalBalance.value = computedTotal;
        totalHidden.value = computedTotal === null;
        staleHidden.value = false;

        const acceptedFilter: F2AllowedNavFilter = {
          period: runPeriod,
          direction: F2_ENABLED_DIRECTION,
        };
        const shouldEmitRestore = needsFilterRestore || (lastAllowedFilter.value === null && runPeriod !== null);
        const restored = needsFilterRestore && lastAllowedFilter.value !== null ? lastAllowedFilter.value : acceptedFilter;
        needsFilterRestore = false;
        lastAllowedFilter.value = acceptedFilter;
        state.value = page.rows.length === 0 ? 'empty_confirmed' : 'ready';
        emitStatus();
        if (shouldEmitRestore) {
          props.onRestoreFilter?.(restored);
        }
      } catch (err) {
        if (isStale()) return;
        const status =
          typeof (err as { status?: unknown })?.status === 'number'
            ? (err as { status: number }).status
            : 0;
        const code =
          typeof (err as { code?: unknown })?.code === 'string' && (err as { code: string }).code
            ? (err as { code: string }).code
            : 'aifina.unavailable';
        if (status === 403 || status === 404 || status === 409) {
          deny(
            code,
            status === 403
              ? 'Доступ запрещён. Устаревшие данные скрыты.'
              : status === 404
                ? 'Запрошенный документ или сделка не найдены.'
                : 'Конфликт снимка. Требуется повторное чтение.',
          );
          return;
        }
        fail(code, 'Сервис временно недоступен. Итог скрыт.');
      } finally {
        if (localAbort === controller) {
          localAbort = null;
        }
      }
    }

    function openRow(row: F1InvoiceRow): void {
      if (state.value !== 'ready' || props.revoked || props.signal?.aborted) return;
      if (!allowedActions.value.includes('open') || !snapshot.value || !orgId.value || !activeRole.value) {
        return;
      }
      const target = createF1InvoiceOpenTarget({
        dealUuid: props.dealUuid,
        invoiceId: row.invoiceId,
        orgId: orgId.value,
        role: activeRole.value,
        snapshot: snapshot.value,
        revision: row.revision,
        version: F1_CONTRACT_VERSION,
      });
      props.onOpenDocument?.(target);
    }

    function triggerReturn(): void {
      const target = safeBackPath();
      if (typeof window !== 'undefined' && window.history?.length > 1) {
        window.history.back();
        return;
      }
      if (typeof window !== 'undefined') {
        window.location.assign(target);
      }
    }

    watch(
      () => props.signal,
      (next, prev) => {
        attachHostSignal(next);
        if (prev?.aborted && next && !next.aborted && !props.revoked) {
          needsFilterRestore = lastAllowedFilter.value !== null;
          void load();
        }
      },
      { immediate: true },
    );

    watch(
      () => [
        props.gateway,
        props.dealUuid,
        props.role,
        props.routeKey,
        props.catalogVersion,
        props.uiSchemaVersion,
        props.transportVersion,
        props.mappingVersion,
        props.permissionsVersion,
        props.revoked,
        props.expectedSnapshot ?? '',
        props.expectedOrgId ?? '',
        props.filter?.period ?? '',
        props.filter?.direction ?? '',
        props.filter?.status ?? '',
        props.filter?.number ?? '',
        props.filter?.currency ?? '',
      ],
      () => {
        void load();
      },
      { immediate: true },
    );

    onBeforeUnmount(() => {
      seq++;
      abortCurrent();
      detachHostSignal();
      clearDisplayedData(true);
    });

    return () => {
      const back = safeBackPath();
      const standalone = safeStandaloneHref();
      const historyOwner = props.mode === 'standalone' ? 'aifina_standalone' : 'flexcrm_host';
      const canOpen = allowedActions.value.includes('open');
      const rootAttrs = {
        'data-f2-accounting-slot': slotId,
        'data-f2-mode': props.mode,
        'data-f2-history-owner': historyOwner,
        'data-f2-catalog-version': F2_NAV_CATALOG_VERSION,
        'data-f2-role': props.role,
        'data-f2-route-key': props.routeKey,
        'data-f2-direction': props.filter?.direction ?? F2_ENABLED_DIRECTION,
        'data-f2-period': props.filter?.period ?? '',
        'data-f2-state': state.value,
        'data-f2-permissions-version': props.permissionsVersion,
        'data-f2-back-path': back,
        'data-f2-effects-count': '0',
        'data-f2-stale-hidden': String(staleHidden.value),
        'data-f2-total-hidden': String(totalHidden.value),
        'data-f2-total-balance-minor': totalBalance.value?.minor ?? '',
        'data-f2-total-balance-currency': totalBalance.value?.currency ?? '',
        'data-f2-snapshot': snapshot.value ?? '',
        'data-f2-error-code': errorCode.value ?? '',
      };

      const children = [];
      if (props.mode === 'standalone') {
        children.push(
          h('header', { 'data-f2-shell-header': 'true' }, [
            h('h1', 'Документы (исходящие)'),
          ]),
        );
      }

      if (state.value === 'denied' || state.value === 'cancelled' || state.value === 'error') {
        children.push(
          h('div', { role: 'alert', 'data-f2-refusal': state.value }, [
            h('p', errorMessage.value),
            h('span', { 'data-f2-total-label': 'hidden' }, 'Итог скрыт'),
            h(
              'button',
              {
                ref: backBtnRef,
                type: 'button',
                'data-f2-back-btn': 'true',
                onClick: triggerReturn,
              },
              'Назад',
            ),
            h(
              'a',
              { href: standalone, 'data-f2-standalone-entry': 'true' },
              'Открыть автономно без билета',
            ),
            state.value === 'error'
              ? h(
                  'button',
                  {
                    type: 'button',
                    'data-f2-retry-btn': 'true',
                    onClick: () => void load(),
                  },
                  'Повторить',
                )
              : null,
          ]),
        );
        return h('section', rootAttrs, children);
      }

      if (state.value === 'empty_confirmed') {
        children.push(
          h('p', { 'data-f2-empty': 'true' }, 'Исходящих документов за выбранный период нет.'),
        );
        children.push(h('div', { 'data-f2-total-label': 'hidden' }, 'Итог скрыт'));
        return h('section', rootAttrs, children);
      }

      children.push(
        h(
          'ul',
          { 'data-f2-rows': 'true' },
          rows.value.map((row) =>
            h(
              'li',
              {
                key: row.invoiceId,
                'data-invoice-id': row.invoiceId,
                'data-invoice-revision': row.revision,
              },
              [
                h(
                  'span',
                  { 'data-invoice-summary': row.invoiceId },
                  `${row.number} (${row.date}) — ${formatMoneyDto(row.balance)}`,
                ),
                canOpen
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-f2-open': row.invoiceId,
                        onClick: () => openRow(row),
                      },
                      'Открыть',
                    )
                  : null,
              ],
            ),
          ),
        ),
      );

      children.push(
        totalBalance.value
          ? h(
              'output',
              { 'data-f2-total': 'visible' },
              formatMoneyDto(totalBalance.value),
            )
          : h('span', { 'data-f2-total-label': 'hidden' }, 'Итог скрыт'),
      );

      return h('section', rootAttrs, children);
    };
  },
});

export function mount(container: Element, props: {
  route: string;
  schema: UiSchemaV2;
  getSiblingToken?: () => Promise<string>;
  hostGateway?: F1HostGateway;
  dealUuid?: string;
  profile?: 'legacy' | 'f1' | 'f2';
  filter?: F2OutgoingSlotFilter;
  signal?: AbortSignal;
  role?: string;
  routeKey?: string;
  catalogVersion?: string;
  permissionsVersion?: string;
  backPath?: string;
  revoked?: boolean;
  onOpenDocument?: (target: F1InvoiceOpenTarget) => void;
  onStatusChange?: (event: F2OutgoingSlotStatusEvent) => void;
}): () => void {
  const url = new URL(props.route, location.origin);
  if (!props.route.startsWith('/app/accounting/') || url.origin !== location.origin ||
      !url.pathname.startsWith('/app/accounting/')) throw new Error('Invalid accounting route');
  unmount(container);
  let transport: FormTransport;
  let readOnly = false;
  if (props.hostGateway) {
    validateF1UiSchemaV2(props.schema);
    if (!props.dealUuid) throw new Error('F1 host gateway requires dealUuid');
    if (props.profile === 'f2') {
      // C41c: reuse single container root and render read-only outgoing list without a second root.
      const root = createApp(FederatedOutgoingAccountingSlot, {
        gateway: props.hostGateway,
        dealUuid: props.dealUuid,
        role: props.role,
        routeKey: props.routeKey,
        catalogVersion: props.catalogVersion,
        permissionsVersion: props.permissionsVersion,
        filter: props.filter,
        signal: props.signal,
        backPath: props.backPath,
        revoked: props.revoked,
        onOpenDocument: props.onOpenDocument,
        onStatusChange: props.onStatusChange,
      });
      roots.set(container, root);
      root.mount(container);
      return () => { if (roots.get(container) === root) unmount(container); };
    }
    transport = f1ReadOnlyFormTransport(
      props.hostGateway,
      props.dealUuid,
      'v1',
      props.filter,
      props.signal,
    );
    readOnly = true;
  } else if (props.profile === 'f1' || props.profile === 'f2') {
    // C40b: F1/F2 profiles never gain write/dispatch capability even with a sibling token provider.
    transport = f2ReadOnlyFormTransport(props.getSiblingToken);
    readOnly = true;
  } else {
    if (!props.getSiblingToken) throw new Error('Sibling token provider or hostGateway required');
    transport = siblingFormTransport(new AifinaApiClient('', undefined, props.getSiblingToken));
  }
  const root = createApp(AfFormRenderer, {route:props.route, schema:props.schema, transport, readOnly});
  roots.set(container, root);
  root.mount(container);
  return () => { if (roots.get(container) === root) unmount(container); };
}
