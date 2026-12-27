import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export type InstancePluginDependency = {
  readonly dependencyId: string;
  readonly title?: string;
  readonly requiredVersion: string;
};

export type InstanceCompanyDependencyState = {
  readonly orgId: string;
  readonly orgTitle: string;
  readonly availableVersion: string | null;
  readonly compatible: boolean;
  readonly reason?: string;
};

export type InstancePluginItem = {
  readonly moduleId: string;
  readonly version: string;
  readonly generation: number;
  readonly title: string;
  readonly installationId: string;
  readonly sourceConfirmed: boolean;
  readonly unavailableReason: string;
  readonly dependencies: readonly InstancePluginDependency[];
  readonly affectedCompanies: readonly InstanceCompanyDependencyState[];
  readonly compatible: boolean;
  readonly incompatibleCount: number;
};

export type InstancePluginListRequest = {
  readonly installationId: string;
  readonly orgId?: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type InstancePluginListResponse = {
  readonly installationId: string;
  readonly orgId?: string;
  readonly permissionsVersion?: string;
  readonly canReadCatalog: boolean;
  readonly canReadVersions: boolean;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly items: readonly InstancePluginItem[];
};

export type InstancePluginCompatibilityRequest = {
  readonly installationId: string;
  readonly moduleId: string;
  readonly version?: string;
  readonly orgId?: string;
};

export type InstancePluginCompatibilityResult = {
  readonly installationId: string;
  readonly orgId?: string;
  readonly permissionsVersion?: string;
  readonly plugin: InstancePluginItem;
};

export type InstancePluginsStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export const INSTANCE_PLUGINS_SCREEN_ID = 'aifina.instance_admin.plugins';
export const INSTANCE_PLUGINS_ACTION_ID = 'show_compatibility';
export const INSTANCE_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник применённых версий по установке не подключён. Действие «Проверить совместимость» закрыто до подтверждения источника.';
export const INSTANCE_PLUGINS_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра пакетов установки (требуются plugin.catalog.read и допуск к версиям по установке).';
export const INSTANCE_PLUGINS_READONLY_GUARD_NOTE =
  'Проверка совместимости только читает зависимости и доступный периметр компаний. Повторная проверка ничего не устанавливает и не включает пакеты в компаниях.';
export const INSTANCE_PLUGINS_EMPTY_ACTION_LABEL = 'Выбрать пакет';
export const INSTANCE_PLUGINS_EMPTY_READONLY_MESSAGE =
  'В установке нет доступных пакетов. Шаг «Выбрать пакет» закрыт без права plugin.catalog.read и допуска к версиям.';
export const INSTANCE_PLUGINS_MISSING_LINK_MESSAGE =
  'Запрошенный пакет недоступен в выбранной установке.';
export const INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE =
  'Ответ сервера относится к другой установке. Прежний перечень закрыт; выберите установку заново.';

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;

export function readInstallationId(source: object | undefined): string {
  if (!source) return '';
  const rec = source as Record<string, unknown>;
  for (const key of ['installationId', 'installId']) {
    const raw = rec[key];
    if (typeof raw === 'string') {
      const trimmed = raw.trim();
      if (trimmed && SAFE_ID_RE.test(trimmed)) return trimmed;
    }
  }
  return '';
}

export function readInstanceAdminRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {readonly section: string; readonly pkgId: string; readonly instId: string} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawPkg = (params.get('pkg') ?? '').trim();
  const rawInst = (params.get('inst') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    pkgId: SAFE_ID_RE.test(rawPkg) ? rawPkg : '',
    instId: SAFE_ID_RE.test(rawInst) ? rawInst : '',
  };
}

export function writeInstanceAdminRoute(
  next: {readonly section?: string; readonly pkgId?: string; readonly instId?: string},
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
  if ('pkgId' in next) {
    const val = next.pkgId && SAFE_ID_RE.test(next.pkgId) ? next.pkgId : '';
    const prev = url.searchParams.get('pkg') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('pkg', val);
      else url.searchParams.delete('pkg');
      changed = true;
    }
  }
  if ('instId' in next) {
    const val = next.instId && SAFE_ID_RE.test(next.instId) ? next.instId : '';
    const prev = url.searchParams.get('inst') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('inst', val);
      else url.searchParams.delete('inst');
      changed = true;
    }
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState(
        {
          afInstanceSection: next.section ?? '',
          afInstancePkg: next.pkgId ?? '',
          afInstanceId: next.instId ?? '',
        },
        '',
        target,
      );
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}

export function mergeInstancePlugins(
  existing: readonly InstancePluginItem[],
  incoming: readonly InstancePluginItem[],
): InstancePluginItem[] {
  const byKey = new Map<string, InstancePluginItem>();
  for (const item of existing) {
    byKey.set(`${item.installationId}::${item.moduleId}@${item.version}`, item);
  }
  for (const item of incoming) {
    byKey.set(`${item.installationId}::${item.moduleId}@${item.version}`, item);
  }
  return [...byKey.values()];
}

export function summarizeCompatibility(item: InstancePluginItem): {
  readonly compatible: boolean;
  readonly incompatibleCount: number;
} {
  const incompatibleCount = item.affectedCompanies.filter(c => !c.compatible).length;
  return {
    compatible: incompatibleCount === 0 && item.compatible,
    incompatibleCount,
  };
}

export function isInstancePluginCheckAllowed(
  item: InstancePluginItem | null | undefined,
  canReadCatalog: boolean,
  canReadVersions: boolean,
): boolean {
  if (!item || !canReadCatalog || !canReadVersions) return false;
  return item.sourceConfirmed;
}

export function parseInstancePluginRecord(
  raw: unknown,
  expectedInstallationId: string,
): InstancePluginItem | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  const moduleId = typeof r['moduleId'] === 'string' ? r['moduleId'].trim() : '';
  const installationId = typeof r['installationId'] === 'string' ? r['installationId'].trim() : '';
  if (!moduleId || !SAFE_ID_RE.test(moduleId)) return null;
  if (!installationId || !SAFE_ID_RE.test(installationId)) return null;
  if (expectedInstallationId && installationId !== expectedInstallationId) return null;
  const version = typeof r['version'] === 'string' && r['version'].trim() ? r['version'].trim() : 'v0';
  const generation = typeof r['generation'] === 'number' && Number.isSafeInteger(r['generation'])
    ? r['generation']
    : 0;
  const title = typeof r['title'] === 'string' && r['title'].trim() ? r['title'].trim() : moduleId;
  const sourceConfirmed = r['sourceConfirmed'] === true;
  const unavailableReason = typeof r['unavailableReason'] === 'string' ? r['unavailableReason'] : '';
  const dependencies: InstancePluginDependency[] = [];
  if (Array.isArray(r['dependencies'])) {
    for (const d of r['dependencies']) {
      if (!d || typeof d !== 'object' || Array.isArray(d)) continue;
      const dr = d as Record<string, unknown>;
      const dependencyId = typeof dr['dependencyId'] === 'string' ? dr['dependencyId'].trim() : '';
      const requiredVersion = typeof dr['requiredVersion'] === 'string' ? dr['requiredVersion'].trim() : '';
      if (!dependencyId || !requiredVersion) continue;
      const depTitle = typeof dr['title'] === 'string' && dr['title'].trim() ? dr['title'].trim() : undefined;
      dependencies.push({
        dependencyId,
        requiredVersion,
        ...(depTitle ? {title: depTitle} : {}),
      });
    }
  }
  const affectedCompanies: InstanceCompanyDependencyState[] = [];
  if (Array.isArray(r['affectedCompanies'])) {
    for (const c of r['affectedCompanies']) {
      if (!c || typeof c !== 'object' || Array.isArray(c)) continue;
      const cr = c as Record<string, unknown>;
      const orgId = typeof cr['orgId'] === 'string' ? cr['orgId'].trim() : '';
      if (!orgId) continue;
      const orgTitle = typeof cr['orgTitle'] === 'string' && cr['orgTitle'].trim() ? cr['orgTitle'].trim() : orgId;
      const availableVersion = typeof cr['availableVersion'] === 'string'
        ? cr['availableVersion']
        : null;
      const compatible = cr['compatible'] === true;
      const reason = typeof cr['reason'] === 'string' && cr['reason'].trim() ? cr['reason'].trim() : undefined;
      affectedCompanies.push({
        orgId,
        orgTitle,
        availableVersion,
        compatible,
        ...(reason ? {reason} : {}),
      });
    }
  }
  const base: InstancePluginItem = {
    moduleId,
    version,
    generation,
    title,
    installationId,
    sourceConfirmed,
    unavailableReason,
    dependencies,
    affectedCompanies,
    compatible: r['compatible'] === true,
    incompatibleCount: 0,
  };
  const summary = summarizeCompatibility(base);
  return {
    ...base,
    compatible: summary.compatible,
    incompatibleCount: summary.incompatibleCount,
  };
}

export const InstanceAdminPluginsPanel = defineComponent({
  name: 'InstanceAdminPluginsPanel',
  props: {
    status: {type: String as PropType<InstancePluginsStatus>, required: true},
    installationId: {type: String, default: ''},
    items: {type: Array as PropType<readonly InstancePluginItem[]>, required: true},
    selected: {type: Object as PropType<InstancePluginItem | null>, default: null},
    canReadCatalog: {type: Boolean, required: true},
    canReadVersions: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    focusTarget: {type: String, default: ''},
    onCheckCompatibility: {type: Function as PropType<(moduleId: string) => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onChoosePackage: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const listRoot = ref<HTMLElement | null>(null);

    watch(
      () => props.focusTarget,
      async (target) => {
        if (!target) return;
        await nextTick();
        if (target === '__load_more__') {
          const moreBtn = listRoot.value?.querySelector<HTMLElement>('[data-af-instance-plugins-load-more]');
          (moreBtn ?? headingEl.value)?.focus();
          return;
        }
        if (target === '__reload__') {
          const reloadBtn = listRoot.value?.querySelector<HTMLElement>('[data-af-instance-plugins-reload]');
          (reloadBtn ?? headingEl.value)?.focus();
          return;
        }
        if (target === '__heading__') {
          headingEl.value?.focus();
          return;
        }
        const btn = listRoot.value?.querySelector<HTMLElement>(
          `[data-af-instance-plugin-check-btn="${CSS.escape(target)}"]`,
        );
        (btn ?? headingEl.value)?.focus();
      },
    );

    return () => {
      const safeRef = safeOpaqueRef(props.supportRef);
      const canReadBoth = props.canReadCatalog && props.canReadVersions;
      const primaryTarget = props.selected ?? props.items[0] ?? null;
      const canTriggerPrimary =
        canReadBoth &&
        props.status !== 'unconfigured' &&
        props.status !== 'loading' &&
        props.status !== 'forbidden' &&
        isInstancePluginCheckAllowed(primaryTarget, props.canReadCatalog, props.canReadVersions);

      const children = [
        h('div', {class: 'owner-section-head'}, [
          h('h2', {ref: headingEl, tabindex: '-1', 'data-af-instance-plugins-heading': ''}, 'Пакеты установки'),
          h('p', {class: 'owner-source', 'data-af-instance-plugins-source': ''}, 'Применённые версии по установке'),
          props.installationId && props.status !== 'forbidden'
            ? h('p', {'data-af-instance-plugins-scope': ''}, `Установка: ${props.installationId}`)
            : null,
          h('p', {'data-af-instance-plugins-readonly-guard': ''}, INSTANCE_PLUGINS_READONLY_GUARD_NOTE),
          h('div', {class: 'af-error-actions'}, [
            h(
              'button',
              {
                type: 'button',
                'data-af-instance-plugin-compat': INSTANCE_PLUGINS_ACTION_ID,
                disabled: !canTriggerPrimary,
                onClick: () => {
                  const target = props.selected?.moduleId ?? props.items[0]?.moduleId ?? '';
                  if (target) props.onCheckCompatibility(target);
                  else props.onReload();
                },
              },
              'Проверить совместимость',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-instance-plugins-reload': '',
                disabled: props.status === 'loading' || props.status === 'unconfigured',
                onClick: () => props.onReload(),
              },
              'Перечитать зависимости',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-instance-plugins-help': '',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice && props.status !== 'forbidden') {
        children.push(
          h('div', {role: 'status', 'data-af-instance-plugins-notice': '', class: 'af-status-bar'}, [
            h('p', props.notice),
            props.status !== 'error' && safeRef
              ? h('p', {'data-af-instance-plugins-support-ref': ''}, `Код обращения: ${safeRef}`)
              : null,
          ]),
        );
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-instance-plugins-unconfigured': '', class: 'af-status-bar'}, [
            h('p', INSTANCE_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE),
          ]),
        );
      } else if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-instance-plugins-forbidden': '', class: 'af-error-banner'}, [
            h('p', props.error || INSTANCE_PLUGINS_FORBIDDEN_MESSAGE),
            safeRef ? h('p', {'data-af-instance-plugins-support-ref': ''}, `Код обращения: ${safeRef}`) : null,
          ]),
        );
      } else if (props.status === 'loading') {
        children.push(
          h('p', {role: 'status', 'data-af-instance-plugins-loading': ''}, 'Загрузка пакетов установки…'),
        );
      }

      if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-instance-plugins-error': '', class: 'af-error-banner'}, [
            h('p', props.error || 'Не удалось загрузить зависимости пакетов установки.'),
            safeRef ? h('p', {'data-af-instance-plugins-support-ref': ''}, `Код обращения: ${safeRef}`) : null,
            h('div', {class: 'af-error-actions'}, [
              h(
                'button',
                {type: 'button', 'data-af-instance-plugins-retry': '', onClick: () => props.onReload()},
                'Выбрать установку и перечитать',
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
              {class: 'owner-cards', 'data-af-instance-plugins-list': ''},
              props.items.map(item => {
                const summary = summarizeCompatibility(item);
                const checkAllowed = isInstancePluginCheckAllowed(
                  item,
                  props.canReadCatalog,
                  props.canReadVersions,
                );
                const depSummary = item.dependencies.length
                  ? item.dependencies.map(d => `${d.title || d.dependencyId} ${d.requiredVersion}`).join(', ')
                  : 'нет';
                return h(
                  'article',
                  {
                    key: `${item.installationId}::${item.moduleId}@${item.version}`,
                    'data-af-instance-plugin-row': item.moduleId,
                    'data-af-instance-plugin-version': item.version,
                    'data-af-instance-plugin-inst': item.installationId,
                    'data-af-instance-plugin-compatible': summary.compatible ? 'true' : 'false',
                    'data-af-instance-plugin-incompatible-count': String(summary.incompatibleCount),
                  },
                  [
                    h('h3', `${item.title} (${item.version})`),
                    h(
                      'p',
                      {'data-af-instance-plugin-deps': item.moduleId},
                      `Зависимости: ${depSummary}`,
                    ),
                    h(
                      'p',
                      {'data-af-instance-plugin-compat': item.moduleId},
                      summary.compatible
                        ? 'Совместимость: совместим'
                        : `Несовместимости: ${summary.incompatibleCount}`,
                    ),
                    item.unavailableReason
                      ? h('p', {role: 'status', 'data-af-instance-plugin-reason': item.moduleId}, item.unavailableReason)
                      : null,
                    h('div', {class: 'af-error-actions'}, [
                      h(
                        'button',
                        {
                          type: 'button',
                          'data-af-instance-plugin-check-btn': item.moduleId,
                          disabled: !checkAllowed,
                          onClick: () => props.onCheckCompatibility(item.moduleId),
                        },
                        'Проверить совместимость',
                      ),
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
                    'data-af-instance-plugins-load-more': '',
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
            h('div', {role: 'status', 'data-af-instance-plugins-empty': '', class: 'af-status-bar'}, [
              canReadBoth
                ? h(
                  'button',
                  {type: 'button', 'data-af-instance-plugins-choose': '', onClick: () => props.onChoosePackage()},
                  INSTANCE_PLUGINS_EMPTY_ACTION_LABEL,
                )
                : h('p', INSTANCE_PLUGINS_EMPTY_READONLY_MESSAGE),
            ]),
          );
        }
      }

      if (props.selected && props.status !== 'forbidden' && props.status !== 'unconfigured') {
        const sel = props.selected;
        const summary = summarizeCompatibility(sel);
        const depSummary = sel.dependencies.length
          ? sel.dependencies.map(d => `${d.title || d.dependencyId} ${d.requiredVersion}`).join(', ')
          : 'нет';
        children.push(
          h(
            'section',
            {
              role: 'region',
              'aria-label': `Совместимость пакета ${sel.title}`,
              'data-af-instance-plugin-detail': sel.moduleId,
              'data-af-instance-plugin-detail-inst': sel.installationId,
              'data-af-instance-plugin-detail-incompat-count': String(summary.incompatibleCount),
              class: 'af-status-bar',
            },
            [
              h('h3', `Совместимость: ${sel.title} (${sel.version})`),
              h('p', {'data-af-instance-plugin-detail-deps': ''}, `Требуемые зависимости: ${depSummary}`),
              h(
                'p',
                {'data-af-instance-plugin-detail-summary': ''},
                summary.compatible
                  ? `Доступный периметр: ${sel.affectedCompanies.length}. Несовместимостей: 0.`
                  : `Доступный периметр: ${sel.affectedCompanies.length}. Несовместимостей: ${summary.incompatibleCount}.`,
              ),
              sel.affectedCompanies.length > 0
                ? h(
                  'ul',
                  {'data-af-instance-plugin-companies': ''},
                  sel.affectedCompanies.map(c =>
                    h(
                      'li',
                      {
                        key: c.orgId,
                        'data-af-instance-plugin-company': c.orgId,
                        'data-af-instance-plugin-company-compat': c.compatible ? 'true' : 'false',
                      },
                      `${c.orgTitle}: ${c.availableVersion ?? 'недоступно'} — ${c.compatible ? 'совместимо' : 'несовместимо'}${c.reason ? ` (${c.reason})` : ''}`,
                    ),
                  ),
                )
                : h('p', {'data-af-instance-plugin-companies-empty': ''}, 'Нет доступных компаний в периметре.'),
              h('div', {class: 'af-error-actions'}, [
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-instance-plugin-detail-recheck': sel.moduleId,
                    disabled: !isInstancePluginCheckAllowed(sel, props.canReadCatalog, props.canReadVersions),
                    onClick: () => props.onCheckCompatibility(sel.moduleId),
                  },
                  'Повторить проверку',
                ),
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-instance-plugin-detail-close': '',
                    onClick: () => props.onCloseDetail(),
                  },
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
          'data-af-screen-id': INSTANCE_PLUGINS_SCREEN_ID,
        },
        children,
      );
    };
  },
});
