import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export type NodeServiceStatusItem = {
  readonly serviceId: string;
  readonly label: string;
  readonly state: string;
  readonly detail: string;
};

export type InstanceSystemRequest = {
  readonly installationId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type InstanceSystemSnapshot = {
  readonly installationId: string;
  readonly permissionsVersion?: string;
  readonly canReadNodeStatus: boolean;
  readonly nodeVersion: string;
  readonly lagSecs: number | null;
  readonly lastBackupUtc: string;
  readonly checkedAtUtc: string;
  readonly financialData: false;
  readonly backupContentIncluded: false;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly services: readonly NodeServiceStatusItem[];
  readonly connectionLost?: boolean;
};

export type InstanceSystemStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'unknown_outcome'
  | 'error';

export const INSTANCE_SYSTEM_SCREEN_ID = 'aifina.instance_admin.system';
export const INSTANCE_SYSTEM_ACTION_ID = 'show_status';
export const INSTANCE_SYSTEM_UNCONFIGURED_MESSAGE =
  'Источник состояния узла не подключён. Действие «Проверить состояние» закрыто до подтверждения источника.';
export const INSTANCE_SYSTEM_FORBIDDEN_MESSAGE =
  'Недостаточно прав для чтения состояния узла У (отдельное право без доступа к содержимому копии).';
export const INSTANCE_SYSTEM_UNKNOWN_MESSAGE =
  'Связь с узлом потеряна: текущее состояние неизвестно. Содержимое копии, суммы и запуск восстановления недоступны.';
export const INSTANCE_SYSTEM_MISMATCH_MESSAGE =
  'Ответ относится к другой установке, содержит финансовые данные или содержимое копии и отклонён.';
export const INSTANCE_SYSTEM_NO_MUTATE_NOTE =
  'Просмотр показывает только метаданные состояния узла и дату последней копии. Содержимое копии, суммы и запуск восстановления здесь недоступны.';
export const INSTANCE_SYSTEM_EMPTY_ALLOWED_MESSAGE =
  'Данных о службах узла пока нет. Можно уточнить подключение узла (только чтение).';
export const INSTANCE_SYSTEM_EMPTY_READONLY_MESSAGE =
  'Данных о службах узла пока нет. Шаг «Уточнить подключение узла» закрыт без права чтения состояния.';
export const INSTANCE_SYSTEM_FIELD_GAP_NOTE =
  'Текущие /healthz и /readyz не передают версию сборки, задержку репликации и дату резервной копии; отсутствующие поля помечены как «не передано узлом».';
export const INSTANCE_SYSTEM_MISSING_SERVICE_MESSAGE =
  'Запрошенная служба отсутствует в ответе узла.';
export const INSTANCE_SYSTEM_CONNECT_CHECK_NOTE =
  'Проверка подключения выполняется только на чтение; восстановление и доступ к копии не запускаются.';

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;

function cleanSafeId(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  return SAFE_ID_RE.test(trimmed) ? trimmed : '';
}

function cleanText(raw: unknown, fallback = ''): string {
  return typeof raw === 'string' && raw.trim() ? raw.trim() : fallback;
}

function cleanNonNegInt(raw: unknown): number | null {
  return typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0 ? raw : null;
}

export function readSystemServiceParam(
  search = typeof window !== 'undefined' ? window.location.search : '',
): string {
  const raw = (new URLSearchParams(search).get('svc') ?? '').trim();
  return SAFE_ID_RE.test(raw) ? raw : '';
}

export function writeSystemServiceParam(
  serviceId: string,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const val = serviceId && SAFE_ID_RE.test(serviceId) ? serviceId : '';
  const prev = url.searchParams.get('svc') ?? '';
  if (val === prev) return;
  if (val) url.searchParams.set('svc', val);
  else url.searchParams.delete('svc');
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') window.history.pushState({afSvc: val}, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

export function mergeNodeServices(
  existing: readonly NodeServiceStatusItem[],
  incoming: readonly NodeServiceStatusItem[],
): NodeServiceStatusItem[] {
  const byId = new Map<string, NodeServiceStatusItem>();
  for (const item of existing) byId.set(item.serviceId, item);
  for (const item of incoming) byId.set(item.serviceId, item);
  return [...byId.values()];
}

export function validateSystemSnapshot(
  snap: InstanceSystemSnapshot,
  expectedInstallationId: string,
): {readonly ok: true} | {readonly ok: false; readonly reason: 'financial' | 'backup' | 'scope'} {
  if ((snap.financialData as boolean) === true) return {ok: false, reason: 'financial'};
  if ((snap.backupContentIncluded as boolean) === true) return {ok: false, reason: 'backup'};
  if (expectedInstallationId && snap.installationId && snap.installationId !== expectedInstallationId) {
    return {ok: false, reason: 'scope'};
  }
  return {ok: true};
}

export function parseSystemSnapshotFromProbes(
  healthRaw: unknown,
  readyRaw: unknown,
  expectedInstallationId: string,
  checkedAtUtc: string,
): {readonly ok: true; readonly data: InstanceSystemSnapshot} | {readonly ok: false; readonly reason: 'invalid' | 'financial' | 'backup' | 'scope'} {
  if (!healthRaw || typeof healthRaw !== 'object' || !readyRaw || typeof readyRaw !== 'object') {
    return {ok: false, reason: 'invalid'};
  }
  const hObj = healthRaw as Record<string, unknown>;
  const rObj = readyRaw as Record<string, unknown>;
  if (hObj['financialData'] === true || rObj['financialData'] === true) {
    return {ok: false, reason: 'financial'};
  }
  if (
    hObj['backupContentIncluded'] === true
    || rObj['backupContentIncluded'] === true
    || 'backupContent' in hObj
    || 'backupContent' in rObj
  ) {
    return {ok: false, reason: 'backup'};
  }
  const inst = cleanSafeId(hObj['installationId'] ?? rObj['installationId'] ?? hObj['installId'] ?? rObj['installId']);
  if (expectedInstallationId && inst && inst !== expectedInstallationId) {
    return {ok: false, reason: 'scope'};
  }
  const services: NodeServiceStatusItem[] = [
    {
      serviceId: 'api_health',
      label: cleanText(hObj['service'], 'aifina-server'),
      state: cleanText(hObj['status'], 'unknown'),
      detail: 'GET /healthz',
    },
    {
      serviceId: 'api_ready',
      label: 'Готовность узла',
      state: rObj['ready'] === true ? 'ready' : 'not_ready',
      detail: `wasmReady=${String(rObj['wasmReady'] === true)}, enableMigrations=${String(rObj['enableMigrations'] === true || rObj['enable_migrations'] === true)}`,
    },
  ];
  const permissionsVersion = cleanText(hObj['permissionsVersion'] ?? rObj['permissionsVersion']) || undefined;
  return {
    ok: true,
    data: {
      installationId: inst || expectedInstallationId,
      ...(permissionsVersion ? {permissionsVersion} : {}),
      canReadNodeStatus: true,
      nodeVersion: cleanText(hObj['version'] ?? rObj['version']),
      lagSecs: cleanNonNegInt(rObj['lagSecs'] ?? rObj['lag_secs']),
      lastBackupUtc: cleanText(rObj['lastBackupUtc'] ?? rObj['last_backup_utc']),
      checkedAtUtc: cleanText(rObj['checkedAtUtc'], checkedAtUtc),
      financialData: false,
      backupContentIncluded: false,
      complete: true,
      nextCursor: null,
      services,
    },
  };
}

export const InstanceAdminSystemPanel = defineComponent({
  name: 'InstanceAdminSystemPanel',
  props: {
    status: {type: String as PropType<InstanceSystemStatus>, required: true},
    installationId: {type: String, default: ''},
    nodeVersion: {type: String, default: ''},
    lagSecs: {type: Number as PropType<number | null>, default: null},
    lastBackupUtc: {type: String, default: ''},
    lastConfirmedBackupUtc: {type: String, default: ''},
    checkedAtUtc: {type: String, default: ''},
    services: {type: Array as PropType<readonly NodeServiceStatusItem[]>, required: true},
    selectedService: {type: Object as PropType<NodeServiceStatusItem | null>, default: null},
    canReadNodeStatus: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    focusTarget: {type: String, default: ''},
    onShowStatus: {type: Function as PropType<(serviceId?: string) => void>, required: true},
    onClarifyConnection: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const showStatusBtn = ref<HTMLButtonElement | null>(null);
    const listRoot = ref<HTMLElement | null>(null);

    watch(
      () => props.focusTarget,
      async (target) => {
        if (!target) return;
        await nextTick();
        const btn = listRoot.value?.querySelector<HTMLElement>(
          `[data-af-svc-btn="${CSS.escape(target)}"]`,
        );
        (btn ?? showStatusBtn.value ?? headingEl.value)?.focus();
      },
    );

    return () => {
      const safeRef = safeOpaqueRef(props.supportRef);
      const locked = props.status === 'forbidden' || props.status === 'unconfigured';
      const missingLiveFields = !props.nodeVersion || props.lagSecs === null || !props.lastBackupUtc;
      const children = [
        h('div', {class: 'owner-section-head'}, [
          h('h2', {ref: headingEl, tabindex: '-1', 'data-af-system-heading': ''}, 'Состояние системы'),
          h('p', {class: 'owner-source'}, 'Службы узла, задержка и дата последней резервной копии'),
          h('p', {'data-af-system-guard-note': ''}, INSTANCE_SYSTEM_NO_MUTATE_NOTE),
          h('div', {class: 'af-error-actions'}, [
            h(
              'button',
              {
                ref: showStatusBtn,
                type: 'button',
                'data-af-system-show-status': INSTANCE_SYSTEM_ACTION_ID,
                disabled: locked || !props.canReadNodeStatus || props.status === 'loading',
                onClick: () => props.onShowStatus(props.selectedService?.serviceId ?? props.services[0]?.serviceId),
              },
              'Проверить состояние',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-system-reload': '',
                disabled: props.status === 'unconfigured' || props.status === 'loading',
                onClick: () => props.onReload(),
              },
              'Обновить',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-system-help': '',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь по восстановлению',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-system-notice': ''}, props.notice));
      }

      if (props.status === 'unconfigured') {
        children.push(h('div', {role: 'alert', 'data-af-system-unconfigured': ''}, INSTANCE_SYSTEM_UNCONFIGURED_MESSAGE));
      } else if (props.status === 'loading') {
        children.push(h('p', {'aria-busy': 'true', 'data-af-system-loading': ''}, 'Проверка состояния узла…'));
      } else if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-system-forbidden': ''}, [
            h('p', props.error || INSTANCE_SYSTEM_FORBIDDEN_MESSAGE),
            safeRef ? h('p', {'data-af-system-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
          ]),
        );
      } else if (props.status === 'unknown_outcome') {
        children.push(
          h('div', {role: 'alert', 'data-af-system-unknown': ''}, [
            h('p', props.error || INSTANCE_SYSTEM_UNKNOWN_MESSAGE),
            props.lastConfirmedBackupUtc
              ? h('p', {'data-af-system-stale-backup': ''}, `Прежняя копия от ${props.lastConfirmedBackupUtc} (содержимое и суммы недоступны)`)
              : null,
            safeRef ? h('p', {'data-af-system-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
            h('button', {type: 'button', 'data-af-system-retry': '', onClick: () => props.onReload()}, 'Повторить проверку'),
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-system-error': ''}, [
            h('p', props.error || 'Не удалось проверить состояние узла.'),
            safeRef ? h('p', {'data-af-system-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
            h('button', {type: 'button', 'data-af-system-retry': '', onClick: () => props.onReload()}, 'Повторить'),
          ]),
        );
      }

      if (!locked && props.status !== 'idle' && props.status !== 'loading') {
        children.push(
          h('dl', {'data-af-system-summary': ''}, [
            h('dt', 'Установка'),
            h('dd', {'data-af-system-inst': ''}, props.installationId || '—'),
            h('dt', 'Версия узла'),
            h('dd', {'data-af-system-version': ''}, props.status === 'unknown_outcome' ? 'неизвестно' : (props.nodeVersion || 'не передано узлом')),
            h('dt', 'Задержка репликации'),
            h('dd', {'data-af-system-lag': ''}, props.status === 'unknown_outcome' ? 'неизвестно' : (props.lagSecs !== null ? `${props.lagSecs} с` : 'не передано узлом')),
            h('dt', 'Последняя копия (UTC)'),
            h('dd', {'data-af-system-backup': ''}, props.status === 'unknown_outcome'
              ? (props.lastConfirmedBackupUtc ? `прежняя от ${props.lastConfirmedBackupUtc}` : 'неизвестно')
              : (props.lastBackupUtc || 'не передано узлом')),
            h('dt', 'Время проверки (UTC)'),
            h('dd', {'data-af-system-checked-at': ''}, props.checkedAtUtc || '—'),
          ]),
        );
        if (props.status !== 'unknown_outcome' && missingLiveFields) {
          children.push(h('p', {'data-af-system-field-gap': ''}, INSTANCE_SYSTEM_FIELD_GAP_NOTE));
        }
      }

      if (!locked && props.status === 'empty') {
        children.push(
          h('div', {'data-af-system-empty': ''}, [
            h('p', props.canReadNodeStatus ? INSTANCE_SYSTEM_EMPTY_ALLOWED_MESSAGE : INSTANCE_SYSTEM_EMPTY_READONLY_MESSAGE),
            h(
              'button',
              {
                type: 'button',
                'data-af-system-clarify-btn': '',
                disabled: !props.canReadNodeStatus,
                onClick: () => props.onClarifyConnection(),
              },
              'Уточнить подключение узла',
            ),
          ]),
        );
      }

      if (!locked && props.services.length > 0 && props.status !== 'unknown_outcome') {
        children.push(
          h('table', {ref: listRoot, 'data-af-system-table': ''}, [
            h('thead', [
              h('tr', [
                h('th', 'Служба'),
                h('th', 'Состояние'),
                h('th', 'Подробности'),
                h('th', 'Действие'),
              ]),
            ]),
            h(
              'tbody',
              props.services.map(svc =>
                h('tr', {key: svc.serviceId, 'data-af-system-service': svc.serviceId}, [
                  h('td', svc.label),
                  h('td', svc.state),
                  h('td', svc.detail || '—'),
                  h('td', [
                    h(
                      'button',
                      {type: 'button', 'data-af-svc-btn': svc.serviceId, onClick: () => props.onShowStatus(svc.serviceId)},
                      'Открыть',
                    ),
                  ]),
                ]),
              ),
            ),
          ]),
        );
      }

      if (!locked && props.selectedService && props.status !== 'unknown_outcome') {
        const s = props.selectedService;
        children.push(
          h('section', {'data-af-svc-detail': s.serviceId, 'aria-label': 'Детали службы узла'}, [
            h('h3', s.label),
            h('dl', [
              h('dt', 'Идентификатор'),
              h('dd', s.serviceId),
              h('dt', 'Состояние'),
              h('dd', s.state),
              h('dt', 'Подробности'),
              h('dd', s.detail || '—'),
            ]),
            h('button', {type: 'button', 'data-af-svc-detail-close': '', onClick: () => props.onCloseDetail()}, 'Закрыть'),
          ]),
        );
      }

      if (!locked && !props.complete && props.nextCursor) {
        children.push(
          h(
            'button',
            {
              type: 'button',
              'data-af-system-load-more': '',
              disabled: props.status === 'loading_more',
              onClick: () => props.onLoadMore(),
            },
            props.status === 'loading_more' ? 'Загрузка…' : 'Загрузить ещё',
          ),
        );
      }

      return h('section', {class: 'owner-section', 'data-af-instance-system-panel': ''}, children);
    };
  },
});
