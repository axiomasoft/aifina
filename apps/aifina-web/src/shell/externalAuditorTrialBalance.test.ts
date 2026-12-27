// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const ACC_81 = 'acc_01J00000000000000000000081';
const BASE_SECS = 1_796_000_000;
const EXPIRY_T = BASE_SECS + 60;

const AUDITOR: Destination = {
  role: 'external_auditor',
  title: 'External Auditor Read-Only',
  screenKey: 'external_auditor',
  navSections: ['trial_balance', 'primary_docs', 'tax_registers', 'audit_trail'],
};

const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};

function money(minor: string, currency = 'RUB') {
  return {minor, currency};
}

function makeRows(count: number, offset = 0, targetPos = 81) {
  return Array.from({length: count}, (_, i) => {
    const pos = offset + i + 1;
    const accountId = `acc_01J000000000000000000${String(pos).padStart(5, '0')}`;
    const isTarget = pos === targetPos;
    const turnover = isTarget ? '34050' : '100';
    return {
      accountId,
      sortKey: `wm1/2026-12-01/2026-12-31/0/RSBU/RUB/${accountId}`,
      openingDr: money('0'),
      openingCr: money('0'),
      turnoverDr: money(turnover),
      turnoverCr: money('0'),
      closingDr: money(turnover),
      closingCr: money('0'),
      debitToken: `tok_dr_${pos}`,
      creditToken: `tok_cr_${pos}`,
    };
  });
}

function makeAuditorPage(opts: {
  orgId?: string;
  validToSecs?: number;
  serverTimeSecs?: number;
  permissionsVersion?: string;
} = {}): Page {
  return {
    orgId: opts.orgId ?? ORG_A,
    orgTitle: opts.orgId === ORG_B ? 'ООО «Берег»' : 'ООО «Север»',
    role: 'external_auditor',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    ...(opts.validToSecs !== undefined ? {validToSecs: opts.validToSecs} : {}),
    ...(opts.serverTimeSecs !== undefined ? {serverTimeSecs: opts.serverTimeSecs} : {}),
    ...(opts.permissionsVersion !== undefined ? {permissionsVersion: opts.permissionsVersion} : {}),
    screen: {
      document: {
        formKey: 'external_auditor',
        version: 1,
        schemaSha256: '0'.repeat(64),
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'external_auditor',
          title: 'External Auditor Read-Only',
          root: {
            component: 'AfPage',
            id: 'page_root',
            children: [],
          },
        },
      },
      bindings: {},
    } as unknown as Page['screen'],
  };
}

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json', ...headers},
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('L61b external_auditor trial_balance in AfPersonaShell (Z227)', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/?role=external_auditor');
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
  });

  it('Z227: opens ОСВ, shows row 81 = 340,50 RUB for Dec, denies Jan, hides totals/continuation/link when delayed Dec continuation arrives at T even with same p7', async () => {
    let nowMs = BASE_SECS * 1000;
    const allDecRows = makeRows(161, 0, 81);
    const delayedPage2 = deferred<Response>();
    const requestLog: Array<{ period: { start: string; end: string }; cursor?: string }> = [];

    vi.stubGlobal('fetch', vi.fn(async (_url: RequestInfo | URL, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body)) as {
        viewKey: string;
        cursor?: string;
        filters: { period: { start: string; end: string } };
      };
      requestLog.push({period: body.filters.period, ...(body.cursor ? {cursor: body.cursor} : {})});
      if (body.filters.period.start.startsWith('2027-01')) {
        return jsonResponse(
          {code: 'aifina.auth.permission_denied', detail: 'January outside audit period'},
          403,
          {'x-request-id': 'req_jan_403'},
        );
      }
      if (!body.cursor) {
        return jsonResponse({
          data: {
            pinnedWatermark: 'wm1',
            pageVersion: 'v2',
            bookCode: 'RSBU',
            currency: 'RUB',
            period: {start: '2026-12-01', end: '2026-12-31'},
            totalRows: 161,
            rows: allDecRows.slice(0, 80),
            totals: {
              openingDr: money('0'),
              openingCr: money('0'),
              turnoverDr: money('50050'),
              turnoverCr: money('0'),
              closingDr: money('50050'),
              closingCr: money('0'),
            },
          },
          meta: {nextCursor: 'cur_dec_80'},
        });
      }
      return delayedPage2.promise;
    }));

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: AUDITOR,
        destinations: [AUDITOR],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeAuditorPage({
        validToSecs: EXPIRY_T,
        serverTimeSecs: BASE_SECS,
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      clock: () => nowMs,
    });
    app.mount(host);
    try {
      await flush();

      // Verify Russian menu label "ОСВ" and read-only access metadata.
      const navButtons = Array.from(host.querySelectorAll('nav button'));
      expect(navButtons.some(b => b.textContent?.trim() === 'ОСВ')).toBe(true);
      expect(host.querySelector('[data-af-osv-access-meta]')?.textContent).toContain('только чтение');
      expect(host.querySelector('[data-af-osv-access-meta]')?.textContent).toContain('Доступ до:');

      // Request December RSBU OSV (before T).
      const bookInput = host.querySelector<HTMLInputElement>('[data-af-osv-book]')!;
      const curInput = host.querySelector<HTMLInputElement>('[data-af-osv-currency]')!;
      const startInput = host.querySelector<HTMLInputElement>('[data-af-osv-start]')!;
      const endInput = host.querySelector<HTMLInputElement>('[data-af-osv-end]')!;
      bookInput.value = 'RSBU';
      bookInput.dispatchEvent(new Event('input', {bubbles: true}));
      curInput.value = 'RUB';
      curInput.dispatchEvent(new Event('input', {bubbles: true}));
      startInput.value = '2026-12-01';
      startInput.dispatchEvent(new Event('input', {bubbles: true}));
      endInput.value = '2026-12-31';
      endInput.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();

      await vi.waitFor(() => {
        expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(80);
      });
      expect(host.querySelector('[data-af-osv-totals]')).toBeTruthy();
      expect(host.querySelector('[data-af-osv-next]')).toBeTruthy();

      // Start delayed continuation for December (row 81 = 34050 kop).
      host.querySelector<HTMLButtonElement>('[data-af-osv-next]')!.click();
      await flush(3);

      // Advance clock to T (expiry) and resolve delayed December continuation with SAME p7.
      nowMs = EXPIRY_T * 1000;
      delayedPage2.resolve(jsonResponse({
        data: {
          pinnedWatermark: 'wm1',
          pageVersion: 'v2',
          bookCode: 'RSBU',
          currency: 'RUB',
          period: {start: '2026-12-01', end: '2026-12-31'},
          totalRows: 161,
          rows: allDecRows.slice(80, 160),
          totals: {
            openingDr: money('0'),
            openingCr: money('0'),
            turnoverDr: money('50050'),
            turnoverCr: money('0'),
            closingDr: money('50050'),
            closingCr: money('0'),
          },
        },
        meta: {nextCursor: 'cur_dec_160'},
      }));
      await flush();

      // At T, totals, continuation button, rows, and drilldown links MUST all be hidden even with same p7.
      expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(0);
      expect(host.querySelector('[data-af-osv-totals]')).toBeNull();
      expect(host.querySelector('[data-af-osv-next]')).toBeNull();
      expect(host.querySelector(`[data-af-osv-drill="${ACC_81}:debit"]`)).toBeNull();
      expect(host.textContent).not.toContain('340,50 RUB');
      expect(host.textContent).not.toContain(ACC_81);
      // Help remains accessible after lock.
      expect(host.querySelector('[data-af-error-help-btn]') ?? host.querySelector('[data-af-help-toggle]')).toBeTruthy();

      // Verify January request returns 403 and also keeps restricted data hidden (fresh mount before T).
      app.unmount();
      host.innerHTML = '';
      nowMs = BASE_SECS * 1000;
      const app2 = createApp(AfPersonaShell, {
        api,
        orgId: ORG_A,
        clock: () => nowMs,
      });
      app2.mount(host);
      await flush();

      // First verify row 81 = 340,50 RUB IS visible in December before T when page 2 arrives in time.
      const decPage2 = deferred<Response>();
      vi.stubGlobal('fetch', vi.fn(async (_url: RequestInfo | URL, init?: RequestInit) => {
        const body = JSON.parse(String(init?.body)) as {
          cursor?: string;
          filters: { period: { start: string; end: string } };
        };
        if (body.filters.period.start.startsWith('2027-01')) {
          return jsonResponse(
            {code: 'aifina.auth.permission_denied', detail: 'January outside audit period'},
            403,
            {'x-request-id': 'req_jan_403'},
          );
        }
        if (!body.cursor) {
          return jsonResponse({
            data: {
              pinnedWatermark: 'wm1',
              pageVersion: 'v2',
              bookCode: 'RSBU',
              currency: 'RUB',
              period: {start: '2026-12-01', end: '2026-12-31'},
              totalRows: 161,
              rows: allDecRows.slice(0, 80),
            },
            meta: {nextCursor: 'cur_dec_80'},
          });
        }
        return decPage2.promise;
      }));
      const s2 = host.querySelector<HTMLInputElement>('[data-af-osv-start]')!;
      const e2 = host.querySelector<HTMLInputElement>('[data-af-osv-end]')!;
      const b2 = host.querySelector<HTMLInputElement>('[data-af-osv-book]')!;
      const c2 = host.querySelector<HTMLInputElement>('[data-af-osv-currency]')!;
      b2.value = 'RSBU';
      b2.dispatchEvent(new Event('input', {bubbles: true}));
      c2.value = 'RUB';
      c2.dispatchEvent(new Event('input', {bubbles: true}));
      s2.value = '2026-12-01';
      s2.dispatchEvent(new Event('input', {bubbles: true}));
      e2.value = '2026-12-31';
      e2.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(80));
      host.querySelector<HTMLButtonElement>('[data-af-osv-next]')!.click();
      decPage2.resolve(jsonResponse({
        data: {
          pinnedWatermark: 'wm1',
          pageVersion: 'v2',
          bookCode: 'RSBU',
          currency: 'RUB',
          period: {start: '2026-12-01', end: '2026-12-31'},
          totalRows: 161,
          rows: allDecRows.slice(80, 160),
        },
        meta: {nextCursor: 'cur_dec_160'},
      }));
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(160));
      expect(host.querySelector(`[data-af-osv-row="${ACC_81}"]`)?.textContent).toContain('340,50 RUB');

      // Now request January -> denied (403), all December data cleared immediately.
      s2.value = '2027-01-01';
      s2.dispatchEvent(new Event('input', {bubbles: true}));
      e2.value = '2027-01-31';
      e2.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.textContent).not.toContain('340,50 RUB');
        expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(0);
      });
      app2.unmount();
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('shows empty-period CTA, focuses start date, clears stale data on role switch, and restores URL section on popstate/visibilitychange', async () => {
    const fetchMock = vi.fn(async () => jsonResponse({
      data: {
        pinnedWatermark: 'wm2',
        pageVersion: 'v2',
        bookCode: 'RSBU',
        currency: 'RUB',
        period: {start: '2026-11-01', end: '2026-11-30'},
        totalRows: 0,
        rows: [],
      },
      meta: {nextCursor: null},
    }));
    vi.stubGlobal('fetch', fetchMock);

    let perms = 'p7';
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: AUDITOR,
        destinations: [AUDITOR, CHIEF],
        permissionsVersion: perms,
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async (key: string) => {
        if (key === 'studio.chief_workbench') {
          return {
            orgId: ORG_A,
            role: 'chief_accountant',
            permissionsVersion: perms,
            screen: {
              document: {
                formKey: 'studio.chief_workbench',
                version: 1,
                schemaSha256: '0'.repeat(64),
                schemaJson: {
                  schemaVersion: 'aifina.ui/v2',
                  schemaId: 'studio.chief_workbench',
                  title: 'Chief',
                  root: {component: 'AfPage', id: 'page_root', children: []},
                },
              },
              bindings: {},
            } as unknown as Page['screen'],
          };
        }
        return makeAuditorPage({
          validToSecs: EXPIRY_T,
          serverTimeSecs: BASE_SECS,
          permissionsVersion: perms,
        });
      }),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      clock: () => BASE_SECS * 1000,
    });
    app.mount(host);
    try {
      await flush();

      // Empty complete response -> shows "Выбрать доступный период" and focuses start date input.
      const b = host.querySelector<HTMLInputElement>('[data-af-osv-book]')!;
      const c = host.querySelector<HTMLInputElement>('[data-af-osv-currency]')!;
      const s = host.querySelector<HTMLInputElement>('[data-af-osv-start]')!;
      const e = host.querySelector<HTMLInputElement>('[data-af-osv-end]')!;
      b.value = 'RSBU';
      b.dispatchEvent(new Event('input', {bubbles: true}));
      c.value = 'RUB';
      c.dispatchEvent(new Event('input', {bubbles: true}));
      s.value = '2026-11-01';
      s.dispatchEvent(new Event('input', {bubbles: true}));
      e.value = '2026-11-30';
      e.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();

      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-osv-empty]')).toBeTruthy();
      });
      const chooseBtn = host.querySelector<HTMLButtonElement>('[data-af-osv-choose-period]')!;
      expect(chooseBtn.textContent).toContain('Выбрать доступный период');
      chooseBtn.click();
      expect(document.activeElement).toBe(s);

      // Navigate to primary_docs via menu updates URL ?section=primary_docs.
      const docBtn = Array.from(host.querySelectorAll<HTMLButtonElement>('nav button')).find(x => x.textContent?.trim() === 'Документы');
      docBtn?.click();
      await flush();
      expect(new URLSearchParams(window.location.search).get('section')).toBe('primary_docs');

      // Back to trial_balance via popstate restores ОСВ.
      window.history.replaceState(null, '', '/?role=external_auditor&section=trial_balance');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      expect(host.querySelector('[data-af-trial-balance]')).toBeTruthy();

      // Sleeping tab (hidden -> visible) locks view until re-verified; under p8 no stale data shown.
      perms = 'p8';
      Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'hidden'});
      document.dispatchEvent(new Event('visibilitychange'));
      await flush();
      expect(host.querySelector('[data-af-trial-balance]')).toBeNull();

      Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'visible'});
      document.dispatchEvent(new Event('visibilitychange'));
      await flush();
      expect(api.shell).toHaveBeenCalledTimes(3);
      expect(host.querySelector('[data-af-osv-empty]')).toBeNull();
    } finally {
      Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'visible'});
      app.unmount();
      host.remove();
    }
  });
});
