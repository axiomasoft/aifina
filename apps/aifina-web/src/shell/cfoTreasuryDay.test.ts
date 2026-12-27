// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {AfCalendarDeferralPanel} from '../cockpit/AfCalendarDeferralPanel';
import {
  createCalendarDeferralController,
  type DeferralScope,
  type DeferralSeriesSummary,
  type DeferralTransportPort,
} from '../cockpit/calendarDeferral';
import {parsePrefixedUlid, type CurrencyCode, type MoneyDto} from '../transport/apiClient';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J000000000000000000000A1';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({minor: minor as MoneyDto['minor'], currency: RUB});

function z190Series(): DeferralSeriesSummary {
  return {
    snapshotId: 'snap_z190_1',
    currency: RUB,
    openingCash: rub('28000000'),
    futureOutflows: rub('47000000'),
    paidRPreserved: rub('7000000'),
    days: [
      {
        day: '2026-12-28',
        opening: rub('28000000'),
        netOutflow: rub('47000000'),
        closing: rub('-19000000'),
      },
    ],
    firstNegativeDay: '2026-12-28',
    firstNegativeClosing: rub('-19000000'),
    minDay: '2026-12-28',
    minClosing: rub('-19000000'),
    linkConfirmed: true,
  };
}

function makeCfoApi(): PersonaTransport {
  const dest: Destination = {
    role: 'cfo',
    title: 'Финансовый директор',
    screenKey: 'cfo',
    navSections: ['treasury', 'approvals', 'mgmt_pnl'],
    rowHeightPx: 40,
  };
  return {
    shell: async (): Promise<Navigation> => ({
      active: dest,
      destinations: [dest],
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
      permissionsVersion: 'p7',
    }),
    activate: async () => {},
    screen: async (): Promise<Page> =>
      ({
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        actorId: 'usr_cfo_a',
        role: 'cfo',
        permissionsVersion: 'p7',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-20T12:00:00Z',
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
                  {id: 'approvals', component: 'AfSection', label: 'Согласования'},
                  {id: 'mgmt_pnl', component: 'AfSection', label: 'Доходы и расходы'},
                ],
              },
            },
          },
        },
      }) as Page,
    search: async () => [],
    post: async () => {
      throw new Error('Unexpected post');
    },
  };
}

async function flush(ticks = 8): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

describe('cfoTreasuryDay (L24b / Z190)', () => {
  beforeEach(() => {
    window.history.replaceState({}, '', '/');
  });

  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
    window.history.replaceState({}, '', '/');
  });

  it('exposes aifina.cfo.treasury + open_day and empty-state step Выбрать дату', async () => {
    let refreshed = 0;
    const transport: DeferralTransportPort = {
      loadSeries: async () => {
        refreshed++;
        return z190Series();
      },
      submitRequest: async () => {
        throw new Error('view-only');
      },
      submitDecision: async () => {
        throw new Error('view-only');
      },
      lookupByAttemptKey: async () => null,
    };

    const permissions = {
      canViewDay: true,
      canRequestDeferral: false,
      canDecideDeferral: false,
      basisAccessible: true,
      policyEpoch: 7,
    };
    const scope: DeferralScope = {
      orgId: ORG_A,
      actorId: 'usr_cfo',
      roleId: 'cfo',
      permissions,
    };
    const ctrl = createCalendarDeferralController(transport, scope);
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfCalendarDeferralPanel, {
      controller: ctrl,
      permissions,
      showRequestAction: false,
    });
    app.mount(host);
    mountedApps.push({app, host});
    await flush();

    expect(host.querySelector('[data-af-screen-id="aifina.cfo.treasury"]')).not.toBeNull();
    const emptyBtn = host.querySelector<HTMLButtonElement>('[data-af-deferral-select-date]');
    expect(emptyBtn?.textContent).toBe('Выбрать дату');
    expect(emptyBtn?.getAttribute('data-af-action-id')).toBe('open_day');
    emptyBtn!.click();
    await flush();
    expect(refreshed).toBe(1);
    expect(host.querySelector('[data-af-deferral-series-after]')?.textContent).toContain('19');
  });

  it('renders aifina.cfo.treasury (not approvals/handoff) on real AfPersonaShell cfo/treasury route (L24b-01)', async () => {
    let refreshed = 0;
    const deferralTransport: DeferralTransportPort = {
      loadSeries: async () => {
        refreshed++;
        return z190Series();
      },
      submitRequest: async () => {
        throw new Error('view-only');
      },
      submitDecision: async () => {
        throw new Error('view-only');
      },
      lookupByAttemptKey: async () => null,
    };

    window.history.replaceState({}, '', '/?section=treasury');
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeCfoApi(),
      orgId: ORG_A,
      deferralTransport,
    });
    app.mount(host);
    mountedApps.push({app, host});
    await flush();

    // Must render aifina.cfo.treasury and NOT be hijacked by approvals or payment handoff.
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.approvals"]')).toBeNull();
    expect(host.querySelector('[data-af-budget-review-panel]')).toBeNull();
    expect(host.querySelector('[data-af-payment-handoff-panel]')).toBeNull();
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.treasury"]')).not.toBeNull();

    const emptyBtn = host.querySelector<HTMLButtonElement>('[data-af-deferral-select-date]');
    expect(emptyBtn?.textContent).toBe('Выбрать дату');
    expect(emptyBtn?.getAttribute('data-af-action-id')).toBe('open_day');
    emptyBtn!.click();
    await flush();
    expect(refreshed).toBe(1);
    expect(host.querySelector('[data-af-deferral-series-after]')?.textContent).toContain('19');

    // Switching to approvals shows aifina.cfo.approvals; switching back restores aifina.cfo.treasury.
    host.querySelector<HTMLButtonElement>('[data-af-section="approvals"]')!.click();
    await flush();
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.approvals"]')).not.toBeNull();

    host.querySelector<HTMLButtonElement>('[data-af-section="treasury"]')!.click();
    await flush();
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.approvals"]')).toBeNull();
    expect(host.querySelector('[data-af-screen-id="aifina.cfo.treasury"]')).not.toBeNull();
  });
});
