// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, describe, expect, it} from 'vitest';
import {AfCalendarDeferralPanel} from '../cockpit/AfCalendarDeferralPanel';
import {
  createCalendarDeferralController,
  type DeferralScope,
  type DeferralSeriesSummary,
  type DeferralTransportPort,
} from '../cockpit/calendarDeferral';
import type {CurrencyCode, MoneyDto} from '../transport/apiClient';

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

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

describe('cfoTreasuryDay (L24b / Z190)', () => {
  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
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
});
