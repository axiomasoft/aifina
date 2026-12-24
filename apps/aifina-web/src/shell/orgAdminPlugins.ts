import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export type OrgPluginMode = 'ACTIVE' | 'READ_ONLY' | 'DISABLED';

export type OrgPluginItem = {
  readonly moduleId: string;
  readonly version: string;
  readonly generation: number;
  readonly title: string;
  readonly origin: string;
  readonly mode: OrgPluginMode;
  readonly requiredAbilities: readonly string[];
  readonly compatible: boolean;
  readonly compatibilityNote: string;
  readonly unavailableReason: string;
  readonly orgId: string;
  readonly links: readonly {readonly id: string; readonly entity: string}[];
  readonly actionId?: string;
  readonly actionLabel?: string;
  readonly sourceConfirmed: boolean;
};

export type OrgPluginListRequest = {
  readonly orgId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type OrgPluginListResponse = {
  readonly orgId: string;
  readonly permissionsVersion?: string;
  readonly canReadCatalog: boolean;
  readonly canEnableOrg: boolean;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly items: readonly OrgPluginItem[];
};

export type OrgPluginReviewResult = {
  readonly orgId: string;
  readonly permissionsVersion?: string;
  readonly module: OrgPluginItem;
};

export type OrgPluginsStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export const ORG_PLUGINS_SCREEN_ID = 'aifina.org_admin.plugins';
export const ORG_PLUGINS_REVIEW_ACTION_ID = 'review_module';
export const ORG_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник каталога модулей компании не подключён. Действие «Проверить модуль» закрыто до подтверждения источника.';
export const ORG_PLUGINS_DISABLED_MESSAGE =
  'Модуль отключён или недоступен. Старое действие больше не выполняется; перечитайте каталог компании.';
export const ORG_PLUGINS_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра каталога модулей компании (требуется plugin.catalog.read).';
export const ORG_PLUGINS_NO_ENABLE_NOTE =
  'Включение модулей требует отдельного права plugin.org.enable и подтверждённой операции. Просмотр не включает модуль и не выдаёт права.';
export const ORG_PLUGINS_EMPTY_READONLY_MESSAGE =
  'В компании пока нет доступных модулей. Шаг «Открыть каталог» закрыт без права plugin.catalog.read.';

const SAFE_MODULE_ID_RE = /^[A-Za-z0-9._-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;

export function readOrgAdminRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {readonly section: string; readonly pluginId: string} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawPlugin = (params.get('plugin') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    pluginId: SAFE_MODULE_ID_RE.test(rawPlugin) ? rawPlugin : '',
  };
}

export function writeOrgAdminRoute(
  next: {readonly section?: string; readonly pluginId?: string},
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  if ('section' in next) {
    const val = next.section && SAFE_SECTION_RE.test(next.section) ? next.section : '';
    const prev = url.searchParams.get('section') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('section', val);
      else url.searchParams.delete('section');
      changed = true;
    }
  }
  if ('pluginId' in next) {
    const val = next.pluginId && SAFE_MODULE_ID_RE.test(next.pluginId) ? next.pluginId : '';
    const prev = url.searchParams.get('plugin') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('plugin', val);
      else url.searchParams.delete('plugin');
      changed = true;
    }
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState({afAdminSection: next.section ?? '', afPlugin: next.pluginId ?? ''}, '', target);
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}

export function mergeOrgPlugins(
  existing: readonly OrgPluginItem[],
  incoming: readonly OrgPluginItem[],
): OrgPluginItem[] {
  const byKey = new Map<string, OrgPluginItem>();
  for (const item of existing) {
    byKey.set(`${item.moduleId}@${item.generation}`, item);
  }
  for (const item of incoming) {
    byKey.set(`${item.moduleId}@${item.generation}`, item);
  }
  return [...byKey.values()];
}

export function isPluginActionAllowed(item: OrgPluginItem | null | undefined): boolean {
  if (!item) return false;
  return item.sourceConfirmed && item.mode === 'ACTIVE' && item.compatible && !item.unavailableReason;
}

export function parseOrgPluginRecord(raw: unknown, fallbackOrgId: string): OrgPluginItem | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  const moduleId = typeof r['moduleId'] === 'string' && SAFE_MODULE_ID_RE.test(r['moduleId'].trim())
    ? r['moduleId'].trim()
    : '';
  if (!moduleId) return null;
  const rawGen = r['generation'];
  const generation = typeof rawGen === 'number' && Number.isSafeInteger(rawGen) && rawGen >= 0 ? rawGen : 0;
  const version = typeof r['version'] === 'string' && r['version'].trim()
    ? r['version'].trim()
    : `v${generation}`;
  const title = typeof r['title'] === 'string' && r['title'].trim() ? r['title'].trim() : moduleId;
  const origin = typeof r['origin'] === 'string' && r['origin'].trim() ? r['origin'].trim() : 'не указано';
  const rawMode = typeof r['mode'] === 'string' ? r['mode'].trim().toUpperCase() : 'READ_ONLY';
  const mode: OrgPluginMode = rawMode === 'ACTIVE' ? 'ACTIVE' : rawMode === 'DISABLED' ? 'DISABLED' : 'READ_ONLY';
  const requiredAbilities = Array.isArray(r['requiredAbilities'])
    ? r['requiredAbilities'].filter((v): v is string => typeof v === 'string' && v.trim().length > 0).map(v => v.trim())
    : [];
  const compatible = r['compatible'] !== false;
  const compatibilityNote = typeof r['compatibilityNote'] === 'string' ? r['compatibilityNote'].trim() : '';
  const unavailableReason = typeof r['unavailableReason'] === 'string' ? r['unavailableReason'].trim() : '';
  const orgId = typeof r['orgId'] === 'string' && r['orgId'].trim() ? r['orgId'].trim() : fallbackOrgId;
  const links = Array.isArray(r['links'])
    ? r['links']
      .filter((v): v is Record<string, unknown> => Boolean(v) && typeof v === 'object')
      .map(v => ({
        id: typeof v['id'] === 'string' ? v['id'] : '',
        entity: typeof v['entity'] === 'string' ? v['entity'] : '',
      }))
      .filter(v => v.id && v.entity)
    : [];
  const actionId = typeof r['actionId'] === 'string' && r['actionId'].trim() ? r['actionId'].trim() : undefined;
  const actionLabel = typeof r['actionLabel'] === 'string' && r['actionLabel'].trim() ? r['actionLabel'].trim() : undefined;
  return {
    moduleId,
    version,
    generation,
    title,
    origin,
    mode,
    requiredAbilities,
    compatible,
    compatibilityNote,
    unavailableReason,
    orgId,
    links,
    sourceConfirmed: r['sourceConfirmed'] !== false,
    ...(actionId ? {actionId} : {}),
    ...(actionLabel ? {actionLabel} : {}),
  };
}

export const OrgAdminPluginsPanel = defineComponent({
  name: 'OrgAdminPluginsPanel',
  props: {
    status: {type: String as PropType<OrgPluginsStatus>, required: true},
    items: {type: Array as PropType<readonly OrgPluginItem[]>, required: true},
    selected: {type: Object as PropType<OrgPluginItem | null>, default: null},
    canReadCatalog: {type: Boolean, required: true},
    canEnableOrg: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    focusModuleId: {type: String, default: ''},
    onReview: {type: Function as PropType<(moduleId: string) => void>, required: true},
    onRunAction: {type: Function as PropType<(moduleId: string) => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onOpenCatalog: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const listRoot = ref<HTMLElement | null>(null);

    watch(
      () => props.focusModuleId,
      async (moduleId) => {
        if (!moduleId) return;
        await nextTick();
        const btn = listRoot.value?.querySelector<HTMLElement>(
          `[data-af-plugin-review-btn="${CSS.escape(moduleId)}"]`,
        );
        (btn ?? headingEl.value)?.focus();
      },
    );

    return () => {
      const safeRef = safeOpaqueRef(props.supportRef);
      const children = [
        h('div', {class: 'owner-section-head'}, [
          h('h2', {ref: headingEl, tabindex: '-1', 'data-af-plugins-heading': ''}, 'Расширения'),
          h('p', {class: 'owner-source', 'data-af-plugins-source': ''}, 'Доступные и подключённые модули компании'),
          h('p', {'data-af-plugins-enable-guard': ''}, ORG_PLUGINS_NO_ENABLE_NOTE),
          h('div', {class: 'af-error-actions'}, [
            h(
              'button',
              {
                type: 'button',
                'data-af-plugin-review': ORG_PLUGINS_REVIEW_ACTION_ID,
                disabled: !props.canReadCatalog || props.status === 'unconfigured' || props.status === 'loading',
                onClick: () => {
                  const target = props.selected?.moduleId ?? props.items[0]?.moduleId ?? '';
                  if (target) props.onReview(target);
                  else props.onReload();
                },
              },
              'Проверить модуль',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-plugins-reload': '',
                disabled: props.status === 'loading' || props.status === 'unconfigured',
                onClick: () => props.onReload(),
              },
              'Перечитать каталог',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-plugins-help': '',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(
          h('p', {role: 'status', 'data-af-plugins-notice': '', class: 'af-status-bar'}, props.notice),
        );
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-plugins-unconfigured': '', class: 'af-status-bar'}, [
            h('p', ORG_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE),
          ]),
        );
      } else if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-plugins-forbidden': '', class: 'af-error-banner'}, [
            h('p', props.error || ORG_PLUGINS_FORBIDDEN_MESSAGE),
            safeRef ? h('p', {'data-af-plugins-support-ref': ''}, `Код обращения: ${safeRef}`) : null,
          ]),
        );
      } else if (props.status === 'loading') {
        children.push(h('p', {role: 'status', 'data-af-plugins-loading': ''}, 'Загрузка модулей компании…'));
      }

      if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-plugins-error': '', class: 'af-error-banner'}, [
            h('p', props.error || 'Не удалось загрузить каталог модулей компании.'),
            safeRef ? h('p', {'data-af-plugins-support-ref': ''}, `Код обращения: ${safeRef}`) : null,
            h('div', {class: 'af-error-actions'}, [
              h(
                'button',
                {type: 'button', 'data-af-plugins-retry': '', onClick: () => props.onReload()},
                'Перечитать каталог',
              ),
            ]),
          ]),
        );
      }

      if (props.status !== 'forbidden' && props.status !== 'unconfigured') {
        if (props.items.length > 0) {
          children.push(
            h(
              'div',
              {class: 'owner-cards', 'data-af-plugins-list': ''},
              props.items.map(item => {
                const actionAllowed = isPluginActionAllowed(item);
                const statusText = item.mode === 'ACTIVE'
                  ? 'Подключён'
                  : item.mode === 'DISABLED'
                    ? 'Отключён'
                    : 'Только чтение';
                return h(
                  'article',
                  {
                    key: `${item.moduleId}@${item.generation}`,
                    'data-af-plugin-row': item.moduleId,
                    'data-af-plugin-version': item.version,
                    'data-af-plugin-mode': item.mode,
                  },
                  [
                    h('h3', `${item.title} (${item.version})`),
                    h('p', {'data-af-plugin-origin': item.moduleId}, `Происхождение: ${item.origin}`),
                    h('p', {'data-af-plugin-status': item.moduleId}, `Статус: ${statusText}`),
                    h(
                      'p',
                      {'data-af-plugin-rights': item.moduleId},
                      `Требуемые права: ${item.requiredAbilities.length ? item.requiredAbilities.join(', ') : 'нет дополнительных'}`,
                    ),
                    h(
                      'p',
                      {'data-af-plugin-compat': item.moduleId},
                      `Совместимость: ${item.compatible ? 'совместим' : 'несовместим'}${item.compatibilityNote ? ` · ${item.compatibilityNote}` : ''}`,
                    ),
                    item.unavailableReason
                      ? h('p', {role: 'status', 'data-af-plugin-reason': item.moduleId}, `Причина недоступности: ${item.unavailableReason}`)
                      : null,
                    h('div', {class: 'af-error-actions'}, [
                      h(
                        'button',
                        {
                          type: 'button',
                          'data-af-plugin-review-btn': item.moduleId,
                          onClick: () => props.onReview(item.moduleId),
                        },
                        'Проверить модуль',
                      ),
                      item.actionId
                        ? h(
                          'button',
                          {
                            type: 'button',
                            'data-af-plugin-action-btn': item.moduleId,
                            disabled: !actionAllowed,
                            title: actionAllowed ? '' : (item.unavailableReason || ORG_PLUGINS_DISABLED_MESSAGE),
                            onClick: () => props.onRunAction(item.moduleId),
                          },
                          item.actionLabel ?? 'Выполнить действие',
                        )
                        : null,
                    ]),
                  ],
                );
              }),
            ),
          );

          if (props.nextCursor) {
            children.push(
              h('div', {class: 'af-error-actions'}, [
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-plugins-load-more': '',
                    disabled: props.status === 'loading_more',
                    onClick: () => props.onLoadMore(),
                  },
                  props.status === 'loading_more' ? 'Загрузка следующей страницы…' : 'Показать ещё',
                ),
              ]),
            );
          }
        } else if (props.status === 'empty' && props.complete) {
          children.push(
            h('div', {role: 'status', 'data-af-plugins-empty': '', class: 'af-status-bar'}, [
              props.canReadCatalog
                ? h(
                  'button',
                  {type: 'button', 'data-af-plugins-open-catalog': '', onClick: () => props.onOpenCatalog()},
                  'Открыть каталог',
                )
                : h('p', ORG_PLUGINS_EMPTY_READONLY_MESSAGE),
            ]),
          );
        }
      }

      if (props.selected && props.status !== 'forbidden' && props.status !== 'unconfigured') {
        const sel = props.selected;
        const actionAllowed = isPluginActionAllowed(sel);
        children.push(
          h(
            'section',
            {
              role: 'region',
              'aria-label': `Проверка модуля ${sel.title}`,
              'data-af-plugin-detail': sel.moduleId,
              class: 'af-status-bar',
            },
            [
              h('h3', `Проверка модуля: ${sel.title} (${sel.version})`),
              h('p', {'data-af-plugin-detail-origin': ''}, `Происхождение: ${sel.origin}`),
              h(
                'p',
                {'data-af-plugin-detail-rights': ''},
                `Требуемые права: ${sel.requiredAbilities.length ? sel.requiredAbilities.join(', ') : 'нет дополнительных'}`,
              ),
              h(
                'p',
                {'data-af-plugin-detail-compat': ''},
                `Совместимость: ${sel.compatible ? 'совместим' : 'несовместим'}${sel.compatibilityNote ? ` · ${sel.compatibilityNote}` : ''}`,
              ),
              sel.unavailableReason
                ? h('p', {role: 'status', 'data-af-plugin-detail-reason': ''}, `Причина недоступности: ${sel.unavailableReason}`)
                : null,
              h(
                'p',
                {'data-af-plugin-detail-enable-state': ''},
                props.canEnableOrg
                  ? 'Право plugin.org.enable подтверждено, но включение выполняется отдельной командой вне просмотра.'
                  : 'Включение закрыто: отсутствует право plugin.org.enable.',
              ),
              h('div', {class: 'af-error-actions'}, [
                sel.actionId
                  ? h(
                    'button',
                    {
                      type: 'button',
                      'data-af-plugin-detail-action': sel.moduleId,
                      disabled: !actionAllowed,
                      onClick: () => props.onRunAction(sel.moduleId),
                    },
                    sel.actionLabel ?? 'Выполнить действие',
                  )
                  : null,
                h(
                  'button',
                  {type: 'button', 'data-af-plugin-detail-close': '', onClick: () => props.onCloseDetail()},
                  'Закрыть проверку',
                ),
              ]),
            ],
          ),
        );
      }

      return h(
        'section',
        {
          ref: listRoot,
          class: 'owner-section',
          'data-af-admin-section': 'plugins',
          'data-af-screen-id': ORG_PLUGINS_SCREEN_ID,
        },
        children,
      );
    };
  },
});
