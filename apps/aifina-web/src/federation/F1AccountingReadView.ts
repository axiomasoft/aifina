import {
  defineComponent,
  h,
  onBeforeUnmount,
  ref,
  shallowRef,
  watch,
  type PropType,
} from 'vue';
import {
  F1_CONTRACT_VERSION,
  SIBLING_INVOICE_READ_ACTIONS,
  createF1InvoiceOpenTarget,
  formatMoneyDto,
  type F1InvoiceOpenTarget,
} from '../transport/apiClient';
import type {
  F1HostGateway,
  F1InvoiceFormPreview,
  F1InvoiceRow,
} from '../transport/f1HostGateway';
import {
  F1_HOST_ADAPTER_VERSION,
  F1_MANIFEST_SCHEMA_VERSION,
  F1_SUPPORTED_VERSIONS,
  F1HostContractError,
  buildF1OutcomeResponse,
  validateF1BindingsSnapshot,
  type F1DensityMode,
  type F1HostComponentEventsV1,
  type F1HostNavigatorPort,
  type F1HostVersionTuple,
  type F1PlacementCode,
  type F1ReadResponseV1,
  type F1ThemeMode,
} from './f1HostComponentContract';

export const F1_STANDALONE_ENTRY_PATH = '/app/accounting/invoices';

type ViewStatus =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'empty_confirmed'
  | 'unsupported_version'
  | 'contact_admin'
  | 'not_found'
  | 'version_conflict'
  | 'network_error'
  | 'unavailable';

const VIEW_TITLES: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  ru: {
    aifina_main_nav: 'Документы',
    aifina_deal_postings_tab: 'Счета сделки',
  },
  en: {
    aifina_main_nav: 'Documents',
    aifina_deal_postings_tab: 'Deal invoices',
  },
};

function localizedTitle(locale: string, placementId: string): string {
  const lang = locale.toLowerCase().startsWith('en') ? 'en' : 'ru';
  return VIEW_TITLES[lang]?.[placementId] ?? VIEW_TITLES['ru']!['aifina_deal_postings_tab']!;
}

function localizedLabel(locale: string, key: 'retry' | 'close' | 'open' | 'standalone' | 'empty' | 'selectDeal'): string {
  const en = locale.toLowerCase().startsWith('en');
  switch (key) {
    case 'retry':
      return en ? 'Retry' : 'Повторить';
    case 'close':
      return en ? 'Close' : 'Закрыть';
    case 'open':
      return en ? 'Open' : 'Открыть';
    case 'standalone':
      return en ? 'Open standalone without ticket' : 'Открыть самостоятельно без билета';
    case 'empty':
      return en ? 'No invoices for the selected deal.' : 'По выбранной сделке счетов нет.';
    case 'selectDeal':
      return en ? 'Select an allowed deal to view invoices.' : 'Выберите разрешённую сделку для просмотра счетов.';
  }
}

export const F1AccountingReadView = defineComponent({
  name: 'F1AccountingReadView',
  props: {
    versions: {
      type: Object as PropType<F1HostVersionTuple>,
      default: () => F1_SUPPORTED_VERSIONS,
    },
    serverIssuedVersions: {
      type: Object as PropType<F1HostVersionTuple>,
      default: () => F1_SUPPORTED_VERSIONS,
    },
    placementId: {
      type: String as PropType<F1PlacementCode>,
      required: true,
    },
    nodeId: {
      type: String,
      required: true,
    },
    generation: {
      type: Number,
      required: true,
    },
    target: {
      type: Object as PropType<F1InvoiceOpenTarget | null>,
      default: null,
    },
    theme: {
      type: String as PropType<F1ThemeMode>,
      default: 'light',
    },
    locale: {
      type: String,
      default: 'ru',
    },
    density: {
      type: String as PropType<F1DensityMode>,
      default: 'comfortable',
    },
    navigator: {
      type: Object as PropType<F1HostNavigatorPort>,
      required: true,
    },
    transport: {
      type: Object as PropType<F1HostGateway>,
      required: true,
    },
    signal: {
      type: Object as PropType<AbortSignal>,
      required: true,
    },
    checkUnsavedChanges: {
      type: Function as PropType<() => boolean | Promise<boolean>>,
      required: true,
    },
    standaloneHref: {
      type: String,
      default: F1_STANDALONE_ENTRY_PATH,
    },
    events: {
      type: Object as PropType<F1HostComponentEventsV1>,
      default: undefined,
    },
  },
  setup(props) {
    const rootEl = ref<HTMLElement | null>(null);
    const status = shallowRef<ViewStatus>('idle');
    const errorMessage = shallowRef('');
    const errorCode = shallowRef('');
    const rows = shallowRef<readonly F1InvoiceRow[]>([]);
    const snapshot = shallowRef('');
    const orgId = shallowRef('');
    const role = shallowRef('');
    const preview = shallowRef<F1InvoiceFormPreview | null>(null);
    const allowedActions = shallowRef<readonly string[]>([]);

    let localAbort: AbortController | null = null;
    let boundSignal: AbortSignal | null = null;
    let activeCallSeq = 0;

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

    function clearData(): void {
      rows.value = [];
      snapshot.value = '';
      orgId.value = '';
      role.value = '';
      preview.value = null;
      allowedActions.value = [];
      props.events?.onAllowedActionsChange?.([]);
    }

    function emitOutcome(
      callId: string,
      generation: number,
      outcome: F1ReadResponseV1['outcome'],
      extras?: {
        readonly errorCode?: string;
        readonly message?: string;
        readonly allowedActions?: readonly string[];
        readonly title?: string;
        readonly retryable?: boolean;
        readonly fallback?: F1ReadResponseV1['fallback'];
      },
    ): void {
      const event: F1ReadResponseV1 = Object.freeze({
        contractVersion: F1_CONTRACT_VERSION,
        adapterVersion: F1_HOST_ADAPTER_VERSION,
        callId,
        nodeId: props.nodeId,
        generation: Number.isSafeInteger(generation) && generation >= 1 ? generation : 1,
        outcome,
        ...(extras?.allowedActions ? { allowedActions: [...extras.allowedActions] } : {}),
        ...(extras?.errorCode ? { errorCode: extras.errorCode } : {}),
        ...(extras?.message ? { message: extras.message } : {}),
        ...(typeof extras?.retryable === 'boolean' ? { retryable: extras.retryable } : {}),
        ...(extras?.fallback ? { fallback: extras.fallback } : {}),
        ...(extras?.title ? { title: extras.title } : {}),
      });
      props.events?.onCompleted?.(event);
    }

    function onHostAbort(): void {
      abortCurrent();
      clearData();
      const callId = `abort_${activeCallSeq}`;
      status.value = 'idle';
      emitOutcome(callId, props.generation, 'cancelled', {
        errorCode: 'aifina.f1.cancelled',
        message: 'Запрос отменён хостом',
        retryable: false,
        fallback: 'none',
      });
    }

    function attachHostSignal(signal: AbortSignal): void {
      if (boundSignal === signal) return;
      detachHostSignal();
      boundSignal = signal;
      signal.addEventListener('abort', onHostAbort);
    }

    async function handleClose(): Promise<void> {
      const hasUnsaved = await props.checkUnsavedChanges();
      if (hasUnsaved) {
        props.events?.onDirtyStateChange?.(true);
        return;
      }
      props.events?.onDirtyStateChange?.(false);
      abortCurrent();
      props.navigator.requestReturn(
        preview.value ? { invoiceId: preview.value.invoiceId } : undefined,
      );
      props.navigator.focusReturn();
    }

    function onRootKeydown(event: KeyboardEvent): void {
      if (event.key === 'Escape') {
        event.preventDefault();
        void handleClose();
      }
    }

    function openRow(row: F1InvoiceRow): void {
      const dealUuid = props.target?.dealUuid;
      if (!dealUuid || !orgId.value || !role.value || !snapshot.value) return;
      const nextTarget = createF1InvoiceOpenTarget({
        dealUuid,
        invoiceId: row.invoiceId,
        orgId: orgId.value,
        role: role.value,
        snapshot: snapshot.value,
        revision: row.revision,
        version: F1_CONTRACT_VERSION,
      });
      props.events?.onNavigateRequest?.(nextTarget);
      props.navigator.navigate(nextTarget);
    }

    async function load(): Promise<void> {
      abortCurrent();
      clearData();
      errorMessage.value = '';
      errorCode.value = '';

      const seq = ++activeCallSeq;
      const callId = `f1_view_${props.generation}_${seq}`;
      const runGeneration = props.generation;

      const title = localizedTitle(props.locale, props.placementId);
      props.events?.onTitleChange?.(title);
      props.events?.onDirtyStateChange?.(false);

      let validated: ReturnType<typeof validateF1BindingsSnapshot>;
      try {
        validated = validateF1BindingsSnapshot(
          {
            versions: props.versions,
            placementId: props.placementId,
            nodeId: props.nodeId,
            generation: props.generation,
            target: props.target,
            theme: props.theme,
            locale: props.locale,
            density: props.density,
            navigator: props.navigator,
            transport: props.transport,
            signal: props.signal,
            checkUnsavedChanges: props.checkUnsavedChanges,
          },
          props.serverIssuedVersions,
        );
      } catch (err) {
        if (err instanceof F1HostContractError) {
          errorCode.value = err.code;
          errorMessage.value = err.message;
          if (err.code === 'UNSUPPORTED_ADAPTER_VERSION' || err.code === 'VERSION_MISMATCH') {
            status.value = 'unsupported_version';
            emitOutcome(callId, runGeneration, 'unsupported_version', {
              errorCode: err.code,
              message: err.message,
              retryable: false,
              fallback: 'standalone_entry_without_ticket',
            });
            return;
          }
          status.value = 'unavailable';
          emitOutcome(callId, runGeneration, 'receiver_missing', {
            errorCode: err.code,
            message: err.message,
            retryable: false,
            fallback: 'none',
          });
          return;
        }
        status.value = 'unavailable';
        errorCode.value = 'aifina.f1.invalid_bindings';
        errorMessage.value = 'Недопустимая конфигурация компонента';
        emitOutcome(callId, runGeneration, 'receiver_missing', {
          errorCode: errorCode.value,
          message: errorMessage.value,
          retryable: false,
          fallback: 'none',
        });
        return;
      }

      if (props.signal.aborted) {
        status.value = 'idle';
        emitOutcome(callId, validated.generation, 'cancelled', {
          errorCode: 'aifina.f1.cancelled',
          message: 'Запрос отменён',
          retryable: false,
          fallback: 'none',
        });
        return;
      }

      const controller = new AbortController();
      localAbort = controller;
      const isStale = () =>
        controller.signal.aborted ||
        props.signal.aborted ||
        activeCallSeq !== seq ||
        props.generation !== validated.generation;

      status.value = 'loading';
      try {
        const screen = await props.transport.getInvoiceScreen(
          { version: 'aifina.ui/v2' },
          controller.signal,
        );
        if (isStale()) return;

        const safeActions = screen.allowedActions.filter((a) =>
          SIBLING_INVOICE_READ_ACTIONS.has(a),
        );
        allowedActions.value = safeActions;
        orgId.value = screen.orgId;
        role.value = screen.role;
        props.events?.onAllowedActionsChange?.(safeActions);

        if (!validated.target) {
          status.value = 'empty_confirmed';
          emitOutcome(callId, validated.generation, 'ok', {
            allowedActions: safeActions,
            title,
            fallback: 'none',
          });
          return;
        }

        const page = await props.transport.listInvoices(
          {
            dealUuid: validated.target.dealUuid,
            version: F1_CONTRACT_VERSION,
            limit: 50,
          },
          controller.signal,
        );
        if (isStale()) return;

        if (page.orgId !== screen.orgId || page.role !== screen.role) {
          clearData();
          status.value = 'version_conflict';
          errorCode.value = 'aifina.f1.scope_mismatch';
          errorMessage.value = 'Область ответа не совпадает с текущей ролью или организацией.';
          emitOutcome(callId, validated.generation, 'version_conflict', {
            errorCode: errorCode.value,
            message: errorMessage.value,
            retryable: false,
            fallback: 'none',
          });
          return;
        }

        snapshot.value = page.snapshot;
        rows.value = page.invoices;

        const selected = validated.target.invoiceId;
        if (selected && page.invoices.some((r) => r.invoiceId === selected)) {
          const detail = await props.transport.formPreview(
            {
              dealUuid: validated.target.dealUuid,
              invoiceId: selected,
              version: F1_CONTRACT_VERSION,
              snapshot: page.snapshot,
              revision: validated.target.revision,
            },
            controller.signal,
          );
          if (isStale()) return;
          preview.value = detail;
        }

        status.value = page.invoices.length === 0 ? 'empty_confirmed' : 'ready';
        emitOutcome(callId, validated.generation, 'ok', {
          allowedActions: safeActions,
          title,
          fallback: 'none',
        });
      } catch (err) {
        if (isStale()) return;
        clearData();
        const errStatus =
          typeof (err as { status?: unknown })?.status === 'number'
            ? (err as { status: number }).status
            : 0;
        const code =
          typeof (err as { code?: unknown })?.code === 'string'
            ? (err as { code: string }).code
            : 'aifina.f1.network_error';
        errorCode.value = code;

        if (errStatus === 403) {
          status.value = 'contact_admin';
          errorMessage.value = 'Недостаточно прав для просмотра счетов. Обратитесь к администратору.';
          emitOutcome(callId, validated.generation, 'denied', {
            errorCode: code,
            message: errorMessage.value,
            retryable: false,
            fallback: 'contact_admin',
          });
          return;
        }
        if (errStatus === 404) {
          status.value = 'not_found';
          errorMessage.value = 'Сделка или документ недоступны.';
          emitOutcome(callId, validated.generation, 'denied', {
            errorCode: code,
            message: errorMessage.value,
            retryable: false,
            fallback: 'none',
          });
          return;
        }
        if (errStatus === 409) {
          status.value = 'version_conflict';
          errorMessage.value = 'Конфликт версий снимка. Повторите загрузку.';
          emitOutcome(callId, validated.generation, 'version_conflict', {
            errorCode: code,
            message: errorMessage.value,
            retryable: false,
            fallback: 'none',
          });
          return;
        }
        status.value = 'network_error';
        errorMessage.value = 'Не удалось выполнить чтение. Повторите попытку.';
        const response = buildF1OutcomeResponse(
          {
            contractVersion: F1_CONTRACT_VERSION,
            adapterVersion: F1_HOST_ADAPTER_VERSION,
            callId,
            nodeId: validated.nodeId,
            generation: validated.generation,
            surface: 'trusted_component',
            kind: 'invoice_list',
            dealUuid: validated.target?.dealUuid ?? '00000000-0000-7000-8000-000000000000',
          },
          'network_error',
          errorMessage.value,
          code,
        );
        props.events?.onCompleted?.(response);
      } finally {
        if (localAbort === controller) {
          localAbort = null;
        }
      }
    }

    watch(
      () => props.signal,
      (nextSignal) => attachHostSignal(nextSignal),
      { immediate: true },
    );

    watch(
      () => [
        props.versions.adapterVersion,
        props.versions.manifestSchemaVersion,
        props.versions.uiSchemaVersion,
        props.versions.transportVersion,
        props.placementId,
        props.nodeId,
        props.generation,
        props.target?.dealUuid ?? '',
        props.target?.invoiceId ?? '',
        props.target?.snapshot ?? '',
        props.target?.revision ?? '',
      ],
      () => {
        void load();
      },
      { immediate: true },
    );

    onBeforeUnmount(() => {
      abortCurrent();
      detachHostSignal();
      clearData();
    });

    return () => {
      const title = localizedTitle(props.locale, props.placementId);
      const attrs = {
        ref: rootEl,
        'data-af-f1-host-view': 'true',
        'data-adapter-version': F1_HOST_ADAPTER_VERSION,
        'data-manifest-schema': F1_MANIFEST_SCHEMA_VERSION,
        'data-placement': props.placementId,
        'data-node-id': props.nodeId,
        'data-generation': String(props.generation),
        'data-theme': props.theme,
        'data-density': props.density,
        'data-status': status.value,
        lang: props.locale,
        tabindex: -1,
        onKeydown: onRootKeydown,
      };

      if (status.value === 'unsupported_version') {
        return h('section', attrs, [
          h('div', { role: 'alert', 'data-af-f1-error': 'unsupported_version' }, [
            h('p', errorMessage.value),
            h(
              'a',
              {
                href: props.standaloneHref,
                'data-af-f1-standalone-fallback': 'true',
              },
              localizedLabel(props.locale, 'standalone'),
            ),
          ]),
        ]);
      }

      const header = h('header', { 'data-af-f1-header': 'true' }, [
        h('h2', title),
        h(
          'button',
          {
            type: 'button',
            'data-af-f1-close': 'true',
            onClick: () => void handleClose(),
          },
          localizedLabel(props.locale, 'close'),
        ),
      ]);

      if (
        status.value === 'contact_admin' ||
        status.value === 'not_found' ||
        status.value === 'version_conflict' ||
        status.value === 'unavailable'
      ) {
        return h('section', attrs, [
          header,
          h('p', { role: 'alert', 'data-af-f1-error': status.value }, errorMessage.value),
        ]);
      }

      if (status.value === 'network_error') {
        return h('section', attrs, [
          header,
          h('p', { role: 'alert', 'data-af-f1-error': 'network_error' }, errorMessage.value),
          h(
            'button',
            {
              type: 'button',
              'data-af-f1-retry': 'true',
              onClick: () => void load(),
            },
            localizedLabel(props.locale, 'retry'),
          ),
        ]);
      }

      if (status.value === 'empty_confirmed') {
        return h('section', attrs, [
          header,
          h(
            'p',
            { 'data-af-f1-empty': 'true' },
            props.target
              ? localizedLabel(props.locale, 'empty')
              : localizedLabel(props.locale, 'selectDeal'),
          ),
        ]);
      }

      return h('section', attrs, [
        header,
        h(
          'ul',
          { 'data-af-f1-rows': 'true' },
          rows.value.map((row) =>
            h(
              'li',
              { key: row.invoiceId, 'data-invoice-id': row.invoiceId },
              [
                h('span', `${row.number} (${row.date}) — ${formatMoneyDto(row.balance)}`),
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-f1-open': row.invoiceId,
                    onClick: () => openRow(row),
                  },
                  localizedLabel(props.locale, 'open'),
                ),
              ],
            ),
          ),
        ),
        preview.value
          ? h('div', { 'data-af-f1-preview': preview.value.invoiceId }, [
              h('span', `${preview.value.number ?? preview.value.invoiceId} (${preview.value.revision})`),
            ])
          : null,
      ]);
    };
  },
});
