// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import TrialBalance, {type OsvRow} from './TrialBalance.vue';

function money(minor: string, currency = 'RUB') {
  return {minor, currency};
}

function makeRows(count: number, offset = 0, targetPos = 81): OsvRow[] {
  return Array.from({length: count}, (_, i) => {
    const pos = offset + i + 1;
    const accountId = `acc_01J000000000000000000${String(pos).padStart(5, '0')}`;
    const isTarget = pos === targetPos;
    const turnover = isTarget ? '34050' : '100';
    return {
      accountId,
      sortKey: `wm1/2026-10-01/2026-10-31/0/RSBU/RUB/${accountId}`,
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

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json', ...headers},
  });
}

const ACC_81 = `acc_01J00000000000000000000081`;

describe('F13 TrialBalance paged OSV v2 and drilldown return (K13, K14)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('allows exactly 80 rows in v1, rejects 81 rows in v1, and loads 80 + 80 + 1 = 161 rows in v2 with row 81 = 340,50 RUB', async () => {
    // 1) Legacy v1 succeeds on boundary of exactly 80 rows.
    const rows80 = makeRows(80, 0, 80);
    vi.stubGlobal('fetch', vi.fn(async () => jsonResponse({
      data: {
        pinnedWatermark: '100',
        pageVersion: 'v1',
        bookCode: 'RSBU',
        currency: 'RUB',
        period: {start: '2026-10-01', end: '2026-10-31'},
        totalRows: 80,
        rows: rows80,
      },
      meta: {nextCursor: null},
    })));
    const host80 = document.createElement('div');
    document.body.append(host80);
    const app80 = createApp(TrialBalance, {
      pageVersion: 'v1',
      initialBookCode: 'RSBU',
      initialCurrency: 'RUB',
      initialStart: '2026-10-01',
      initialEnd: '2026-10-31',
    });
    app80.mount(host80);
    try {
      host80.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => {
        expect(host80.querySelectorAll('[data-af-osv-row]')).toHaveLength(80);
      });
      expect(host80.querySelector('[data-af-osv-error]')).toBeNull();
    } finally {
      app80.unmount();
      host80.remove();
    }

    // 2) Legacy v1 rejects 81 rows.
    vi.stubGlobal('fetch', vi.fn(async () => jsonResponse(
      {code: 'aifina.analytics.invalid_report', detail: 'report exceeds requested limit (81 > 80); switch to pageVersion "v2"'},
      422,
      {'x-request-id': 'req_osv_v1_81'},
    )));
    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(TrialBalance, {
      pageVersion: 'v1',
      initialBookCode: 'RSBU',
      initialCurrency: 'RUB',
      initialStart: '2026-10-01',
      initialEnd: '2026-10-31',
    });
    app1.mount(host1);
    try {
      host1.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => {
        expect(host1.querySelector('[data-af-osv-error="legacy_limit"]')?.textContent).toContain('80');
      });
    } finally {
      app1.unmount();
      host1.remove();
    }

    // 2) Paged v2 loads 80 + 80 + 1 = 161 rows with cursor chaining.
    const allRows = makeRows(161, 0, 81);
    const cursorsSeen: (string | undefined)[] = [];
    vi.stubGlobal('fetch', vi.fn(async (_url: RequestInfo | URL, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body)) as { cursor?: string; filters: { pageVersion?: string } };
      expect(body.filters.pageVersion).toBe('v2');
      cursorsSeen.push(body.cursor);
      const slice = !body.cursor
        ? {rows: allRows.slice(0, 80), nextCursor: 'cur_80'}
        : body.cursor === 'cur_80'
          ? {rows: allRows.slice(80, 160), nextCursor: 'cur_160'}
          : {rows: allRows.slice(160, 161), nextCursor: null};
      return jsonResponse({
        data: {
          pinnedWatermark: '101',
          pageVersion: 'v2',
          bookCode: 'RSBU',
          currency: 'RUB',
          period: {start: '2026-10-01', end: '2026-10-31'},
          totalRows: 161,
          rows: slice.rows,
          totals: {
            openingDr: money('0'),
            openingCr: money('0'),
            turnoverDr: money('50050'),
            turnoverCr: money('0'),
            closingDr: money('50050'),
            closingCr: money('0'),
          },
        },
        meta: {nextCursor: slice.nextCursor},
      });
    }));

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(TrialBalance, {
      initialBookCode: 'RSBU',
      initialCurrency: 'RUB',
      initialStart: '2026-10-01',
      initialEnd: '2026-10-31',
    });
    app.mount(host);
    try {
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(80);
      });
      host.querySelector<HTMLButtonElement>('[data-af-osv-load-all]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(161);
      });
      expect(cursorsSeen).toEqual([undefined, 'cur_80', 'cur_160']);
      const row81 = host.querySelector(`[data-af-osv-row="${ACC_81}"]`)!;
      expect(row81.textContent).toContain('0,00 RUB');
      expect(row81.textContent).toContain('340,50 RUB');
      expect(host.querySelector('[data-af-osv-meta]')?.textContent).toContain('161 из 161');
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('drills from row 81 debit side, loads real document via API, restores same/updated snapshot, and hides detail on 403 at returnToOsv and openDocument (K14)', async () => {
    const allRows = makeRows(161, 0, 81);
    let watermark = '101';
    let denyReturn = false;
    let denyDocument = false;
    const drillPayloads: Record<string, unknown>[] = [];
    const docUrls: string[] = [];

    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/docs/primary/')) {
        docUrls.push(url);
        if (denyDocument) {
          return jsonResponse({code: 'aifina.authz.forbidden'}, 403, {'x-request-id': 'req_doc_403'});
        }
        return jsonResponse({
          header: {
            id: 'doc_01J00000000000000000000081',
            economic_date: '2026-10-15',
            totals: {gross: money('34050')},
          },
          lines: [],
        });
      }
      const body = JSON.parse(String(init?.body)) as {
        viewKey: string;
        cursor?: string;
        filters: Record<string, unknown>;
      };
      if (denyReturn) {
        return jsonResponse({code: 'aifina.authz.forbidden'}, 403, {'x-request-id': 'req_osv_403'});
      }
      if (body.viewKey === 'reports.drilldown') {
        drillPayloads.push(body.filters);
        return jsonResponse({
          data: {
            pinnedWatermark: watermark,
            rows: [{
              lineId: 'ln_1',
              entryId: 'jrn_01J00000000000000000000081',
              documentId: 'doc_01J00000000000000000000081',
              accountId: ACC_81,
              occurredOn: '2026-10-15',
              side: 'debit',
              amount: money('34050'),
            }],
          },
          meta: {nextCursor: null},
        });
      }
      const slice = !body.cursor
        ? {rows: allRows.slice(0, 80), nextCursor: 'cur_80'}
        : body.cursor === 'cur_80'
          ? {rows: allRows.slice(80, 160), nextCursor: 'cur_160'}
          : {rows: allRows.slice(160, 161), nextCursor: null};
      return jsonResponse({
        data: {
          pinnedWatermark: watermark,
          pageVersion: 'v2',
          bookCode: 'RSBU',
          currency: 'RUB',
          period: {start: '2026-10-01', end: '2026-10-31'},
          totalRows: 161,
          rows: slice.rows,
        },
        meta: {nextCursor: slice.nextCursor},
      });
    }));

    const host = document.createElement('div');
    document.body.append(host);
    const onOpenDocument = vi.fn();
    const app = createApp(TrialBalance, {
      initialBookCode: 'RSBU',
      initialCurrency: 'RUB',
      initialStart: '2026-10-01',
      initialEnd: '2026-10-31',
      onOpenDocument,
    });
    app.mount(host);
    try {
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(80));
      host.querySelector<HTMLButtonElement>('[data-af-osv-next]')!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(160));

      // Drill into row 81 debit side -> verify strict Filters (no unknown `side` field).
      host.querySelector<HTMLButtonElement>(`[data-af-osv-drill="${ACC_81}:debit"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-osv-drilldown]')).toBeTruthy());
      expect(drillPayloads[0]).toEqual({
        bookCode: 'RSBU',
        currency: 'RUB',
        period: {start: '2026-10-01', end: '2026-10-31'},
        accountId: ACC_81,
        pinnedWatermark: '101',
        token: 'tok_dr_81',
      });

      // Open document -> fetches real /api/v1/docs/primary/{docId}, emits event, and shows document view.
      host.querySelector<HTMLButtonElement>('[data-af-osv-open-doc="doc_01J00000000000000000000081"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-osv-document]')).toBeTruthy());
      expect(docUrls).toEqual(['/api/v1/docs/primary/doc_01J00000000000000000000081']);
      expect(onOpenDocument).toHaveBeenCalledWith('doc_01J00000000000000000000081', {
        accountId: ACC_81,
        entryId: 'jrn_01J00000000000000000000081',
        bookCode: 'RSBU',
        side: 'debit',
      });

      // 1) Return on SAME snapshot -> restores row 81 highlight and period.
      host.querySelector<HTMLButtonElement>('[data-af-osv-return]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector(`[data-af-osv-row="${ACC_81}"][data-af-osv-highlighted="true"]`)).toBeTruthy();
      });
      expect(host.querySelector('[data-af-osv-notice]')?.textContent).toContain('Восстановлена позиция');

      // 2) Return after snapshot change -> re-locates row 81 with update notice.
      watermark = '202';
      host.querySelector<HTMLButtonElement>(`[data-af-osv-drill="${ACC_81}:debit"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-osv-drilldown]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-osv-return]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-osv-notice]')?.textContent).toContain('Снимок отчёта обновлён (202)');
      });
      expect(host.querySelector(`[data-af-osv-row="${ACC_81}"][data-af-osv-highlighted="true"]`)).toBeTruthy();

      // 3) Return from opened document after access revocation (403 on returnToOsv!) -> hides all restricted data.
      host.querySelector<HTMLButtonElement>(`[data-af-osv-drill="${ACC_81}:debit"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-osv-drilldown]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-osv-open-doc="doc_01J00000000000000000000081"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-osv-document]')).toBeTruthy());
      denyReturn = true;
      host.querySelector<HTMLButtonElement>('[data-af-osv-return]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-osv-error="forbidden"]')?.textContent).toContain('req_osv_403');
      });
      expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(0);
      expect(host.querySelector('[data-af-osv-drilldown]')).toBeNull();
      expect(host.querySelector('[data-af-osv-document]')).toBeNull();
      expect(host.textContent).not.toContain('340,50 RUB');

      // 4) Document access revoked (403 on GET /api/v1/docs/primary/{docId}) -> never renders local stub.
      denyReturn = false;
      denyDocument = true;
      host.querySelector<HTMLButtonElement>('[data-af-osv-submit]')!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(80));
      host.querySelector<HTMLButtonElement>('[data-af-osv-next]')!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(160));
      host.querySelector<HTMLButtonElement>(`[data-af-osv-drill="${ACC_81}:debit"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-osv-drilldown]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-osv-open-doc="doc_01J00000000000000000000081"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-osv-error="forbidden"]')?.textContent).toContain('req_doc_403');
      });
      expect(host.querySelector('[data-af-osv-document]')).toBeNull();
      expect(host.querySelector('[data-af-osv-drilldown]')).toBeNull();
      expect(host.querySelectorAll('[data-af-osv-row]')).toHaveLength(0);
      expect(host.textContent).not.toContain('340,50 RUB');
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
