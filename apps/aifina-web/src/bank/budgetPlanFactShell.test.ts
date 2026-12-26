// @vitest-environment happy-dom
import http from 'node:http';
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Navigation, Page, PersonaTransport } from '../shell/personaTransport';
import {
  BDDS_LIMITS_PATH,
  BDDS_PUBLISH_PATH,
  createHttpBudgetPlanFactTransport,
} from './budgetPlanFactHttp';
import { createBudgetPlanFactController } from './budgetPlanFact';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const LIMIT_Q = 'lim_01J0000000000000000000000Q';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

const CFO_DEST: Destination = {
  role: 'cfo',
  title: 'Финансовый директор',
  screenKey: 'studio.cfo_workspace',
  navSections: ['treasury', 'bdds', 'consolidation', 'approvals'],
  permissionsVersion: 'p7',
};

function makeCfoPage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'Группа А' : 'Группа Б',
    actorId: 'usr_cfo_a',
    period: '2026-12',
    freshness: '2026-12-20T12:00:00Z',
  };
}

function startLoopbackPlanServer(opts: { empty?: boolean; dropNextPublish?: boolean } = {}) {
  let dropNextPublish = opts.dropNextPublish ?? false;
  const revisions: Array<Record<string, unknown>> = [];
  const byAttempt = new Map<string, Record<string, unknown>>();

  if (!opts.empty) {
    const dec = {
      orgId: ORG_A,
      revisionId: 'brv_01JDEC00000000000000000001',
      revisionNo: 1,
      periodMonth: '2026-12',
      articleId: LIMIT_Q,
      articleTitle: 'Статья Q',
      planLimit: rub('10000000'),
      confirmedFact: rub('6000000'),
      reservedAmount: rub('0'),
      policy: 'SIGNAL',
      executionPolicy: 'BLOCKING_ESCALATE',
      authorPrincipalId: 'usr_cfo_a',
      basisRef: 'Утверждение декабря v1',
      periodStartDay: '2026-12-01',
      periodEndDay: '2026-12-31',
      publishedAtMs: 1796115600000,
      attemptKey: 'att_dec_v1',
      factBasis: [
        { basisId: 'doc_fact_1', label: 'Подтверждённый расход', amount: rub('6000000'), confirmedAt: '2026-12-20' },
      ],
    };
    revisions.push(dec);
    byAttempt.set('att_dec_v1', dec);
  }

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

    if (req.method === 'GET' && url.pathname === BDDS_LIMITS_PATH) {
      sendJson(200, { data: [{ id: LIMIT_Q, currency: 'RUB' }] });
      return;
    }

    if (req.method === 'GET' && url.pathname.endsWith('/history')) {
      const orgRevs = revisions.filter((r) => r['orgId'] === orgHeader);
      sendJson(200, {
        data: {
          orgId: orgHeader,
          limitId: LIMIT_Q,
          currency: 'RUB',
          revisions: orgRevs,
          counters: { executed: rub('6000000'), requestReserved: rub('0') },
        },
      });
      return;
    }

    if (req.method === 'POST' && url.pathname === BDDS_PUBLISH_PATH) {
      const body = JSON.parse(rawBody) as Record<string, unknown>;
      const attemptKey = String(body['attemptKey'] ?? '');
      const saved = {
        orgId: orgHeader,
        revisionId: `brv_${attemptKey}`,
        revisionNo: revisions.length + 1,
        periodMonth: body['periodMonth'],
        articleId: body['articleId'],
        articleTitle: 'Статья Q',
        planLimit: body['limit'],
        confirmedFact: rub('0'),
        reservedAmount: rub('0'),
        policy: body['policy'],
        executionPolicy: body['executionPolicy'],
        authorPrincipalId: 'usr_cfo_a',
        basisRef: body['basisRef'],
        periodStartDay: body['periodStartDay'],
        periodEndDay: body['periodEndDay'],
        publishedAtMs: Date.now(),
        attemptKey,
        factBasis: [],
      };
      revisions.unshift(saved);
      byAttempt.set(attemptKey, saved);
      if (dropNextPublish) {
        dropNextPublish = false;
        sendJson(503, { code: 'aifina.network.dropped', detail: 'Публикация прервалась после фиксации', requestId: 'sup_b47_loop' });
        return;
      }
      sendJson(201, { data: saved });
      return;
    }

    if (req.method === 'GET' && url.pathname.startsWith('/api/v1/actions/') && url.pathname.endsWith('/result')) {
      const key = decodeURIComponent(url.pathname.slice('/api/v1/actions/'.length, -'/result'.length));
      const found = byAttempt.get(key);
      if (!found) {
        sendJson(404, { code: 'aifina.action.not_found', detail: 'not found' });
        return;
      }
      // Deliberately return the record's true orgId so client-side fail-closed guard is tested too.
      sendJson(200, { data: { contractVersion: '1', orgId: found['orgId'], attemptKey: key, result: found } });
      return;
    }

    sendJson(404, { code: 'not_found', detail: url.pathname });
  });

  return new Promise<{
    baseUrl: string;
    revisions: Array<Record<string, unknown>>;
    byAttempt: Map<string, Record<string, unknown>>;
    close: () => Promise<void>;
  }>((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      const port = typeof addr === 'object' && addr ? addr.port : 0;
      resolve({
        baseUrl: `http://127.0.0.1:${port}`,
        revisions,
        byAttempt,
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

describe('B47b AfPersonaShell + real HTTP loopback integration (B47B-01, B47B-02)', () => {
  it('mounts AfBudgetPlanFactPanel in AfPersonaShell for cfo bdds, enables publish on empty DB, recovers 503 via real HTTP', async () => {
    const srv = await startLoopbackPlanServer({ empty: true, dropNextPublish: true });
    cleanup.push(srv.close);

    const transport = createHttpBudgetPlanFactTransport({
      baseUrl: srv.baseUrl,
      limitId: () => LIMIT_Q,
      fetchFn: nodeFetch,
    });

    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: CFO_DEST,
        destinations: [CFO_DEST],
        orgId: ORG_A,
        orgTitle: 'Группа А',
        actorId: 'usr_cfo_a',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makeCfoPage(ORG_A),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Группа А',
      budgetPlanFactTransport: transport,
      budgetPlanFactAllowedPeriods: ['2026-12', '2027-01'],
      budgetPlanFactPublishDraft: () => ({
        attemptKey: 'att_jan_v2_loop',
        period: '2027-01',
        articleId: LIMIT_Q,
        articleTitle: 'Статья Q',
        expectedVersionNo: 0,
        planAmount: rub('12000000'),
        requestPolicy: 'BLOCKING_ESCALATE',
        executionPolicy: 'BLOCKING_ESCALATE',
        basisSummary: 'Первая публикация января v2',
        validFrom: '2027-01-01',
        validTo: '2027-01-31',
      }),
    });
    app.mount(host);
    cleanup.push(() => {
      app.unmount();
      host.remove();
    });
    await flush();

    // Navigate to bdds section
    const bddsNav = host.querySelector<HTMLButtonElement>('[data-af-section="bdds"]')
      ?? Array.from(host.querySelectorAll<HTMLButtonElement>('button')).find(
        (b) => b.textContent?.includes('БДДС'),
      );
    expect(bddsNav).toBeDefined();
    bddsNav!.click();
    await flush();

    expect(host.querySelector('[data-af-plan-fact-panel]')).not.toBeNull();
    expect(host.querySelector('[data-af-plan-empty]')).not.toBeNull();
    // B47B-02: publish button MUST be visible on empty DB for authorized v1 CFO!
    const pubBtn = host.querySelector<HTMLButtonElement>('[data-af-plan-publish-btn]');
    expect(pubBtn).not.toBeNull();
    pubBtn!.click();
    await flush();

    expect(host.querySelector('[data-af-plan-unknown-outcome]')).not.toBeNull();
    expect(srv.revisions.length).toBe(1);

    const t0 = performance.now();
    host.querySelector<HTMLButtonElement>('[data-af-plan-recover]')!.click();
    await flush();
    const recoverySecs = Number(((performance.now() - t0) / 1000).toFixed(6));

    expect(host.querySelector('[data-af-plan-period-version]')?.textContent).toContain('2027-01');
    expect(host.querySelector('[data-af-plan-publish-btn]')).toBeNull(); // no re-prompt after publish!
    expect(srv.revisions.length).toBe(1);

    console.info(
      'B47B_SHELL_LOOPBACK_METRICS',
      JSON.stringify({
        recovery_secs_real_http: recoverySecs,
        effects_count: srv.revisions.length,
        empty_db_publish_visible: true,
      }),
    );
  });

  it('rejects cross-org recovered revision fail-closed (B47B-02)', async () => {
    const srv = await startLoopbackPlanServer({ empty: false });
    cleanup.push(srv.close);

    srv.byAttempt.set('att_foreign_org', {
      orgId: ORG_B,
      revisionId: 'brv_foreign',
      revisionNo: 1,
      periodMonth: '2026-12',
      articleId: LIMIT_Q,
      articleTitle: 'Чужая статья',
      planLimit: rub('99999999'),
      confirmedFact: rub('0'),
      reservedAmount: rub('0'),
      policy: 'SIGNAL',
      executionPolicy: 'SIGNAL',
      authorPrincipalId: 'usr_cfo_b',
      basisRef: 'org_b secret',
      periodStartDay: '2026-12-01',
      periodEndDay: '2026-12-31',
      publishedAtMs: Date.now(),
      attemptKey: 'att_foreign_org',
      factBasis: [],
    });

    const ctrl = createBudgetPlanFactController(
      createHttpBudgetPlanFactTransport({
        baseUrl: srv.baseUrl,
        limitId: () => LIMIT_Q,
        fetchFn: nodeFetch,
      }),
      {
      orgId: ORG_A,
      actorId: 'usr_cfo_a',
      roleId: 'cfo',
      canRead: true,
      canPublish: true,
      policyEpoch: 7,
      allowedPeriods: ['2026-12'],
      clientVersion: '1.0',
    });

    const result = await ctrl.recoverByAttemptKey('att_foreign_org');
    expect(result).toBeNull();
    expect(ctrl.phase.value).toBe('denied');
    expect(ctrl.activeRevision.value).toBeNull();
    expect(ctrl.focusReturnKey.value).toBe('');
  });
});
