import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export type OrgStudioSandboxMode = 'ACTIVE' | 'READ_ONLY' | 'REVOKED';

export type OrgStudioSandboxItem = {
  readonly projectId: string;
  readonly title: string;
  readonly version: string;
  readonly sandboxOrgId: string;
  readonly isSandbox: boolean;
  readonly mode: OrgStudioSandboxMode;
  readonly published: boolean;
  readonly unavailableReason: string;
  readonly orgId: string;
  readonly sourceConfirmed: boolean;
};

export type OrgStudioListRequest = {
  readonly orgId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type OrgStudioListResponse = {
  readonly orgId: string;
  readonly permissionsVersion?: string;
  readonly canReadStudio: boolean;
  readonly canEditSandbox: boolean;
  readonly canPublishProd: boolean;
  readonly canChooseSample: boolean;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly items: readonly OrgStudioSandboxItem[];
};

export type OrgStudioOpenResult = {
  readonly orgId: string;
  readonly permissionsVersion?: string;
  readonly sandbox: OrgStudioSandboxItem;
  readonly sampleFallbackAllowed?: boolean;
};

export type OrgStudioStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export const ORG_STUDIO_SCREEN_ID = 'aifina.org_admin.studio';
export const ORG_STUDIO_OPEN_ACTION_ID = 'open_sandbox';
export const ORG_STUDIO_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник песочниц компании не подключён. Действие «Открыть песочницу» закрыто до подтверждения источника.';
export const ORG_STUDIO_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра песочниц и опубликованных решений (требуется studio.package.read).';
export const ORG_STUDIO_REVOKED_MESSAGE =
  'Доступ к песочнице отозван. Закрытые данные убраны; переход в рабочую базу, публикация и копирование документов не выполнены.';
export const ORG_STUDIO_PROD_REFUSED_MESSAGE =
  'Ссылка указывает на рабочую компанию вместо изолированной песочницы. Открытие запрещено; возврат в список проектов.';
export const ORG_STUDIO_GUARD_NOTE =
  'Правка и публикация требуют отдельных прав studio.package.edit_sandbox и studio.package.publish_prod. Открытие песочницы не переводит в рабочую базу, не публикует и не копирует документы.';
export const ORG_STUDIO_EMPTY_READONLY_MESSAGE =
  'Нет доступных песочниц. Шаг «Выбрать образец» закрыт без права доступа.';

const SAFE_PROJECT_ID_RE = /^[A-Za-z0-9._-]{1,80}$/;

export function readOrgStudioRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {readonly sandboxId: string} {
  const params = new URLSearchParams(search);
  const raw = (params.get('sandbox') ?? '').trim();
  return {sandboxId: SAFE_PROJECT_ID_RE.test(raw) ? raw : ''};
}

export function writeOrgStudioRoute(
  next: {readonly sandboxId?: string},
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined' || !('sandboxId' in next)) return;
  const url = new URL(window.location.href);
  const val = next.sandboxId && SAFE_PROJECT_ID_RE.test(next.sandboxId) ? next.sandboxId : '';
  const prev = url.searchParams.get('sandbox') ?? '';
  if (val === prev) return;
  if (val) url.searchParams.set('sandbox', val);
  else url.searchParams.delete('sandbox');
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState({afSandbox: val}, '', target);
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export function mergeOrgSandboxes(
  existing: readonly OrgStudioSandboxItem[],
  incoming: readonly OrgStudioSandboxItem[],
): OrgStudioSandboxItem[] {
  const byKey = new Map<string, OrgStudioSandboxItem>();
  for (const item of existing) byKey.set(`${item.projectId}@${item.version}`, item);
  for (const item of incoming) byKey.set(`${item.projectId}@${item.version}`, item);
  return [...byKey.values()];
}

export function isIsolatedSandboxTarget(
  item: OrgStudioSandboxItem | null | undefined,
  workingOrgId: string,
): boolean {
  if (!item) return false;
  if (!item.sourceConfirmed || !item.isSandbox || item.mode !== 'ACTIVE' || item.unavailableReason) {
    return false;
  }
  const sb = item.sandboxOrgId.trim();
  if (!sb) return false;
  if (workingOrgId && sb === workingOrgId) return false;
  if (item.orgId && sb === item.orgId) return false;
  return true;
}

export function parseOrgStudioSandbox(
  raw: unknown,
  fallbackOrgId: string,
): OrgStudioSandboxItem | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  const projectId = typeof r['projectId'] === 'string' && SAFE_PROJECT_ID_RE.test(r['projectId'].trim())
    ? r['projectId'].trim()
    : '';
  if (!projectId) return null;
  const sandboxOrgId = typeof r['sandboxOrgId'] === 'string' ? r['sandboxOrgId'].trim() : '';
  const version = typeof r['version'] === 'string' && r['version'].trim() ? r['version'].trim() : 'v1';
  const title = typeof r['title'] === 'string' && r['title'].trim() ? r['title'].trim() : projectId;
  const rawMode = typeof r['mode'] === 'string' ? r['mode'].trim().toUpperCase() : 'READ_ONLY';
  const mode: OrgStudioSandboxMode = rawMode === 'ACTIVE' ? 'ACTIVE' : rawMode === 'REVOKED' ? 'REVOKED' : 'READ_ONLY';
  const orgId = typeof r['orgId'] === 'string' && r['orgId'].trim() ? r['orgId'].trim() : fallbackOrgId;
  return {
    projectId,
    title,
    version,
    sandboxOrgId,
    isSandbox: r['isSandbox'] === true,
    mode,
    published: r['published'] === true,
    unavailableReason: typeof r['unavailableReason'] === 'string' ? r['unavailableReason'].trim() : '',
    orgId,
    sourceConfirmed: r['sourceConfirmed'] !== false,
  };
}

export const OrgAdminStudioPanel = defineComponent({
  name: 'OrgAdminStudioPanel',
  props: {
    status: {type: String as PropType<OrgStudioStatus>, required: true},
    items: {type: Array as PropType<readonly OrgStudioSandboxItem[]>, required: true},
    opened: {type: Object as PropType<OrgStudioSandboxItem | null>, default: null},
    workingOrgId: {type: String, required: true},
    canReadStudio: {type: Boolean, required: true},
    canEditSandbox: {type: Boolean, required: true},
    canPublishProd: {type: Boolean, required: true},
    canChooseSample: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    focusProjectId: {type: String, default: ''},
    onOpen: {type: Function as PropType<(projectId: string) => void>, required: true},
    onChooseSample: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseOpened: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const listRoot = ref<HTMLElement | null>(null);

    watch(
      () => props.focusProjectId,
      async (projectId) => {
        if (!projectId) return;
        await nextTick();
        const btn = listRoot.value?.querySelector<HTMLElement>(
          `[data-af-studio-open-btn="${CSS.escape(projectId)}"]`,
        );
        (btn ?? headingEl.value)?.focus();
      },
    );

    return () => {
      const safeRef = safeOpaqueRef(props.supportRef);
      const children = [
        h('div', {class: 'owner-section-head'}, [
          h('h2', {ref: headingEl, tabindex: '-1', 'data-af-studio-heading': ''}, 'Разработка'),
          h('p', {class: 'owner-source', 'data-af-studio-source': ''}, 'Песочницы и опубликованные решения'),
          h('p', {'data-af-studio-guard-note': ''}, ORG_STUDIO_GUARD_NOTE),
          h('div', {class: 'af-error-actions'}, [
            h(
              'button',
              {
                type: 'button',
                'data-af-studio-open': ORG_STUDIO_OPEN_ACTION_ID,
                disabled: !props.canReadStudio || props.status === 'unconfigured' || props.status === 'loading',
                onClick: () => {
                  const target = props.opened?.projectId ?? props.items[0]?.projectId ?? '';
                  if (target) props.onOpen(target);
                  else props.onReload();
                },
              },
              'Открыть песочницу',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-studio-reload': '',
                disabled: props.status === 'loading' || props.status === 'unconfigured',
                onClick: () => props.onReload(),
              },
              'Перечитать проекты',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-studio-help': '',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(
          h('div', {role: 'status', 'data-af-studio-notice': '', class: 'af-status-bar'}, [
            h('p', props.notice),
            props.canChooseSample && props.canReadStudio && !props.opened
              ? h(
                'button',
                {type: 'button', 'data-af-studio-revoked-sample': '', onClick: () => props.onChooseSample()},
                'Выбрать образец',
              )
              : null,
          ]),
        );
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-studio-unconfigured': '', class: 'af-status-bar'}, [
            h('p', ORG_STUDIO_SOURCE_UNCONFIGURED_MESSAGE),
          ]),
        );
      } else if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-studio-forbidden': '', class: 'af-error-banner'}, [
            h('p', props.error || ORG_STUDIO_FORBIDDEN_MESSAGE),
            safeRef ? h('p', {'data-af-studio-support-ref': ''}, `Код обращения: ${safeRef}`) : null,
          ]),
        );
      } else if (props.status === 'loading') {
        children.push(h('p', {role: 'status', 'data-af-studio-loading': ''}, 'Загрузка проектов Studio…'));
      }

      if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-studio-error': '', class: 'af-error-banner'}, [
            h('p', props.error || 'Не удалось загрузить список песочниц.'),
            safeRef ? h('p', {'data-af-studio-support-ref': ''}, `Код обращения: ${safeRef}`) : null,
            h('div', {class: 'af-error-actions'}, [
              h(
                'button',
                {type: 'button', 'data-af-studio-retry': '', onClick: () => props.onReload()},
                'Перечитать проекты',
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
              {class: 'owner-cards', 'data-af-studio-list': ''},
              props.items.map(item => {
                const isolated = isIsolatedSandboxTarget(item, props.workingOrgId);
                return h(
                  'article',
                  {
                    key: `${item.projectId}@${item.version}`,
                    'data-af-studio-row': item.projectId,
                    'data-af-studio-version': item.version,
                    'data-af-studio-mode': item.mode,
                  },
                  [
                    h('h3', `${item.title} (${item.version})`),
                    h(
                      'p',
                      {'data-af-studio-env': item.projectId},
                      isolated
                        ? `Изолированная среда: ${item.sandboxOrgId}`
                        : 'Среда недоступна для открытия',
                    ),
                    h('p', {'data-af-studio-kind': item.projectId}, item.published ? 'Опубликованное решение' : 'Песочница'),
                    item.unavailableReason
                      ? h('p', {role: 'status', 'data-af-studio-reason': item.projectId}, item.unavailableReason)
                      : null,
                    h('div', {class: 'af-error-actions'}, [
                      h(
                        'button',
                        {
                          type: 'button',
                          'data-af-studio-open-btn': item.projectId,
                          disabled: !isolated,
                          onClick: () => props.onOpen(item.projectId),
                        },
                        'Открыть песочницу',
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
                    'data-af-studio-load-more': '',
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
            h('div', {role: 'status', 'data-af-studio-empty': '', class: 'af-status-bar'}, [
              props.canChooseSample && props.canReadStudio
                ? h(
                  'button',
                  {type: 'button', 'data-af-studio-choose-sample': '', onClick: () => props.onChooseSample()},
                  'Выбрать образец',
                )
                : h('p', ORG_STUDIO_EMPTY_READONLY_MESSAGE),
            ]),
          );
        }
      }

      if (props.opened && props.status !== 'forbidden' && props.status !== 'unconfigured') {
        const sb = props.opened;
        children.push(
          h(
            'section',
            {
              role: 'region',
              'aria-label': `Песочница ${sb.title}`,
              'data-af-studio-opened': sb.projectId,
              class: 'af-status-bar',
            },
            [
              h('h3', `${sb.title} (${sb.version})`),
              h('p', {'data-af-studio-opened-env': ''}, `Изолированная организация: ${sb.sandboxOrgId}`),
              h(
                'p',
                {'data-af-studio-opened-rights': ''},
                `Правка: ${props.canEditSandbox ? 'разрешена отдельно' : 'закрыта'} · Публикация: ${props.canPublishProd ? 'разрешена отдельно' : 'закрыта'}`,
              ),
              h('p', {'data-af-studio-opened-isolation': ''}, 'Переход в рабочую базу, публикация и копирование документов отключены в просмотре.'),
              h('div', {class: 'af-error-actions'}, [
                h(
                  'button',
                  {type: 'button', 'data-af-studio-close': '', onClick: () => props.onCloseOpened()},
                  'Вернуться к проектам',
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
          'data-af-admin-section': 'studio',
          'data-af-screen-id': ORG_STUDIO_SCREEN_ID,
        },
        children,
      );
    };
  },
});
