import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {isExpiredAt, parseEpochSecs, safeOpaqueRef} from './accessGuard';

export type OrgRoleDefinition = {
  readonly id: string;
  readonly key: string;
  readonly kind: string;
  readonly title: string;
  readonly persona: string;
  readonly abilityCount: number;
};

export type OrgRoleAssignmentItem = {
  readonly id: string;
  readonly userId: string;
  readonly roleId: string;
  readonly orgId: string;
  readonly validFromSecs: number;
  readonly validToSecs: number | null;
  readonly active: boolean;
  readonly scopeKind: string;
  readonly seatLabel: string;
  readonly revoked: boolean;
  readonly revokedAtSecs: number | null;
  readonly sourceConfirmed: boolean;
};

export type OrgRoleRevocationEntry = {
  readonly assignmentId: string;
  readonly userId: string;
  readonly roleId: string;
  readonly orgId: string;
  readonly revokedAtSecs: number;
  readonly validToSecs: number | null;
  readonly reason: string;
};

export type OrgRolesListRequest = {
  readonly orgId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type OrgRolesListResponse = {
  readonly scopeKind: string;
  readonly orgId: string;
  readonly permissionsVersion?: string;
  readonly serverTimeSecs?: number;
  readonly roleCount: number;
  readonly assignmentCount: number;
  readonly canGrantRole: boolean;
  readonly canCloneEdit: boolean;
  readonly financialData: false;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly roles: readonly OrgRoleDefinition[];
  readonly assignments: readonly OrgRoleAssignmentItem[];
  readonly revocations: readonly OrgRoleRevocationEntry[];
};

export type OrgRolesStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export const ORG_ROLES_SCREEN_ID = 'aifina.org_admin.roles';
export const ORG_ROLES_REVIEW_ACTION_ID = 'review_grant';
export const ORG_ROLES_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник назначений компании не подключён. Действие «Проверить доступ» закрыто до подтверждения источника.';
export const ORG_ROLES_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра назначений компании (требуется authz.role.read в активной компании).';
export const ORG_ROLES_SCOPE_MISMATCH_MESSAGE =
  'Ответ относится к другой компании или области установки и отклонён. Показаны только данные активной компании.';
export const ORG_ROLES_FINANCIAL_REFUSED_MESSAGE =
  'Финансовые данные (ОСВ) недоступны в разделе администратора организации.';
export const ORG_ROLES_NO_MUTATE_NOTE =
  'Просмотр выполняется только на чтение (authz.role.read). Выдача прав (authz.role.grant), приглашения и чтение ОСВ здесь не выполняются.';
export const ORG_ROLES_EMPTY_ALLOWED_MESSAGE =
  'В компании пока нет назначений. Следующий шаг «Пригласить сотрудника при наличии права» доступен только отдельной операцией при наличии authz.role.grant.';
export const ORG_ROLES_EMPTY_READONLY_MESSAGE =
  'В компании пока нет назначений. Шаг «Пригласить сотрудника при наличии права» закрыт без права authz.role.grant.';
export const ORG_ROLES_REVOCATION_GAP_NOTE =
  'История отозванных назначений не возвращается текущим /api/v1/roles (удаляется из реестра); отображаются только подтверждённые записи ответа.';
export const ORG_ROLES_INVITE_SEPARATE_MESSAGE =
  'Приглашение сотрудников выполняется отдельной подтверждённой операцией и не запускается из проверки доступа.';
export const ORG_ROLES_MISSING_ASSIGNMENT_MESSAGE =
  'Запрошенное назначение недоступно в активной компании.';

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;

function cleanSafeId(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  return SAFE_ID_RE.test(trimmed) ? trimmed : '';
}

function cleanText(raw: unknown, fallback = ''): string {
  return typeof raw === 'string' && raw.trim() ? raw.trim() : fallback;
}

export function formatUtcEpochSecs(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isSafeInteger(secs) || secs < 0) return '—';
  return new Date(secs * 1000).toISOString().replace('.000Z', 'Z');
}

export function isAssignmentExpiredAt(item: OrgRoleAssignmentItem, nowSecs: number): boolean {
  if (item.revoked || !item.active) return true;
  return isExpiredAt(item.validToSecs, nowSecs);
}

export function assignmentStatusLabel(item: OrgRoleAssignmentItem, nowSecs: number): string {
  if (item.revoked) {
    return item.revokedAtSecs !== null
      ? `отозвано (${formatUtcEpochSecs(item.revokedAtSecs)})`
      : 'отозвано';
  }
  if (isAssignmentExpiredAt(item, nowSecs)) return 'истекло';
  return 'действует';
}

export function readOrgRolesRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {readonly section: string; readonly assignmentId: string} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawAssignment = (params.get('assignment') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    assignmentId: SAFE_ID_RE.test(rawAssignment) ? rawAssignment : '',
  };
}

export function writeOrgRolesRoute(
  next: {readonly section?: string; readonly assignmentId?: string},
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
  if ('assignmentId' in next) {
    const val = next.assignmentId && SAFE_ID_RE.test(next.assignmentId) ? next.assignmentId : '';
    const prev = url.searchParams.get('assignment') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('assignment', val);
      else url.searchParams.delete('assignment');
      changed = true;
    }
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState(
        {afAdminSection: next.section ?? '', afAssignment: next.assignmentId ?? ''},
        '',
        target,
      );
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}

export function mergeOrgRoleAssignments(
  existing: readonly OrgRoleAssignmentItem[],
  incoming: readonly OrgRoleAssignmentItem[],
): OrgRoleAssignmentItem[] {
  const byId = new Map<string, OrgRoleAssignmentItem>();
  for (const item of existing) byId.set(item.id, item);
  for (const item of incoming) byId.set(item.id, item);
  return [...byId.values()];
}

export function mergeOrgRoleRevocations(
  existing: readonly OrgRoleRevocationEntry[],
  incoming: readonly OrgRoleRevocationEntry[],
): OrgRoleRevocationEntry[] {
  const byKey = new Map<string, OrgRoleRevocationEntry>();
  for (const item of existing) byKey.set(`${item.assignmentId}@${item.revokedAtSecs}`, item);
  for (const item of incoming) byKey.set(`${item.assignmentId}@${item.revokedAtSecs}`, item);
  return [...byKey.values()];
}

export function parseOrgRolesResponse(
  raw: unknown,
  expectedOrgId: string,
): {readonly ok: true; readonly data: OrgRolesListResponse} | {readonly ok: false; readonly reason: 'invalid' | 'scope' | 'financial'} {
  if (!raw || typeof raw !== 'object') return {ok: false, reason: 'invalid'};
  const r = raw as Record<string, unknown>;
  if (r['financialData'] === true) return {ok: false, reason: 'financial'};
  const scopeKind = cleanText(r['scopeKind']);
  if (scopeKind !== 'org') return {ok: false, reason: 'scope'};
  const orgId = cleanSafeId(r['orgId']);
  if (!orgId || (expectedOrgId && orgId !== expectedOrgId)) return {ok: false, reason: 'scope'};

  const roles: OrgRoleDefinition[] = [];
  if (Array.isArray(r['roles'])) {
    for (const entry of r['roles']) {
      if (!entry || typeof entry !== 'object') continue;
      const e = entry as Record<string, unknown>;
      const id = cleanSafeId(e['id']);
      if (!id) continue;
      const abilityCountRaw = e['abilityCount'];
      const abilityCount = typeof abilityCountRaw === 'number' && Number.isSafeInteger(abilityCountRaw) && abilityCountRaw >= 0
        ? abilityCountRaw
        : 0;
      roles.push({
        id,
        key: cleanText(e['key'], id),
        kind: cleanText(e['kind'], 'builtin'),
        title: cleanText(e['title'], id),
        persona: cleanText(e['persona']),
        abilityCount,
      });
    }
  }

  const assignments: OrgRoleAssignmentItem[] = [];
  if (Array.isArray(r['assignments'])) {
    for (const entry of r['assignments']) {
      if (!entry || typeof entry !== 'object') continue;
      const e = entry as Record<string, unknown>;
      const id = cleanSafeId(e['id']);
      const userId = cleanSafeId(e['userId']);
      const roleId = cleanSafeId(e['roleId']);
      if (!id || !userId || !roleId) continue;
      const rowScope = cleanText(e['scopeKind'], 'org');
      if (rowScope !== 'org') return {ok: false, reason: 'scope'};
      const rowOrg = e['orgId'] !== undefined && e['orgId'] !== null ? cleanSafeId(e['orgId']) : orgId;
      if (!rowOrg || (expectedOrgId && rowOrg !== expectedOrgId) || rowOrg !== orgId) {
        return {ok: false, reason: 'scope'};
      }
      const validFromSecs = parseEpochSecs(e['validFromSecs']) ?? 0;
      const validToSecs = e['validToSecs'] === null || e['validToSecs'] === undefined
        ? null
        : parseEpochSecs(e['validToSecs']);
      const revoked = e['revoked'] === true;
      const revokedAtSecs = e['revokedAtSecs'] === null || e['revokedAtSecs'] === undefined
        ? null
        : parseEpochSecs(e['revokedAtSecs']);
      assignments.push({
        id,
        userId,
        roleId,
        orgId: rowOrg,
        validFromSecs,
        validToSecs,
        active: e['active'] === true && !revoked,
        scopeKind: rowScope,
        seatLabel: cleanText(e['seatLabel']),
        revoked,
        revokedAtSecs,
        sourceConfirmed: e['sourceConfirmed'] !== false,
      });
    }
  }

  const revocations: OrgRoleRevocationEntry[] = [];
  if (Array.isArray(r['revocations'])) {
    for (const entry of r['revocations']) {
      if (!entry || typeof entry !== 'object') continue;
      const e = entry as Record<string, unknown>;
      const assignmentId = cleanSafeId(e['assignmentId']);
      const userId = cleanSafeId(e['userId']);
      const roleId = cleanSafeId(e['roleId']);
      const revokedAtSecs = parseEpochSecs(e['revokedAtSecs']);
      if (!assignmentId || !userId || !roleId || revokedAtSecs === null) continue;
      const rowOrg = e['orgId'] !== undefined && e['orgId'] !== null ? cleanSafeId(e['orgId']) : orgId;
      if (!rowOrg || (expectedOrgId && rowOrg !== expectedOrgId) || rowOrg !== orgId) {
        return {ok: false, reason: 'scope'};
      }
      const validToSecs = e['validToSecs'] === null || e['validToSecs'] === undefined
        ? null
        : parseEpochSecs(e['validToSecs']);
      revocations.push({
        assignmentId,
        userId,
        roleId,
        orgId: rowOrg,
        revokedAtSecs,
        validToSecs,
        reason: cleanText(e['reason']),
      });
    }
  }

  const permissionsVersion = cleanText(r['permissionsVersion']) || undefined;
  const serverTimeSecs = parseEpochSecs(r['serverTimeSecs']) ?? undefined;
  const roleCount = typeof r['roleCount'] === 'number' && Number.isSafeInteger(r['roleCount']) && r['roleCount'] >= 0
    ? r['roleCount']
    : roles.length;
  const assignmentCount = typeof r['assignmentCount'] === 'number' && Number.isSafeInteger(r['assignmentCount']) && r['assignmentCount'] >= 0
    ? r['assignmentCount']
    : assignments.length;
  const nextCursor = typeof r['nextCursor'] === 'string' && r['nextCursor'].trim()
    ? r['nextCursor'].trim()
    : null;

  return {
    ok: true,
    data: {
      scopeKind: 'org',
      orgId,
      ...(permissionsVersion ? {permissionsVersion} : {}),
      ...(serverTimeSecs !== undefined ? {serverTimeSecs} : {}),
      roleCount,
      assignmentCount,
      canGrantRole: r['canGrantRole'] === true,
      canCloneEdit: r['canCloneEdit'] === true,
      financialData: false,
      complete: r['complete'] !== false,
      nextCursor,
      roles,
      assignments,
      revocations,
    },
  };
}

export const OrgAdminRolesPanel = defineComponent({
  name: 'OrgAdminRolesPanel',
  props: {
    status: {type: String as PropType<OrgRolesStatus>, required: true},
    orgId: {type: String, default: ''},
    roles: {type: Array as PropType<readonly OrgRoleDefinition[]>, required: true},
    assignments: {type: Array as PropType<readonly OrgRoleAssignmentItem[]>, required: true},
    revocations: {type: Array as PropType<readonly OrgRoleRevocationEntry[]>, required: true},
    selected: {type: Object as PropType<OrgRoleAssignmentItem | null>, default: null},
    canRead: {type: Boolean, required: true},
    canGrantRole: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    nowSecs: {type: Number, required: true},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    focusAssignmentId: {type: String, default: ''},
    onReview: {type: Function as PropType<(assignmentId?: string) => void>, required: true},
    onInviteStep: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const reviewBtnEl = ref<HTMLButtonElement | null>(null);
    const listRoot = ref<HTMLElement | null>(null);

    watch(
      () => props.focusAssignmentId,
      async (assignmentId) => {
        if (!assignmentId) return;
        await nextTick();
        const btn = listRoot.value?.querySelector<HTMLElement>(
          `[data-af-role-review-btn="${CSS.escape(assignmentId)}"]`,
        );
        (btn ?? reviewBtnEl.value ?? headingEl.value)?.focus();
      },
    );

    const roleTitle = (roleId: string): string => {
      const def = props.roles.find(r => r.id === roleId || r.key === roleId);
      return def ? `${def.title} (${def.key})` : roleId;
    };

    return () => {
      const safeRef = safeOpaqueRef(props.supportRef);
      const isLockedView = props.status === 'forbidden' || props.status === 'unconfigured';
      const children = [
        h('div', {class: 'owner-section-head'}, [
          h('h2', {ref: headingEl, tabindex: '-1', 'data-af-roles-heading': ''}, 'Сотрудники и доступ'),
          h('p', {class: 'owner-source', 'data-af-roles-source': ''}, 'Сотрудники, роли, назначенные места и срок доступа'),
          h('p', {'data-af-roles-guard-note': ''}, ORG_ROLES_NO_MUTATE_NOTE),
          h('div', {class: 'af-error-actions'}, [
            h(
              'button',
              {
                ref: reviewBtnEl,
                type: 'button',
                'data-af-roles-review': ORG_ROLES_REVIEW_ACTION_ID,
                disabled: isLockedView || !props.canRead || props.status === 'loading',
                onClick: () => props.onReview(props.selected?.id ?? props.assignments[0]?.id),
              },
              'Проверить доступ',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-roles-reload': '',
                disabled: props.status === 'unconfigured' || props.status === 'loading',
                onClick: () => props.onReload(),
              },
              'Обновить список',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-roles-help': '',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-roles-notice': ''}, props.notice));
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'alert', 'data-af-roles-unconfigured': ''}, ORG_ROLES_SOURCE_UNCONFIGURED_MESSAGE),
        );
      } else if (props.status === 'loading') {
        children.push(h('p', {'aria-busy': 'true', 'data-af-roles-loading': ''}, 'Загрузка назначений компании…'));
      } else if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-roles-forbidden': ''}, [
            h('p', props.error || ORG_ROLES_FORBIDDEN_MESSAGE),
            safeRef ? h('p', {'data-af-roles-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-roles-error': ''}, [
            h('p', props.error || 'Не удалось загрузить назначения компании.'),
            safeRef ? h('p', {'data-af-roles-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
            h(
              'button',
              {type: 'button', 'data-af-roles-retry': '', onClick: () => props.onReload()},
              'Повторить',
            ),
          ]),
        );
      }

      if (!isLockedView && props.status === 'empty') {
        children.push(
          h('div', {'data-af-roles-empty': ''}, [
            h('p', props.canGrantRole ? ORG_ROLES_EMPTY_ALLOWED_MESSAGE : ORG_ROLES_EMPTY_READONLY_MESSAGE),
            h(
              'button',
              {
                type: 'button',
                'data-af-roles-invite-btn': '',
                disabled: !props.canGrantRole,
                onClick: () => props.onInviteStep(),
              },
              'Пригласить сотрудника при наличии права',
            ),
          ]),
        );
      }

      if (!isLockedView && props.assignments.length > 0) {
        children.push(
          h('table', {ref: listRoot, 'data-af-roles-table': ''}, [
            h('thead', [
              h('tr', [
                h('th', 'Сотрудник'),
                h('th', 'Роль'),
                h('th', 'Место'),
                h('th', 'Действует с (UTC)'),
                h('th', 'Срок до (UTC, искл.)'),
                h('th', 'Статус'),
                h('th', 'Действие'),
              ]),
            ]),
            h(
              'tbody',
              props.assignments.map(item =>
                h(
                  'tr',
                  {
                    key: item.id,
                    'data-af-org-assignment': item.id,
                    'data-af-assignment-status': item.revoked
                      ? 'revoked'
                      : isAssignmentExpiredAt(item, props.nowSecs)
                        ? 'expired'
                        : 'active',
                  },
                  [
                    h('td', item.userId),
                    h('td', roleTitle(item.roleId)),
                    h('td', item.seatLabel || '—'),
                    h('td', formatUtcEpochSecs(item.validFromSecs)),
                    h('td', formatUtcEpochSecs(item.validToSecs)),
                    h('td', assignmentStatusLabel(item, props.nowSecs)),
                    h('td', [
                      h(
                        'button',
                        {
                          type: 'button',
                          'data-af-role-review-btn': item.id,
                          onClick: () => props.onReview(item.id),
                        },
                        'Проверить',
                      ),
                    ]),
                  ],
                ),
              ),
            ),
          ]),
        );
      }

      if (!isLockedView && props.selected) {
        const s = props.selected;
        children.push(
          h('section', {'data-af-role-detail': s.id, 'aria-label': 'Проверка назначения'}, [
            h('h3', 'Карточка назначения'),
            h('dl', [
              h('dt', 'Компания'),
              h('dd', s.orgId),
              h('dt', 'Сотрудник'),
              h('dd', s.userId),
              h('dt', 'Роль'),
              h('dd', roleTitle(s.roleId)),
              h('dt', 'Статус'),
              h('dd', assignmentStatusLabel(s, props.nowSecs)),
              h('dt', 'Срок до (UTC, искл.)'),
              h('dd', formatUtcEpochSecs(s.validToSecs)),
              h('dt', 'Отдельное право выдачи (authz.role.grant)'),
              h('dd', props.canGrantRole ? 'доступно отдельной командой' : 'отсутствует'),
            ]),
            h(
              'button',
              {type: 'button', 'data-af-role-detail-close': '', onClick: () => props.onCloseDetail()},
              'Закрыть карточку',
            ),
          ]),
        );
      }

      if (!isLockedView && props.status !== 'idle' && props.status !== 'loading') {
        if (props.revocations.length > 0) {
          children.push(
            h('section', {'data-af-roles-revocations': '', 'aria-label': 'История прекращения доступа'}, [
              h('h3', 'История прекращения доступа'),
              h(
                'ul',
                props.revocations.map(rev =>
                  h(
                    'li',
                    {key: `${rev.assignmentId}@${rev.revokedAtSecs}`, 'data-af-role-revocation': rev.assignmentId},
                    `${rev.userId} · ${roleTitle(rev.roleId)} · отозвано ${formatUtcEpochSecs(rev.revokedAtSecs)}${rev.reason ? ` · ${rev.reason}` : ''}`,
                  ),
                ),
              ),
            ]),
          );
        } else {
          children.push(
            h('p', {'data-af-roles-revocation-gap': ''}, ORG_ROLES_REVOCATION_GAP_NOTE),
          );
        }
      }

      if (!isLockedView && !props.complete && props.nextCursor) {
        children.push(
          h(
            'button',
            {
              type: 'button',
              'data-af-roles-load-more': '',
              disabled: props.status === 'loading_more',
              onClick: () => props.onLoadMore(),
            },
            props.status === 'loading_more' ? 'Загрузка…' : 'Загрузить ещё',
          ),
        );
      }

      return h('section', {class: 'owner-section', 'data-af-org-roles-panel': ''}, children);
    };
  },
});
