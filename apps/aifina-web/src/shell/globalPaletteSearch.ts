import {defineComponent, h, nextTick, ref, watch} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const SEARCH_SCHEMA_V1 = 'aifina.search/v1';

/**
 * Canonical direction scope matching `canonical_direction_scope` in `aifina-studio`.
 */
export function canonicalDirectionScope(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return '';
  if (trimmed === '*') return '*';
  const dirs = new Set<string>();
  for (const part of trimmed.split(',')) {
    const p = part.trim();
    if (p) dirs.add(p);
  }
  return Array.from(dirs).sort().join(',');
}

export type SearchScopeCheckResult = 'ok' | 'missing' | 'mismatch';

export function checkSearchScope(
  scope: GlobalPaletteScope | null,
  expected: {
    orgId: string;
    role: string;
    permissionsVersion: string;
    directionScope?: string;
  },
): SearchScopeCheckResult {
  if (!scope) return 'missing';
  if (expected.orgId && scope.orgId !== expected.orgId) return 'mismatch';
  if (expected.role && scope.role !== expected.role) return 'mismatch';
  if (expected.permissionsVersion && scope.permissionsVersion !== expected.permissionsVersion) {
    return 'mismatch';
  }
  const expectedDir = canonicalDirectionScope(expected.directionScope ?? '');
  if (expectedDir && canonicalDirectionScope(scope.directionScope) !== expectedDir) {
    return 'mismatch';
  }
  return 'ok';
}

export type SearchItemKind = 'document' | 'command';

export type GlobalPaletteRequest = {
  readonly schemaVersion: typeof SEARCH_SCHEMA_V1;
  readonly query: string;
  readonly limit?: number;
  readonly cursor?: string;
  readonly kinds?: readonly SearchItemKind[];
};

export type GlobalPaletteItem = {
  readonly kind: SearchItemKind;
  readonly key: string;
  readonly label: string;
  readonly version: number;
  readonly role: string;
  readonly routeKey: string;
  readonly screenId?: string;
  readonly actionId?: string;
  readonly moduleId?: string;
  readonly moduleVersion?: number;
  readonly orgId?: string;
  readonly directionScope?: string;
};

export type GlobalPaletteScope = {
  readonly orgId: string;
  readonly role: string;
  readonly permissionsVersion: string;
  readonly directionScope: string;
  readonly snapshotEpoch: number;
};

export type GlobalPaletteStatus =
  | 'idle'
  | 'loading'
  | 'ok'
  | 'empty'
  | 'incomplete'
  | 'legacy_limited'
  | 'cursor_mismatch'
  | 'forbidden'
  | 'error';

export type GlobalPalettePage = {
  readonly schemaVersion: string;
  readonly status: 'ok' | 'empty' | 'incomplete' | 'forbidden' | 'legacy_limited';
  readonly items: readonly GlobalPaletteItem[];
  readonly nextCursor: string | null;
  readonly scope: GlobalPaletteScope | null;
};

function isRecord(raw: unknown): raw is Record<string, unknown> {
  return typeof raw === 'object' && raw !== null && !Array.isArray(raw);
}

function readStr(rec: Record<string, unknown>, key: string): string {
  const v = rec[key];
  return typeof v === 'string' ? v : '';
}

function readInt(rec: Record<string, unknown>, key: string): number {
  const v = rec[key];
  return typeof v === 'number' && Number.isSafeInteger(v) ? v : 0;
}

function parseItemV1(raw: unknown): GlobalPaletteItem | null {
  if (!isRecord(raw)) return null;
  const kindRaw = readStr(raw, 'kind');
  if (kindRaw !== 'document' && kindRaw !== 'command') return null;
  const key = readStr(raw, 'key').trim();
  const label = readStr(raw, 'label').trim();
  const role = readStr(raw, 'role').trim();
  const routeKey = readStr(raw, 'routeKey').trim();
  if (!key || !label || !role || !routeKey) return null;
  const screenId = readStr(raw, 'screenId').trim();
  const actionId = readStr(raw, 'actionId').trim();
  const moduleId = readStr(raw, 'moduleId').trim();
  const moduleVersionRaw = raw['moduleVersion'];
  const moduleVersion =
    typeof moduleVersionRaw === 'number' && Number.isSafeInteger(moduleVersionRaw)
      ? moduleVersionRaw
      : undefined;
  const orgId = readStr(raw, 'orgId').trim();
  const directionScope = canonicalDirectionScope(readStr(raw, 'directionScope'));
  return {
    kind: kindRaw,
    key,
    label,
    version: readInt(raw, 'version'),
    role,
    routeKey,
    ...(screenId ? {screenId} : {}),
    ...(actionId ? {actionId} : {}),
    ...(moduleId ? {moduleId} : {}),
    ...(moduleVersion !== undefined ? {moduleVersion} : {}),
    ...(orgId ? {orgId} : {}),
    ...(directionScope ? {directionScope} : {}),
  };
}

/**
 * Parse a `aifina.search/v1` response or fall back explicitly to legacy `{ items: [{ id, label }] }`.
 * Hidden counters (such as `totalCount`) are intentionally discarded.
 */
export function parseSearchV1Response(raw: unknown, fallbackRole = ''): GlobalPalettePage {
  if (!isRecord(raw)) {
    return {
      schemaVersion: 'legacy',
      status: 'legacy_limited',
      items: [],
      nextCursor: null,
      scope: null,
    };
  }
  if (raw['schemaVersion'] === SEARCH_SCHEMA_V1) {
    const rawItems = Array.isArray(raw['items']) ? raw['items'] : [];
    const items: GlobalPaletteItem[] = [];
    for (const entry of rawItems) {
      const parsed = parseItemV1(entry);
      if (parsed) items.push(parsed);
    }
    const rawStatus = readStr(raw, 'status');
    const status: GlobalPalettePage['status'] =
      rawStatus === 'ok' ||
      rawStatus === 'empty' ||
      rawStatus === 'incomplete' ||
      rawStatus === 'forbidden'
        ? rawStatus
        : items.length > 0
          ? 'ok'
          : 'empty';
    const rawCursor = raw['nextCursor'];
    const nextCursor = typeof rawCursor === 'string' && rawCursor.trim() ? rawCursor.trim() : null;
    const rawScope = raw['scope'];
    const scope: GlobalPaletteScope | null = isRecord(rawScope)
      ? {
          orgId: readStr(rawScope, 'orgId'),
          role: readStr(rawScope, 'role'),
          permissionsVersion: readStr(rawScope, 'permissionsVersion'),
          directionScope: readStr(rawScope, 'directionScope'),
          snapshotEpoch: readInt(rawScope, 'snapshotEpoch'),
        }
      : null;
    return {
      schemaVersion: SEARCH_SCHEMA_V1,
      status: status === 'ok' && items.length === 0 ? 'empty' : status,
      items: status === 'forbidden' ? [] : items,
      nextCursor: status === 'forbidden' ? null : nextCursor,
      scope,
    };
  }

  // Legacy `{ items: [{ id, label }] }` response: mark explicitly as limited to chief drafts.
  const rawItems = Array.isArray(raw['items']) ? raw['items'] : [];
  const items: GlobalPaletteItem[] = [];
  for (const entry of rawItems) {
    if (!isRecord(entry)) continue;
    const id = readStr(entry, 'id').trim();
    const label = readStr(entry, 'label').trim();
    if (!id || !label) continue;
    items.push({
      kind: 'document',
      key: id,
      label,
      version: 0,
      role: fallbackRole || 'chief_accountant',
      routeKey: 'primary_docs',
    });
  }
  return {
    schemaVersion: 'legacy',
    status: 'legacy_limited',
    items,
    nextCursor: null,
    scope: null,
  };
}

export function mergePaletteItems(
  existing: readonly GlobalPaletteItem[],
  incoming: readonly GlobalPaletteItem[],
): GlobalPaletteItem[] {
  const seen = new Set<string>();
  const out: GlobalPaletteItem[] = [];
  for (const item of [...existing, ...incoming]) {
    const id = `${item.kind}:${item.key}`;
    if (seen.has(id)) continue;
    seen.add(id);
    out.push(item);
  }
  return out;
}

export function isSearchTargetAllowed(
  item: GlobalPaletteItem,
  ctx: {
    activeOrg: string;
    activeRole: string;
    allowedRoles: readonly string[];
    allowedSections: readonly string[];
    activeDirectionScope?: string;
    isModuleActive?: (moduleId: string, expectedVersion?: number) => boolean;
  },
): boolean {
  if (ctx.activeOrg && item.orgId && item.orgId !== ctx.activeOrg) return false;
  const expectedDir = canonicalDirectionScope(ctx.activeDirectionScope ?? '');
  if (expectedDir && item.directionScope && canonicalDirectionScope(item.directionScope) !== expectedDir) {
    return false;
  }
  if (!ctx.allowedRoles.includes(item.role)) return false;
  if (item.role === ctx.activeRole && ctx.allowedSections.length > 0 && !ctx.allowedSections.includes(item.routeKey)) {
    return false;
  }
  if (item.kind === 'command' && (!item.screenId || !item.actionId)) return false;
  if (item.moduleId && ctx.isModuleActive && !ctx.isModuleActive(item.moduleId, item.moduleVersion)) {
    return false;
  }
  return true;
}

export function paletteKindLabel(kind: SearchItemKind): string {
  return kind === 'command' ? 'Команда' : 'Документ';
}

export const GlobalPalettePanel = defineComponent({
  name: 'GlobalPalettePanel',
  props: {
    query: {type: String, required: true},
    items: {type: Array as () => readonly GlobalPaletteItem[], required: true},
    status: {type: String as () => GlobalPaletteStatus, required: true},
    nextCursor: {type: String as () => string | null, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    selectedKey: {type: String, default: ''},
    focusTargetKey: {type: String, default: ''},
    onQueryChange: {type: Function as unknown as () => (q: string) => void, required: true},
    onSearch: {type: Function as unknown as () => (q?: string) => void, required: true},
    onLoadMore: {type: Function as unknown as () => () => void, required: true},
    onSelect: {type: Function as unknown as () => (item: GlobalPaletteItem) => void, required: true},
    onRestart: {type: Function as unknown as () => () => void, required: true},
    onClose: {type: Function as unknown as () => () => void, required: true},
    onOpenHelp: {type: Function as unknown as () => () => void, required: true},
  },
  setup(props) {
    const inputRef = ref<HTMLInputElement>();
    const rowRefs = new Map<string, HTMLButtonElement>();

    const focusRequestedTarget = () => {
      void nextTick(() => {
        if (props.focusTargetKey) {
          const btn = rowRefs.get(props.focusTargetKey);
          if (btn && btn.isConnected) {
            btn.focus();
            return;
          }
        }
        inputRef.value?.focus();
      });
    };

    watch(() => props.focusTargetKey, () => {
      focusRequestedTarget();
    }, {immediate: true});

    return () => {
      const safeSupport = safeOpaqueRef(props.supportRef);
      return h(
        'section',
        {
          class: 'af-global-palette',
          role: 'dialog',
          'aria-label': 'Поиск разделов, документов и команд',
          'data-af-global-search-panel': 'true',
          onKeydown: (e: KeyboardEvent) => {
            if (e.code === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              props.onClose();
            }
          },
        },
        [
          h('div', {class: 'af-global-palette-head'}, [
            h('h2', 'Найти раздел, документ или команду'),
            h('button', {
              type: 'button',
              'data-af-global-search-close': 'true',
              onClick: () => props.onClose(),
            }, 'Закрыть поиск'),
          ]),
          h(
            'form',
            {
              class: 'af-global-palette-form',
              role: 'search',
              onSubmit: (e: Event) => {
                e.preventDefault();
                props.onSearch(inputRef.value?.value ?? props.query);
              },
            },
            [
              h('input', {
                ref: inputRef,
                type: 'search',
                value: props.query,
                'data-af-global-search-input': 'true',
                'aria-label': 'Найти раздел, документ или команду',
                placeholder: 'Номер, название, контрагент или «оборотка»',
                onInput: (e: Event) => {
                  props.onQueryChange((e.target as HTMLInputElement).value);
                },
              }),
              // Keep submit button enabled while loading so users can supersede a delayed query.
              h('button', {type: 'submit', 'data-af-global-search-submit': 'true'}, 'Найти'),
            ],
          ),
          props.status === 'loading'
            ? h('p', {role: 'status', 'data-af-global-search-loading': 'true'}, 'Поиск…')
            : null,
          props.status === 'legacy_limited'
            ? h(
                'p',
                {role: 'status', 'data-af-global-search-legacy': 'true'},
                'Старый сервер: доступны только черновики главбуха; команды и продолжение недоступны.',
              )
            : null,
          props.status === 'incomplete'
            ? h(
                'p',
                {role: 'status', 'data-af-global-search-incomplete': 'true'},
                'Чтение не завершено — показаны не все совпадения. Повторите запрос.',
              )
            : null,
          props.status === 'cursor_mismatch'
            ? h('div', {role: 'alert', 'data-af-global-search-cursor-mismatch': 'true'}, [
                h('span', props.error || 'Продолжение устарело для текущей области. Начните поиск заново.'),
                h('button', {
                  type: 'button',
                  'data-af-global-search-restart': 'true',
                  onClick: () => props.onRestart(),
                }, 'Начать заново'),
              ])
            : null,
          props.status === 'forbidden'
            ? h('div', {role: 'alert', 'data-af-global-search-forbidden': 'true'}, [
                h('span', props.error || 'Поиск недоступен для текущей роли или срока назначения.'),
                h('button', {type: 'button', onClick: () => props.onOpenHelp()}, 'Локальная помощь'),
              ])
            : null,
          props.status === 'error'
            ? h('div', {role: 'alert', 'data-af-global-search-error': 'true'}, [
                h('span', [
                  props.error || 'Не удалось выполнить поиск.',
                  safeSupport ? ` · Код обращения: ${safeSupport}` : '',
                ]),
                h('button', {type: 'button', onClick: () => props.onOpenHelp()}, 'Локальная помощь'),
              ])
            : null,
          props.status === 'empty'
            ? h('p', {role: 'status', 'data-af-global-search-empty': 'true'}, 'Ничего не найдено в текущей области.')
            : null,
          props.items.length > 0
            ? h(
                'ul',
                {class: 'af-global-palette-list', 'data-af-global-search-results': 'true'},
                props.items.map(item => {
                  const rowId = `${item.kind}:${item.key}`;
                  const selected = props.selectedKey === item.key || props.selectedKey === rowId;
                  return h('li', {key: rowId}, [
                    h(
                      'button',
                      {
                        ref: (el: unknown) => {
                          if (el instanceof HTMLButtonElement) rowRefs.set(item.key, el);
                          else rowRefs.delete(item.key);
                        },
                        type: 'button',
                        'data-af-global-search-row': item.key,
                        'data-af-global-search-kind': item.kind,
                        'aria-pressed': selected ? 'true' : 'false',
                        onClick: () => props.onSelect(item),
                      },
                      [
                        h('span', {class: 'af-global-palette-kind'}, paletteKindLabel(item.kind)),
                        ' · ',
                        h('span', item.label),
                        item.kind === 'command' ? ' (Открыть)' : '',
                      ],
                    ),
                  ]);
                }),
              )
            : null,
          props.nextCursor && props.status !== 'cursor_mismatch' && props.status !== 'forbidden'
            ? h('button', {
                type: 'button',
                'data-af-global-search-more': 'true',
                onClick: () => props.onLoadMore(),
              }, 'Показать ещё')
            : null,
        ],
      );
    };
  },
});
