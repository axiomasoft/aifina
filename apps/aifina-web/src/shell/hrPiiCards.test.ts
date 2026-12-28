// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  HR_PII_CARDS_EMPTY_ACTION_LABEL,
  HR_PII_CARDS_FORBIDDEN_MESSAGE,
  HR_PII_CARDS_INCOMPLETE_NOTE,
  HR_PII_CARDS_ROUTE_REVOKED_MESSAGE,
  HR_PII_CARDS_SCREEN_ID,
  buildHrEmployeeOpenUrl,
  buildHrEmployeesListUrl,
  createHrPiiHttpClient,
  parseHrEmployeeCardDetail,
  parseHrEmployeeListResponse,
  readHrPiiCardsRoute,
  stripRevealedFields,
  writeHrPiiCardsRoute,
} from './hrPiiCards';
import {type Destination, type Navigation, type Page, type PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J000000000000000000000A1';
const ORG_B = 'org_01J000000000000000000000B2';
const EMP_E = 'emp_01J0000000000000000000000E';
const SECRET_SUBJECT = 'sub_secret_z215_marker';
const CORR_REF = 'req_01J00000000000000000000009';

const HR_DEST: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'timesheets', 'payroll_runs', 'pii_cards'],
  rowHeightPx: 40,
};

const HR_DEST_NO_PII: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'timesheets', 'payroll_runs'],
  rowHeightPx: 40,
};

function makeNav(orgId = ORG_A, permissionsVersion = 'p7', dest: Destination = HR_DEST): Navigation {
  return {
    active: dest,
    destinations: [dest],
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    permissionsVersion,
  };
}

function makeHrPage(orgId = ORG_A, permissionsVersion = 'p7'): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    role: 'hr_payroll',
    permissionsVersion,
    period: '2026-04-01 — 2026-04-30',
    freshness: '2026-04-10T09:00:00Z',
    screen: {
      bindings: {},
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'hr_payroll',
          entityRef: 'hr_payroll',
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: 'Кадры и расчёт',
          brandOklch: ['0', '0', '0'],
          root: {
            id: 'page_root',
            component: 'AfPage',
            children: [
              {id: 'hr_orders', component: 'AfSection', label: 'Кадровые документы'},
              {id: 'timesheets', component: 'AfSection', label: 'Табели'},
              {id: 'payroll_runs', component: 'AfSection', label: 'Расчёт зарплаты'},
              {id: 'pii_cards', component: 'AfSection', label: 'Сотрудники'},
            ],
          },
        },
      },
    },
  } as Page;
}

function jsonRes(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json', 'cache-control': 'private, no-store'},
  });
}

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>(r => {
    resolve = r;
  });
  return {promise, resolve};
}

async function flush(n = 8) {
  for (let i = 0; i < n; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

describe('L49b · hrPiiCards HTTP contract & Z215', () => {
  let host: HTMLDivElement;
  let app: App | null = null;

  beforeEach(() => {
    host = document.createElement('div');
    document.body.appendChild(host);
    window.history.replaceState({}, '', '/?section=payroll_runs');
  });

  afterEach(() => {
    app?.unmount();
    app = null;
    host.remove();
    vi.restoreAllMocks();
  });

  it('builds live HR PII URLs, rejects foreign org, strips revealPurpose from URL, and strips revealed fields when revealAllowed=false', () => {
    expect(buildHrEmployeesListUrl({filter: 'dir_a', limit: 20}))
      .toBe('/api/v1/hr/employees?filter=dir_a&limit=20');
    expect(buildHrEmployeeOpenUrl(EMP_E))
      .toBe(`/api/v1/hr/employees/${EMP_E}`);
    expect(buildHrEmployeeOpenUrl(EMP_E, 'payroll_verification'))
      .toBe(`/api/v1/hr/employees/${EMP_E}?revealPurpose=payroll_verification`);

    const listRaw = {
      orgId: ORG_A,
      canReadEmployee: true,
      canReadPii: true,
      complete: true,
      permissionsVersion: 'p7',
      filterApplied: '',
      nextCursor: null,
      items: [
        {
          employeeId: EMP_E,
          orgId: ORG_A,
          maskedLabel: 'Сотрудник •••000E',
          departmentLabel: 'dir_a',
          maskedIdentifier: '•••7890',
        },
      ],
    };
    expect(parseHrEmployeeListResponse(listRaw, ORG_A)?.items).toHaveLength(1);
    expect(parseHrEmployeeListResponse(listRaw, ORG_B)).toBeNull();

    const leaked = parseHrEmployeeCardDetail(
      {
        employeeId: EMP_E,
        orgId: ORG_A,
        canReadEmployee: true,
        canReadPii: true,
        permissionsVersion: 'p7',
        maskedName: 'Сотрудник •••000E',
        maskedIdentifier: '•••7890',
        revealAllowed: false,
        revealedFieldLabel: 'secret',
        revealedFieldValue: SECRET_SUBJECT,
        historyEntries: [SECRET_SUBJECT],
        searchHints: [SECRET_SUBJECT],
        previewText: SECRET_SUBJECT,
      },
      ORG_A,
    );
    expect(leaked?.revealedFieldValue).toBe('');
    expect(leaked?.historyEntries).toEqual([]);
    expect(leaked?.searchHints).toEqual([]);
    expect(leaked?.previewText).toBe('');

    const stripped = stripRevealedFields({
      ...leaked!,
      revealAllowed: true,
      revealedFieldLabel: 'ID',
      revealedFieldValue: SECRET_SUBJECT,
      historyEntries: ['audit:1'],
      searchHints: [SECRET_SUBJECT],
      previewText: SECRET_SUBJECT,
    });
    expect(stripped.revealAllowed).toBe(false);
    expect(stripped.revealedFieldValue).toBe('');
    expect(stripped.historyEntries).toEqual([]);
    expect(stripped.searchHints).toEqual([]);
    expect(stripped.previewText).toBe('');

    window.history.replaceState({}, '', '/?section=pii_cards&revealPurpose=payroll_verification');
    writeHrPiiCardsRoute({section: 'pii_cards', employeeId: EMP_E, filter: 'dir_a'}, 'replace');
    expect(window.location.search).not.toContain('revealPurpose');
    expect(readHrPiiCardsRoute()).toEqual({section: 'pii_cards', employeeId: EMP_E, filter: 'dir_a'});
  });

  it('handles 403 revocation and 503 audit-unavailable fail-closed without leaking PII', async () => {
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(
        jsonRes(
          {
            code: 'aifina.auth.permission_denied',
            detail: `denied ${SECRET_SUBJECT}`,
            correlationId: CORR_REF,
          },
          403,
        ),
      )
      .mockResolvedValueOnce(
        jsonRes(
          {
            code: 'aifina.authz.audit_read_obligation_failed',
            detail: `audit down ${SECRET_SUBJECT}`,
            correlationId: CORR_REF,
          },
          503,
        ),
      );
    const client = createHrPiiHttpClient(fetchMock);

    const denied = await client.open({employeeId: EMP_E, revealPurpose: 'payroll_verification'});
    expect(denied.ok).toBe(false);
    if (!denied.ok) {
      expect(denied.error.status).toBe(403);
      expect(denied.error.code).toBe('aifina.auth.permission_denied');
      expect(denied.error.supportRef).toBe(CORR_REF);
      expect(denied.error.detail).not.toContain(SECRET_SUBJECT);
    }

    const auditDown = await client.open({employeeId: EMP_E, revealPurpose: 'payroll_verification'});
    expect(auditDown.ok).toBe(false);
    if (!auditDown.ok) {
      expect(auditDown.error.status).toBe(503);
      expect(auditDown.error.code).toBe('aifina.authz.audit_read_obligation_failed');
      expect(auditDown.error.supportRef).toBe(CORR_REF);
      expect(auditDown.error.detail).not.toContain(SECRET_SUBJECT);
    }
  });

  it('mounts AfPersonaShell pii_cards route: empty action, incomplete page, Z215 p7->p8 wipe, stale response fencing, and disabled route fallback', async () => {
    let phase: 'empty' | 'incomplete' | 'ready' | 'revoked' = 'empty';
    let staleHits = 0;
    const staleResp = deferred<Response>();
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async input => {
      const url = String(input);
      if (url.startsWith('/api/v1/hr/employees?')) {
        if (url.includes('filter=stale') && staleHits++ === 0) return staleResp.promise;
        if (phase === 'empty') {
          return jsonRes({
            orgId: ORG_A,
            canReadEmployee: true,
            canReadPii: true,
            complete: true,
            permissionsVersion: 'p7',
            filterApplied: '',
            nextCursor: null,
            items: [],
          });
        }
        if (phase === 'incomplete') {
          return jsonRes({
            orgId: ORG_A,
            canReadEmployee: true,
            canReadPii: true,
            complete: false,
            permissionsVersion: 'p7',
            filterApplied: '',
            nextCursor: EMP_E,
            items: [
              {
                employeeId: EMP_E,
                orgId: ORG_A,
                maskedLabel: 'Сотрудник •••000E',
                departmentLabel: 'dir_a',
                maskedIdentifier: '•••7890',
              },
            ],
          });
        }
        if (phase === 'revoked') {
          return jsonRes({code: 'aifina.auth.permission_denied', correlationId: CORR_REF}, 403);
        }
      }
      if (url === '/api/v1/hr/employees') {
        if (phase === 'empty') {
          return jsonRes({
            orgId: ORG_A,
            canReadEmployee: true,
            canReadPii: true,
            complete: true,
            permissionsVersion: 'p7',
            filterApplied: '',
            nextCursor: null,
            items: [],
          });
        }
        if (phase === 'revoked') {
          return jsonRes({code: 'aifina.auth.permission_denied', correlationId: CORR_REF}, 403);
        }
        return jsonRes({
          orgId: ORG_A,
          canReadEmployee: true,
          canReadPii: true,
          complete: phase === 'ready',
          permissionsVersion: 'p7',
          filterApplied: '',
          nextCursor: phase === 'incomplete' ? EMP_E : null,
          items: [
            {
              employeeId: EMP_E,
              orgId: ORG_A,
              maskedLabel: 'Сотрудник •••000E',
              departmentLabel: 'dir_a',
              maskedIdentifier: '•••7890',
            },
          ],
        });
      }
      if (url === `/api/v1/hr/employees/${EMP_E}`) {
        if (phase === 'revoked') {
          return jsonRes({code: 'aifina.auth.permission_denied', correlationId: CORR_REF}, 403);
        }
        return jsonRes({
          employeeId: EMP_E,
          orgId: ORG_A,
          canReadEmployee: true,
          canReadPii: true,
          permissionsVersion: 'p7',
          maskedName: 'Сотрудник •••000E',
          maskedIdentifier: '•••7890',
          revealAllowed: false,
          revealedFieldLabel: '',
          revealedFieldValue: '',
          historyEntries: [],
          searchHints: [],
          previewText: '',
        });
      }
      if (url.startsWith(`/api/v1/hr/employees/${EMP_E}?revealPurpose=`)) {
        return jsonRes({code: 'aifina.auth.permission_denied', correlationId: CORR_REF}, 403);
      }
      return jsonRes({orgId: ORG_A, items: []}, 200);
    });

    const api: PersonaTransport = {
      shell: async () => makeNav(),
      activate: async () => {},
      screen: async () => makeHrPage(),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
    };

    window.history.replaceState({}, '', '/?section=pii_cards');
    app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
    });
    app.mount(host);
    await flush();

    // 1. Empty state offers actionable «Изменить фильтр» button that focuses filter input.
    const emptyBtn = host.querySelector(`[data-af-hr-pii-empty-filter]`) as HTMLButtonElement | null;
    expect(emptyBtn?.textContent).toBe(HR_PII_CARDS_EMPTY_ACTION_LABEL);
    emptyBtn?.click();
    await flush(3);
    expect(document.activeElement).toBe(host.querySelector('[data-af-hr-pii-filter-input]'));

    // 2. Incomplete pagination note shown when complete=false.
    phase = 'incomplete';
    (host.querySelector('[data-af-hr-pii-reload]') as HTMLButtonElement).click();
    await flush();
    expect(host.querySelector(`[data-af-screen="${HR_PII_CARDS_SCREEN_ID}"]`)).not.toBeNull();
    expect(host.querySelector('[data-af-hr-pii-incomplete]')?.textContent).toBe(HR_PII_CARDS_INCOMPLETE_NOTE);

    // 3. Open masked employee card (no reveal payload).
    (host.querySelector(`[data-af-hr-pii-open="${EMP_E}"]`) as HTMLButtonElement).click();
    await flush();
    expect(host.querySelector('[data-af-hr-pii-detail-mask]')?.textContent).toBe('•••7890');
    expect(host.querySelector('[data-af-hr-pii-revealed]')).toBeNull();
    expect(window.location.search).toContain(`employeeId=${EMP_E}`);
    expect(window.location.search).not.toContain('revealPurpose');

    // 4. Trigger stale list request, then revoke (p7 -> p8), ensure late stale response does NOT restore data.
    phase = 'revoked';
    const filterInput = host.querySelector('[data-af-hr-pii-filter-input]') as HTMLInputElement;
    filterInput.value = 'stale';
    filterInput.dispatchEvent(new Event('input'));
    (host.querySelector('[data-af-hr-pii-filter-apply]') as HTMLButtonElement).click();
    await flush(2);

    (host.querySelector('[data-af-hr-pii-reload]') as HTMLButtonElement).click();
    await flush();
    expect(host.querySelector('[data-af-hr-pii-forbidden]')?.textContent).toContain(HR_PII_CARDS_FORBIDDEN_MESSAGE);
    expect(host.querySelector('[data-af-hr-pii-support-ref]')?.textContent).toBe(CORR_REF);

    staleResp.resolve(
      jsonRes({
        orgId: ORG_A,
        canReadEmployee: true,
        canReadPii: true,
        complete: true,
        permissionsVersion: 'p7',
        filterApplied: 'stale',
        nextCursor: null,
        items: [
          {
            employeeId: EMP_E,
            orgId: ORG_A,
            maskedLabel: 'Сотрудник •••000E',
            departmentLabel: 'dir_a',
            maskedIdentifier: SECRET_SUBJECT,
          },
        ],
      }),
    );
    await flush();
    expect(host.textContent).not.toContain(SECRET_SUBJECT);
    expect(host.querySelector('[data-af-hr-pii-table]')).toBeNull();
    expect(fetchSpy).toHaveBeenCalled();

    // 5. Disabled assignment (navSections omits pii_cards) falls back to allowed section cleanly.
    app.unmount();
    app = null;
    host.innerHTML = '';
    const apiNoPii: PersonaTransport = {
      shell: async () => makeNav(ORG_A, 'p8', HR_DEST_NO_PII),
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p8'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
    };
    window.history.replaceState({}, '', `/?section=pii_cards&employeeId=${EMP_E}`);
    app = createApp(AfPersonaShell, {
      api: apiNoPii,
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
    });
    app.mount(host);
    await flush();
    expect(host.textContent).toContain(HR_PII_CARDS_ROUTE_REVOKED_MESSAGE);
    expect(window.location.search).not.toContain('pii_cards');
    expect(window.location.search).not.toContain(EMP_E);
  });
});
