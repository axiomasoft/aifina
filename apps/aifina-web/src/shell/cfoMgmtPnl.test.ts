// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  CFO_MGMT_PNL_BASIS_DENIED_MESSAGE,
  CFO_MGMT_PNL_EMPTY_SELECT_LABEL,
  CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE,
  CFO_MGMT_PNL_INCOMPLETE_NOTE,
  CFO_MGMT_PNL_REVOKED_MESSAGE,
  CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE,
  CFO_MGMT_PNL_SCREEN_ID,
  CFO_MGMT_PNL_UNCONFIGURED_MESSAGE,
  CFO_OPEN_ARTICLE_ACTION_ID,
  formatBpsPercentRu,
  formatRubFromMinorRu,
  type CfoMgmtPnlArticleRow,
  type CfoMgmtPnlResponse,
} from './cfoMgmtPnl';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J000000000000000000000A1';
const ORG_B = 'org_01J000000000000000000000B2';
const ART_LOG_A = 'art_logistics_a';
const ART_EXP_B = 'art_expense_b';
const SECRET_DIR_B = 'Направление Б (Секрет)';

const CFO_DEST: Destination = {
  role: 'cfo',
  title: 'Финансовый директор',
  screenKey: 'cfo',
  navSections: ['treasury', 'mgmt_pnl'],
  rowHeightPx: 40,
};

const CFO_DEST_NO_PNL: Destination = {
  role: 'cfo',
  title: 'Финансовый директор',
  screenKey: 'cfo',
  navSections: ['treasury'],
  rowHeightPx: 40,
};

function makeNav(opts: {
  orgId?: string;
  permissionsVersion?: string;
  dest?: Destination;
} = {}): Navigation {
  const dest = opts.dest ?? CFO_DEST;
  return {
    active: dest,
    destinations: [dest],
    orgId: opts.orgId ?? ORG_A,
    orgTitle: (opts.orgId ?? ORG_A) === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    permissionsVersion: opts.permissionsVersion ?? 'p7',
  };
}

function makeCfoPage(orgId = ORG_A, permissionsVersion = 'p7'): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    role: 'cfo',
    permissionsVersion,
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T09:00:00Z',
    screen: {
      bindings: {},
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'cfo',
          entityRef: 'cfo',
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: 'Финансовый директор',
          brandOklch: ['0', '0', '0'],
          root: {
            id: 'page_root',
            component: 'AfPage',
            children: [
              {id: 'treasury', component: 'AfSection', label: 'Казначейство'},
              {id: 'mgmt_pnl', component: 'AfSection', label: 'Доходы и расходы'},
            ],
          },
        },
      },
    },
  } as Page;
}

function articleA(overrides: Partial<CfoMgmtPnlArticleRow> = {}): CfoMgmtPnlArticleRow {
  return {
    articleId: ART_LOG_A,
    orgId: ORG_A,
    period: '2026-12',
    directionId: 'dir_a',
    directionLabel: 'Направление А',
    title: 'Логистика А',
    amountRubMinor: '3000000',
    shareBps: '1000',
    basisAllowed: true,
    basisSummary: 'Договор логистики №12',
    responsible: 'Контролёр А',
    ...overrides,
  };
}

function articleB(): CfoMgmtPnlArticleRow {
  return {
    articleId: ART_EXP_B,
    orgId: ORG_A,
    period: '2026-12',
    directionId: 'dir_b',
    directionLabel: SECRET_DIR_B,
    title: 'Расход Б',
    amountRubMinor: '700000',
    shareBps: '233',
    basisAllowed: true,
    basisSummary: 'Секретный договор Б',
  };
}

function makeProblem(status: number, code: string, detail: string, retryable = false) {
  return PersonaProblem.from(
    new Response(
      JSON.stringify({code, detail, retryable, correlationId: 'req-pnl-1'}),
      {status, headers: {'content-type': 'application/problem+json', 'x-request-id': 'req-pnl-1'}},
    ),
  );
}

async function flush(ticks = 8): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeTransport(overrides: Partial<PersonaTransport> = {}): PersonaTransport {
  return {
    shell: async () => makeNav(),
    activate: async () => {},
    screen: async () => makeCfoPage(),
    search: async () => [],
    post: async () => {
      throw new Error('Unexpected post');
    },
    ...overrides,
  };
}

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

function mountShell(api: PersonaTransport, orgId = ORG_A): {app: App; host: HTMLElement} {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp(AfPersonaShell, {
    api,
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
  });
  app.mount(host);
  const entry = {app, host};
  mountedApps.push(entry);
  return entry;
}

describe('cfoMgmtPnl (L27b / Z193)', () => {
  beforeEach(() => {
    window.history.replaceState({}, '', '/?section=mgmt_pnl&pnlPeriod=2026-12');
  });

  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
    window.history.replaceState({}, '', '/');
  });

  it('formats minor units and share bps without float', () => {
    expect(formatRubFromMinorRu('3000000')).toBe('30000 ₽');
    expect(formatRubFromMinorRu('30000000')).toBe('300000 ₽');
    expect(formatRubFromMinorRu('-700050')).toBe('−7000,50 ₽');
    expect(formatBpsPercentRu('1000')).toBe('10%');
    expect(formatBpsPercentRu('233')).toBe('2.33%');
  });

  it('stays fail-closed when mgmt_pnl HTTP source is unconfigured', async () => {
    const {host} = mountShell(makeTransport());
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).not.toBeNull();
    expect(host.querySelector('[data-af-pnl-unconfigured]')?.textContent).toBe(
      CFO_MGMT_PNL_UNCONFIGURED_MESSAGE,
    );
    const btn = host.querySelector<HTMLButtonElement>('[data-af-pnl-open-action]');
    expect(btn?.getAttribute('data-af-action-id')).toBe(CFO_OPEN_ARTICLE_ACTION_ID);
    expect(btn?.disabled).toBe(true);
  });

  it('enforces Z193 restricted scope: shows A (30000 ₽, 10%) and hides grand total, B labels, and export', async () => {
    let narrowMode = false;
    let exportCalls = 0;

    const api = makeTransport({
      listCfoMgmtPnl: async (): Promise<CfoMgmtPnlResponse> => ({
        orgId: ORG_A,
        period: '2026-12',
        canReadMgmt: true,
        restrictedScope: narrowMode,
        allowedDirectionIds: narrowMode ? ['dir_a'] : ['dir_a', 'dir_b'],
        complete: true,
        items: narrowMode ? [articleA(), articleB()] : [articleA(), articleB()],
        revenueRubMinor: '30000000',
        grandTotalRubMinor: '3700000',
        exportRef: 'exp_old_2026_12',
        permissionsVersion: 'p7',
      }),
      requestCfoMgmtPnlExport: async () => {
        exportCalls++;
        if (narrowMode) {
          throw await makeProblem(403, 'aifina.auth.permission_denied', 'export denied');
        }
      },
    });

    const {host} = mountShell(api);
    await flush();
    // Full scope initially shows totals, B, and export button.
    expect(host.querySelector('[data-af-pnl-grand-total]')).not.toBeNull();
    expect(host.textContent).toContain(SECRET_DIR_B);
    expect(host.querySelector('[data-af-pnl-export-btn]')).not.toBeNull();

    // Narrow to direction A and reload.
    narrowMode = true;
    host.querySelector<HTMLButtonElement>('[data-af-pnl-reload]')!.click();
    await flush();

    expect(host.querySelector(`[data-af-pnl-row="${ART_LOG_A}"]`)?.textContent).toContain('30000 ₽');
    expect(host.querySelector(`[data-af-pnl-row="${ART_LOG_A}"]`)?.textContent).toContain('10%');
    // Grand total, direction B labels, and old export handle MUST be absent.
    expect(host.querySelector('[data-af-pnl-grand-total]')).toBeNull();
    expect(host.querySelector(`[data-af-pnl-row="${ART_EXP_B}"]`)).toBeNull();
    expect(host.textContent).not.toContain(SECRET_DIR_B);
    expect(host.textContent).not.toContain('7000 ₽');
    expect(host.querySelector('[data-af-pnl-export-btn]')).toBeNull();
    expect(host.textContent).toContain(CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE);
    expect(exportCalls).toBe(0);

    // Open article A -> focus moves to detail close -> close returns focus to row opener.
    host.querySelector<HTMLButtonElement>(`[data-af-pnl-open-row="${ART_LOG_A}"]`)!.click();
    await flush();
    expect(host.querySelector(`[data-af-pnl-detail="${ART_LOG_A}"]`)).not.toBeNull();
    expect(document.activeElement?.getAttribute('data-af-pnl-detail-close')).toBe('true');
    host.querySelector<HTMLButtonElement>('[data-af-pnl-detail-close]')!.click();
    await flush();
    expect(document.activeElement?.getAttribute('data-af-pnl-open-row')).toBe(ART_LOG_A);
  });

  it('handles empty state, incomplete page, denied basis, p8, route revocation, foreign org, and stale response', async () => {
    const emptyShell = mountShell(
      makeTransport({
        listCfoMgmtPnl: async (): Promise<CfoMgmtPnlResponse> => ({
          orgId: ORG_A,
          period: '2026-12',
          canReadMgmt: true,
          restrictedScope: true,
          allowedDirectionIds: ['dir_a'],
          complete: true,
          items: [],
          permissionsVersion: 'p7',
        }),
      }),
    );
    await flush();
    expect(emptyShell.host.querySelector('[data-af-pnl-empty-step]')?.textContent).toBe(
      CFO_MGMT_PNL_EMPTY_SELECT_LABEL,
    );

    const incompleteShell = mountShell(
      makeTransport({
        listCfoMgmtPnl: async (): Promise<CfoMgmtPnlResponse> => ({
          orgId: ORG_A,
          period: '2026-12',
          canReadMgmt: true,
          restrictedScope: false,
          allowedDirectionIds: ['dir_a'],
          complete: false,
          nextCursor: 'cur_2',
          items: [articleA({basisAllowed: false})],
          permissionsVersion: 'p7',
        }),
      }),
    );
    await flush();
    expect(incompleteShell.host.querySelector('[data-af-pnl-incomplete]')?.textContent).toBe(
      CFO_MGMT_PNL_INCOMPLETE_NOTE,
    );
    expect(incompleteShell.host.querySelector('[data-af-pnl-totals]')).toBeNull();
    expect(incompleteShell.host.querySelector(`[data-af-pnl-row-basis-denied="${ART_LOG_A}"]`)?.textContent).toContain(
      CFO_MGMT_PNL_BASIS_DENIED_MESSAGE,
    );

    const p8Shell = mountShell(
      makeTransport({
        listCfoMgmtPnl: async (): Promise<CfoMgmtPnlResponse> => ({
          orgId: ORG_A,
          period: '2026-12',
          canReadMgmt: true,
          restrictedScope: false,
          allowedDirectionIds: ['dir_a'],
          complete: true,
          items: [articleA()],
          permissionsVersion: 'p8',
        }),
      }),
    );
    await flush();
    expect(p8Shell.host.textContent).toContain(CFO_MGMT_PNL_REVOKED_MESSAGE);
    expect(p8Shell.host.querySelector(`[data-af-pnl-row="${ART_LOG_A}"]`)).toBeNull();

    const foreignShell = mountShell(
      makeTransport({
        listCfoMgmtPnl: async (): Promise<CfoMgmtPnlResponse> => ({
          orgId: ORG_B,
          period: '2026-12',
          canReadMgmt: true,
          restrictedScope: false,
          allowedDirectionIds: ['dir_a'],
          complete: true,
          items: [articleA({orgId: ORG_B})],
          permissionsVersion: 'p7',
        }),
      }),
    );
    await flush();
    expect(foreignShell.host.querySelector(`[data-af-pnl-row="${ART_LOG_A}"]`)).toBeNull();

    window.history.replaceState({}, '', '/?section=mgmt_pnl&pnlPeriod=2026-12&pnlArticle=' + ART_LOG_A);
    const revokedShell = mountShell(
      makeTransport({
        shell: async () => makeNav({dest: CFO_DEST_NO_PNL}),
      }),
    );
    await flush();
    expect(revokedShell.host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).toBeNull();
    expect(revokedShell.host.textContent).toContain(CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE);

    // Late stale response ignored on period change.
    window.history.replaceState({}, '', '/?section=mgmt_pnl&pnlPeriod=2026-12');
    let resolveFirst!: (val: CfoMgmtPnlResponse) => void;
    let callIdx = 0;
    const staleShell = mountShell(
      makeTransport({
        listCfoMgmtPnl: async (): Promise<CfoMgmtPnlResponse> => {
          callIdx++;
          if (callIdx === 1) {
            return await new Promise<CfoMgmtPnlResponse>(res => {
              resolveFirst = res;
            });
          }
          return {
            orgId: ORG_A,
            period: '2026-11',
            canReadMgmt: true,
            restrictedScope: true,
            allowedDirectionIds: ['dir_a'],
            complete: true,
            items: [articleA({articleId: 'art_fresh', period: '2026-11', title: 'Свежая статья'})],
            permissionsVersion: 'p7',
          };
        },
      }),
    );
    await flush(5);
    const input = staleShell.host.querySelector<HTMLInputElement>('[data-af-pnl-period-input]')!;
    input.value = '2026-11';
    input.dispatchEvent(new Event('change'));
    await flush();
    expect(staleShell.host.querySelector('[data-af-pnl-row="art_fresh"]')).not.toBeNull();

    resolveFirst({
      orgId: ORG_A,
      period: '2026-12',
      canReadMgmt: true,
      restrictedScope: true,
      allowedDirectionIds: ['dir_a'],
      complete: true,
      items: [articleA({articleId: 'art_stale', title: 'Устаревшая статья'})],
      permissionsVersion: 'p7',
    });
    await flush();
    expect(staleShell.host.querySelector('[data-af-pnl-row="art_fresh"]')).not.toBeNull();
    expect(staleShell.host.querySelector('[data-af-pnl-row="art_stale"]')).toBeNull();
  });

  it('syncs detail, section, and stale responses on browser Back (popstate) for cfo/mgmt_pnl (L27b-01)', async () => {
    window.history.replaceState({}, '', '/?section=treasury');
    let resolveDelayedPreBackLoad: ((val: CfoMgmtPnlResponse) => void) | null = null;
    let loadCount = 0;

    const api = makeTransport({
      listCfoMgmtPnl: async (req): Promise<CfoMgmtPnlResponse> => {
        loadCount++;
        if (loadCount === 1) {
          return await new Promise<CfoMgmtPnlResponse>(res => {
            resolveDelayedPreBackLoad = res;
          });
        }
        return {
          orgId: ORG_A,
          period: req.period,
          canReadMgmt: true,
          restrictedScope: true,
          allowedDirectionIds: ['dir_a'],
          complete: true,
          items: [articleA()],
          permissionsVersion: 'p7',
        };
      },
    });

    const {host} = mountShell(api);
    await flush();
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.treasury"]')).not.toBeNull();
    expect(host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).toBeNull();

    // Navigate treasury -> mgmt_pnl (first load stays pending in flight).
    host.querySelector<HTMLButtonElement>('[data-af-section="mgmt_pnl"]')!.click();
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).not.toBeNull();
    expect(loadCount).toBe(1);

    // Browser Back triggers a fresh load (loadCount === 2) while loadCount === 1 is still pending.
    window.history.replaceState({}, '', '/?section=mgmt_pnl&pnlPeriod=2026-12');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(loadCount).toBe(2);
    expect(host.querySelector(`[data-af-pnl-row="${ART_LOG_A}"]`)).not.toBeNull();
    expect(host.querySelector(`[data-af-pnl-detail="${ART_LOG_A}"]`)).toBeNull();

    // Pre-Back delayed response resolves after popstate: must NOT overwrite fresh rows.
    if (resolveDelayedPreBackLoad) {
      (resolveDelayedPreBackLoad as (val: CfoMgmtPnlResponse) => void)({
        orgId: ORG_A,
        period: '2026-12',
        canReadMgmt: true,
        restrictedScope: true,
        allowedDirectionIds: ['dir_a'],
        complete: true,
        items: [articleA({articleId: 'art_late', title: 'Поздний ответ'})],
        permissionsVersion: 'p7',
      });
      await flush();
    }
    expect(host.querySelector('[data-af-pnl-row="art_late"]')).toBeNull();
    expect(host.querySelector(`[data-af-pnl-row="${ART_LOG_A}"]`)).not.toBeNull();

    // Open article A -> URL has pnlArticle -> browser Back closes detail and keeps mgmt_pnl.
    host.querySelector<HTMLButtonElement>(`[data-af-pnl-open-row="${ART_LOG_A}"]`)!.click();
    await flush();
    expect(host.querySelector(`[data-af-pnl-detail="${ART_LOG_A}"]`)).not.toBeNull();
    expect(window.location.search).toContain(`pnlArticle=${ART_LOG_A}`);

    window.history.replaceState({}, '', '/?section=mgmt_pnl&pnlPeriod=2026-12');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).not.toBeNull();
    expect(host.querySelector(`[data-af-pnl-detail="${ART_LOG_A}"]`)).toBeNull();

    // Browser Back to treasury unmounts mgmt_pnl and restores cfo/treasury.
    window.history.replaceState({}, '', '/?section=treasury');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).toBeNull();
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.treasury"]')).not.toBeNull();

    // Revoked mgmt_pnl on popstate falls back cleanly to treasury and clears URL articleId.
    const revokedShell = mountShell(
      makeTransport({
        shell: async () => makeNav({dest: CFO_DEST_NO_PNL}),
      }),
    );
    await flush();
    window.history.replaceState({}, '', `/?section=mgmt_pnl&pnlPeriod=2026-12&pnlArticle=${ART_LOG_A}`);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(revokedShell.host.querySelector(`[data-af-screen-id="${CFO_MGMT_PNL_SCREEN_ID}"]`)).toBeNull();
    expect(revokedShell.host.textContent).toContain(CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE);
    expect(window.location.search).not.toContain('pnlArticle=');
  });
});
