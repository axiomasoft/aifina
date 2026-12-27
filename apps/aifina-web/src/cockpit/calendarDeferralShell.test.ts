// @vitest-environment happy-dom
import http from 'node:http';
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Navigation, Page, PersonaTransport } from '../shell/personaTransport';
import {
  createHttpDeferralTransport,
  DEFERRAL_DECIDE_PATH,
  DEFERRALS_PATH,
  parseForecastSeries,
} from './calendarDeferralHttp';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

const OWNER_DEST: Destination = {
  role: 'owner',
  title: 'Владелец',
  screenKey: 'owner.cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
  permissionsVersion: 'p7',
};

const TREASURER_DEST: Destination = {
  role: 'bank_treasury_operator',
  title: 'Казначей',
  screenKey: 'treasury.calendar',
  navSections: ['treasury', 'calendar', 'statements', 'payment_drafts'],
  permissionsVersion: 'p7',
};

function makePage(orgId: string, role: string): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'Группа А' : 'Группа Б',
    actorId: role === 'owner' ? 'usr_owner_a' : 'usr_treasurer_a',
    period: '2026-12',
    freshness: '2026-12-20T12:00:00Z',
  };
}

function makeForecastSnapshot(orgId = ORG_A) {
  return {
    id: 'snap_z125_v1',
    orgId,
    permissionsVersion: 'p7',
    policyEpoch: 7,
    asOfDay: '2026-12-20',
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: rub('28000000'),
    ensUpcomingReserve: rub('0'),
    minBalance: { p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
    firstGapDays: ['2026-12-28', '2026-12-28', '2026-12-28'],
    dailySeries: [
      { day: '2026-12-28', p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
    ],
    narrativeSummaryRu: 'Кассовый разрыв 28 декабря',
    drilldownTrace: [
      { day: '2026-12-28', sourceId: 'pay_rent', reason: 'Аренда', contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') } },
      { day: '2026-12-28', sourceId: 'pay_supply', reason: 'Поставка', contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') } },
    ],
  };
}

function startLoopbackDeferralServer() {
  let dropNextPost = true;
  let rentDay = '2026-12-28';
  const recordsByAttempt = new Map<string, Record<string, unknown>>();
  const receivedBodies: Array<{ path: string; body: Record<string, unknown> }> = [];

  const server = http.createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk as Buffer);
    const rawBody = Buffer.concat(chunks).toString('utf8');
    const url = new URL(req.url ?? '/', 'http://127.0.0.1');
    const orgHeader = String(req.headers['x-aifina-org-id'] ?? ORG_A);

    const sendJson = (status: number, payload: unknown) => {
      res.writeHead(status, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(payload));
    };

    if (req.method === 'POST' && url.pathname === DEFERRALS_PATH) {
      const body = JSON.parse(rawBody) as Record<string, unknown>;
      receivedBodies.push({ path: url.pathname, body });
      const attemptKey = String(body['attemptKey'] ?? '');
      const rec = {
        deferralId: 'dfr_01JLOOPBACK0000000000000001',
        attemptKey,
        intentDigest: 'sha256:loopback',
        orgId: orgHeader,
        obligationId: body['obligationId'],
        originalDay: body['sourceDay'],
        requestedDay: body['requestedDay'],
        effectiveDay: body['sourceDay'],
        revision: 1,
        reason: body['reason'],
        snapshotId: body['snapshotId'],
        requestedRemainder: body['requestedRemainder'],
        currentRemainder: body['requestedRemainder'],
        latestSnapshotId: 'snap_z125_v1',
        requestedBy: 'usr_owner_a',
        decidedBy: null,
        decisionReason: null,
        status: 'PENDING_TREASURER',
        policyEpoch: 7,
        dateHistory: [
          { revision: 1, effectiveDay: body['sourceDay'], reason: 'original_schedule', actorId: 'usr_owner_a' },
        ],
      };
      recordsByAttempt.set(attemptKey, rec);
      if (dropNextPost) {
        dropNextPost = false;
        sendJson(503, { code: 'aifina.network.timeout', detail: 'Ответ потерян после фиксации', requestId: 'sup_loop_503' });
        return;
      }
      sendJson(201, { data: rec });
      return;
    }

    if (req.method === 'POST' && url.pathname === DEFERRAL_DECIDE_PATH) {
      const body = JSON.parse(rawBody) as Record<string, unknown>;
      receivedBodies.push({ path: url.pathname, body });
      const attemptKey = String(body['attemptKey'] ?? '');
      const existing = recordsByAttempt.get(attemptKey);
      if (!existing) {
        sendJson(404, { code: 'aifina.treasury.deferral_not_found', detail: 'not found' });
        return;
      }
      const approve = Boolean(body['approve']);
      if (approve) {
        rentDay = String(existing['requestedDay']);
      }
      const updated = {
        ...existing,
        effectiveDay: approve ? existing['requestedDay'] : existing['originalDay'],
        revision: 2,
        status: approve ? 'APPROVED' : 'REJECTED',
        decidedBy: 'usr_treasurer_a',
        decisionReason: body['decisionReason'],
      };
      recordsByAttempt.set(attemptKey, updated);
      sendJson(200, { data: updated });
      return;
    }

    if (req.method === 'GET' && url.pathname.startsWith('/api/v1/treasury/deferrals/')) {
      const key = decodeURIComponent(url.pathname.slice('/api/v1/treasury/deferrals/'.length));
      const existing = recordsByAttempt.get(key);
      if (!existing || existing['orgId'] !== orgHeader) {
        sendJson(200, { data: null });
        return;
      }
      sendJson(200, { data: existing });
      return;
    }

    if (req.method === 'GET' && url.pathname.startsWith('/api/v1/actions/') && url.pathname.endsWith('/result')) {
      const key = decodeURIComponent(url.pathname.slice('/api/v1/actions/'.length, -'/result'.length));
      const existing = recordsByAttempt.get(key);
      if (!existing || existing['orgId'] !== orgHeader) {
        sendJson(404, { code: 'aifina.action.not_found', detail: 'not found' });
        return;
      }
      sendJson(200, { data: { contractVersion: '1', attemptKey: key, result: existing } });
      return;
    }

    if (req.method === 'GET' && url.pathname === '/api/v1/treasury/forecast') {
      const moved = rentDay !== '2026-12-28';
      sendJson(200, {
        data: {
          id: moved ? 'snap_z125_v2' : 'snap_z125_v1',
          orgId: orgHeader,
          permissionsVersion: 'p7',
          policyEpoch: 7,
          freshness: '2026-12-20T23:59:59Z',
          asOfDay: '2026-12-20',
          horizonDays: 30,
          currency: 'RUB',
          freeCashB0: rub('28000000'),
          ensUpcomingReserve: rub('0'),
          minBalance: { p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
          firstGapDays: ['2026-12-28', '2026-12-28', '2026-12-28'],
          minimumDay: moved ? '2026-12-30' : '2026-12-28',
          dailySeries: moved
            ? [
                { day: '2026-12-28', p10: rub('-8000000'), p50: rub('-8000000'), p90: rub('-8000000') },
                { day: '2026-12-30', p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
              ]
            : [
                { day: '2026-12-28', p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
              ],
          narrativeSummaryRu: moved ? 'Первый разрыв 28 декабря, минимум 30 декабря' : 'Кассовый разрыв 28 декабря',
          drilldownTrace: [
            { day: '2026-12-20', sourceId: 'acc_01J00000000000000000000001', reason: 'operating_cash', contribution: { p10: rub('28000000'), p50: rub('28000000'), p90: rub('28000000') } },
            { day: rentDay, sourceId: 'pay_rent', reason: 'payment_request', contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') } },
            { day: '2026-12-28', sourceId: 'pay_supply', reason: 'payment_request', contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') } },
          ],
          gapCoverPlan: [],
        },
      });
      return;
    }

    sendJson(404, { code: 'not_found', detail: url.pathname });
  });

  return new Promise<{
    baseUrl: string;
    recordsByAttempt: Map<string, Record<string, unknown>>;
    receivedBodies: Array<{ path: string; body: Record<string, unknown> }>;
    close: () => Promise<void>;
  }>((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      const port = typeof addr === 'object' && addr ? addr.port : 0;
      resolve({
        baseUrl: `http://127.0.0.1:${port}`,
        recordsByAttempt,
        receivedBodies,
        close: () => new Promise<void>((res) => server.close(() => res())),
      });
    });
  });
}

async function flush() {
  for (let i = 0; i < 6; i++) {
    await nextTick();
    await new Promise((r) => setTimeout(r, 10));
  }
}

const cleanup: Array<() => Promise<void> | void> = [];
afterEach(async () => {
  while (cleanup.length > 0) await cleanup.pop()?.();
  window.history.replaceState({}, '', '/');
});

function nodeFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const url = new URL(String(input));
  const method = init?.method ?? 'GET';
  const hdrs: Record<string, string> = {};
  if (init?.headers) {
    new Headers(init.headers).forEach((v, k) => {
      hdrs[k] = v;
    });
  }
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: url.hostname,
        port: url.port,
        path: `${url.pathname}${url.search}`,
        method,
        headers: hdrs,
      },
      (res) => {
        const chunks: Buffer[] = [];
        res.on('data', (c: Buffer) => chunks.push(c));
        res.on('end', () => {
          const headers = new Headers();
          for (const [k, v] of Object.entries(res.headers)) {
            if (typeof v === 'string') headers.set(k, v);
            else if (Array.isArray(v)) headers.set(k, v.join(', '));
          }
          resolve(
            new Response(Buffer.concat(chunks).toString('utf8'), {
              status: res.statusCode ?? 200,
              headers,
            }),
          );
        });
      },
    );
    req.on('error', reject);
    if (init?.body) req.write(String(init.body));
    req.end();
  });
}

describe('B50b AfPersonaShell + real HTTP loopback integration (B50B-01, B50B-02)', () => {
  it('mounts deferral panel from AfCashDayPanel, recovers 503 via HTTP across remount, sends no hardcoded guard flags on approve', async () => {
    const srv = await startLoopbackDeferralServer();
    cleanup.push(srv.close);

    const transport = createHttpDeferralTransport({
      baseUrl: srv.baseUrl,
      asOfDay: () => '2026-12-20',
      fetchFn: nodeFetch,
    });

    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: OWNER_DEST,
        destinations: [OWNER_DEST, TREASURER_DEST],
        orgId: ORG_A,
        orgTitle: 'Группа А',
        actorId: 'usr_owner_a',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makePage(ORG_A, 'owner'),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
      loadForecastSnapshot: async () => makeForecastSnapshot(ORG_A) as unknown as Awaited<ReturnType<NonNullable<PersonaTransport['loadForecastSnapshot']>>>,
    };

    const host = document.createElement('div');
    document.body.append(host);
    // Open owner cash day deep-link (exact real Z125 entry path inside AfPersonaShell)
    window.history.replaceState(
      {},
      '',
      '/?day=2026-12-28&snapshotId=snap_z125_v1&asOfDay=2026-12-20&horizonDays=30&currency=RUB',
    );
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Группа А',
      deferralTransport: transport,
    });
    app.mount(host);
    const unmount = () => {
      app.unmount();
      host.remove();
    };
    cleanup.push(unmount);
    await flush();

    const ownerScope = {
      orgId: ORG_A,
      actorId: 'usr_owner_a',
      roleId: 'owner',
      permissions: { canViewDay: true, canRequestDeferral: true, canDecideDeferral: false, basisAccessible: true, policyEpoch: 7 },
    };
    const beforeSeries = await transport.loadSeries(ownerScope);
    expect(beforeSeries.snapshotId).toBe('snap_z125_v1');
    expect(beforeSeries.openingCash.minor).toBe('28000000');
    expect(beforeSeries.futureOutflows.minor).toBe('47000000');
    expect(beforeSeries.firstNegativeDay).toBe('2026-12-28');
    expect(beforeSeries.firstNegativeClosing?.minor).toBe('-19000000');
    expect(beforeSeries.minDay).toBe('2026-12-28');
    expect(beforeSeries.minClosing?.minor).toBe('-19000000');

    // Open owner cash section and request deferral directly from AfCashDayPanel
    const cashNav = host.querySelector<HTMLButtonElement>('[data-af-section="cash"]')
      ?? Array.from(host.querySelectorAll<HTMLButtonElement>('button')).find(
        (b) => b.textContent?.includes('Деньги'),
      );
    expect(cashNav).toBeDefined();
    cashNav!.click();
    await flush();

    // If owner cash day is not yet loaded, trigger the primary day action inside cash section
    if (!host.querySelector('[data-af-cash-request-deferral="0"]')) {
      const primaryBtn = host.querySelector<HTMLButtonElement>('[data-af-owner-primary]');
      primaryBtn?.click();
      await flush();
    }

    const reqBtn = host.querySelector<HTMLButtonElement>('[data-af-cash-request-deferral="0"]');
    if (!reqBtn) {
      throw new Error(`Missing reqBtn; cash view HTML=${host.querySelector('[data-af-owner-view="cash"]')?.outerHTML?.slice(0, 600) ?? host.innerHTML.slice(0, 600)}`);
    }
    expect(reqBtn).not.toBeNull();
    reqBtn!.click();
    await flush();

    // Deferral panel opens inside AfPersonaShell
    const panel = host.querySelector('[data-af-deferral-panel]');
    expect(panel).not.toBeNull();

    const reasonInput = host.querySelector<HTMLInputElement>('[data-af-deferral-reason]')!;
    reasonInput.value = 'Согласовано с арендодателем';
    reasonInput.dispatchEvent(new Event('input'));
    await nextTick();

    const submitBtn = host.querySelector<HTMLButtonElement>('[data-af-deferral-submit]')!;
    submitBtn.click();
    await flush();

    // Server dropped response with 503 after saving -> unknown_outcome
    expect(host.querySelector('[data-af-deferral-unknown-outcome]')).not.toBeNull();
    const attemptKey = host.querySelector('[data-af-deferral-pending-key]')?.textContent?.trim() ?? '';
    expect(attemptKey).toContain('def_pay_rent');
    expect(srv.recordsByAttempt.size).toBe(1);

    // Measure REAL wall-clock recovery over HTTP loopback
    const t0 = performance.now();
    const recoverBtn = host.querySelector<HTMLButtonElement>('[data-af-deferral-recover]')!;
    recoverBtn.click();
    await flush();
    const recoverySecs = Number(((performance.now() - t0) / 1000).toFixed(6));

    expect(host.querySelector('[data-af-deferral-status]')?.textContent).toContain('Ожидает решения');
    expect(srv.recordsByAttempt.size).toBe(1);

    // Switch to treasurer permissions in shell and approve — verify NO hardcoded guard flags sent
    unmount();
    const host2 = document.createElement('div');
    document.body.append(host2);
    window.history.replaceState({}, '', `/?day=2026-12-28&deferralAttemptKey=${encodeURIComponent(attemptKey)}`);
    const app2 = createApp(AfPersonaShell, {
      api: {
        ...api,
        shell: async (): Promise<Navigation> => ({
          active: TREASURER_DEST,
          destinations: [TREASURER_DEST],
          orgId: ORG_A,
          orgTitle: 'Группа А',
          actorId: 'usr_treasurer_a',
          period: '2026-12',
          freshness: '2026-12-20T12:00:00Z',
          permissionsVersion: 'p7',
        }),
        screen: async () => makePage(ORG_A, 'bank_treasury_operator'),
      },
      orgId: ORG_A,
      orgTitle: 'Группа А',
      deferralTransport: transport,
    });
    app2.mount(host2);
    cleanup.push(() => {
      app2.unmount();
      host2.remove();
    });
    await flush();

    expect(host2.querySelector('[data-af-deferral-server-guard-note]')).not.toBeNull();
    const decisionInput = host2.querySelector<HTMLInputElement>('[data-af-deferral-decision-input]')!;
    decisionInput.value = 'Одобрено по проверке БД';
    decisionInput.dispatchEvent(new Event('input'));
    await nextTick();
    host2.querySelector<HTMLButtonElement>('[data-af-deferral-approve]')!.click();
    await flush();

    const decideCall = srv.receivedBodies.find((b) => b.path === DEFERRAL_DECIDE_PATH);
    expect(decideCall).toBeDefined();
    expect(decideCall!.body).not.toHaveProperty('hasInFlightHandoff');
    expect(decideCall!.body).not.toHaveProperty('rescheduleAllowed');
    expect(decideCall!.body).not.toHaveProperty('executionLimitOk');
    expect(decideCall!.body).not.toHaveProperty('monthLimitTransferVerified');
    expect(host2.querySelector('[data-af-deferral-status]')?.textContent).toContain('Перенос согласован');
    expect(host2.querySelector('[data-af-deferral-effective-day]')?.textContent).toContain('30 декабря');

    const afterSeries = await transport.loadSeries(ownerScope);
    expect(afterSeries.snapshotId).toBe('snap_z125_v2');
    expect(afterSeries.openingCash.minor).toBe('28000000');
    expect(afterSeries.futureOutflows.minor).toBe('47000000');
    expect(afterSeries.firstNegativeDay).toBe('2026-12-28');
    expect(afterSeries.firstNegativeClosing?.minor).toBe('-8000000');
    expect(afterSeries.minDay).toBe('2026-12-30');
    expect(afterSeries.minClosing?.minor).toBe('-19000000');

    console.info(
      'B50B_SHELL_LOOPBACK_METRICS',
      JSON.stringify({
        recovery_secs_real_http: recoverySecs,
        effects_count: srv.recordsByAttempt.size,
        decide_body_keys: Object.keys(decideCall!.body).sort(),
        before_first_gap: [beforeSeries.firstNegativeDay, beforeSeries.firstNegativeClosing?.minor],
        after_first_gap: [afterSeries.firstNegativeDay, afterSeries.firstNegativeClosing?.minor],
        after_min: [afterSeries.minDay, afterSeries.minClosing?.minor],
      }),
    );
  });

  it('parseForecastSeries matches live aifina-api DTO, handles inflows, and rejects legacy openingCash/movements shape', () => {
    const parsed = parseForecastSeries(
      {
        id: 'snp_01JREALDTO0000000000000001',
        currency: 'RUB',
        freeCashB0: rub('28000000'),
        drilldownTrace: [
          { day: '2026-12-20', sourceId: 'acc_1', reason: 'operating_cash', contribution: { p10: rub('28000000'), p50: rub('28000000'), p90: rub('28000000') } },
          { day: '2026-12-20', sourceId: 'acc_2', reason: 'art76_freeze', contribution: { p10: rub('0'), p50: rub('0'), p90: rub('0') } },
          { day: '2026-12-28', sourceId: 'pay_supply', reason: 'payment_request', contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') } },
          { day: '2026-12-29', sourceId: 'doc_ar', reason: 'ar_collection', contribution: { p10: rub('5000000'), p50: rub('5000000'), p90: rub('5000000') } },
          { day: '2026-12-30', sourceId: 'pay_rent', reason: 'payment_request', contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') } },
        ],
      },
      RUB,
    );
    expect(parsed.snapshotId).toBe('snp_01JREALDTO0000000000000001');
    expect(parsed.openingCash.minor).toBe('28000000');
    expect(parsed.futureOutflows.minor).toBe('47000000');
    expect(parsed.firstNegativeDay).toBe('2026-12-28');
    expect(parsed.firstNegativeClosing?.minor).toBe('-8000000');
    expect(parsed.minDay).toBe('2026-12-30');
    expect(parsed.minClosing?.minor).toBe('-14000000');

    // Legacy synthetic shape MUST fail loudly instead of silently returning an empty series.
    expect(() =>
      parseForecastSeries(
        {
          snapshotId: 'legacy',
          currency: 'RUB',
          openingCash: rub('28000000'),
          movements: [{ id: 'pay_rent', label: 'Аренда', day: '2026-12-28', amount: rub('11000000') }],
        },
        RUB,
      ),
    ).toThrow(/missing_freeCashB0/);

    expect(() =>
      parseForecastSeries({ id: 'bad', currency: 'RUB', freeCashB0: rub('28000000') }, RUB),
    ).toThrow(/missing_drilldownTrace/);
  });

  it('lookupByAttemptKey falls back to B46b /api/v1/actions/{attemptKey}/result and rejects wrong orgId', async () => {
    const srv = await startLoopbackDeferralServer();
    cleanup.push(srv.close);

    // Seed an org_b record and verify org_a cannot read it (fail-closed)
    srv.recordsByAttempt.set('att_action_only', {
      deferralId: 'dfr_01JACTION0000000000000001',
      attemptKey: 'att_action_only',
      intentDigest: 'sha256:act',
      orgId: ORG_B,
      obligationId: 'pay_rent',
      originalDay: '2026-12-28',
      requestedDay: '2026-12-30',
      effectiveDay: '2026-12-28',
      revision: 1,
      reason: 'org_b only',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
      requestedBy: 'usr_owner_b',
      decidedBy: null,
      decisionReason: null,
      status: 'PENDING_TREASURER',
      policyEpoch: 7,
      dateHistory: [],
    });

    const transport = createHttpDeferralTransport({
      baseUrl: srv.baseUrl,
      fetchFn: nodeFetch,
    });
    const denied = await transport.lookupByAttemptKey(
      {
        orgId: ORG_A,
        actorId: 'usr_owner_a',
        roleId: 'owner',
        permissions: { canViewDay: true, canRequestDeferral: true, canDecideDeferral: false, basisAccessible: true, policyEpoch: 7 },
      },
      'att_action_only',
    );
    expect(denied).toBeNull();
  });

  it('B65B-SHELL-02 mounts AfCalendarDeferralPanel for cfo (Z139/Z140) with request-only SoD and route restore', async () => {
    const srv = await startLoopbackDeferralServer();
    cleanup.push(srv.close);

    const cfoDest: Destination = {
      role: 'cfo',
      title: 'Финансовый директор',
      screenKey: 'cfo.treasury',
      navSections: ['treasury', 'bdds', 'approvals', 'calendar'],
      permissionsVersion: 'p7',
    };
    const transport = createHttpDeferralTransport({
      baseUrl: srv.baseUrl,
      fetchFn: nodeFetch,
    });
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        destinations: [cfoDest],
        active: cfoDest,
        orgId: ORG_A,
        orgTitle: 'Группа А',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makePage(ORG_A, 'cfo'),
      search: async () => [],
      post: async () => ({ aggregateId: 'noop', cmdReceiptId: 'rcp_noop' }),
    };

    // Seed an active pending deferral on the server and restore via route as CFO
    srv.recordsByAttempt.set('att_cfo_z139', {
      deferralId: 'dfr_01JCFOZ139000000000000001',
      attemptKey: 'att_cfo_z139',
      intentDigest: 'sha256:cfo_z139',
      orgId: ORG_A,
      obligationId: 'pay_rent',
      originalDay: '2026-12-28',
      requestedDay: '2026-12-30',
      effectiveDay: '2026-12-28',
      revision: 1,
      reason: 'Перенос аренды на 30 декабря',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
      currentRemainder: rub('11000000'),
      latestSnapshotId: 'snap_z125_v1',
      requestedBy: 'usr_cfo_a',
      decidedBy: null,
      decisionReason: null,
      status: 'PENDING_TREASURER',
      policyEpoch: 7,
      dateHistory: [
        { revision: 1, effectiveDay: '2026-12-28', reason: 'original_schedule', actorId: 'usr_cfo_a' },
      ],
    });
    window.history.replaceState({}, '', '/?deferralAttemptKey=att_cfo_z139');

    const root = document.createElement('div');
    document.body.appendChild(root);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      deferralTransport: transport,
    });
    app.mount(root);
    cleanup.push(() => {
      app.unmount();
      root.remove();
    });
    await flush();

    // Panel MUST mount for CFO via route restore and show the pending deferral record
    const panel = root.querySelector('[data-af-deferral-panel]');
    expect(panel).not.toBeNull();
    expect(root.querySelector('[data-af-deferral-attempt-key]')?.textContent).toBe('att_cfo_z139');
    expect(root.querySelector('[data-af-deferral-dates]')?.textContent).toContain('28 декабря');
    // SoD: CFO can request/view, NOT decide (no treasurer actions / approve / reject)
    expect(root.querySelector('[data-af-deferral-treasurer-actions]')).toBeNull();
    expect(root.querySelector('[data-af-deferral-approve]')).toBeNull();
    expect(root.querySelector('[data-af-deferral-reject]')).toBeNull();

    // Revoke basis permission (Z140) -> panel still mounts for CFO without treasurer decide actions
    app.unmount();
    root.innerHTML = '';
    const revokedApp = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      deferralTransport: transport,
      deferralPermissions: {
        canViewDay: true,
        canRequestDeferral: true,
        canDecideDeferral: false,
        basisAccessible: false,
        policyEpoch: 8,
      },
    });
    revokedApp.mount(root);
    cleanup.push(() => {
      revokedApp.unmount();
    });
    await flush();
    expect(root.querySelector('[data-af-deferral-panel]')).not.toBeNull();
    expect(root.querySelector('[data-af-deferral-treasurer-actions]')).toBeNull();
    expect(root.querySelector('[data-af-deferral-approve]')).toBeNull();
  });
});
