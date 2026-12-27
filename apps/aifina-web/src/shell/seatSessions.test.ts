// @vitest-environment happy-dom
import {createApp, nextTick, ref} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {PersonaProblem, type Destination, type Draft, type Page, type PersonaTransport} from './personaTransport';
import {SeatSessionsPanel} from './SeatSessionsPanel';
import {clearAllSeatSessionsStores} from './seatSessionsStore';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  createSeatLeaseApi,
  isSeatEvictFreed,
  isUnknownEvictOutcome,
  parseSeatEvictResult,
  type SeatEvictOptions,
  type SeatLeaseApi,
  type SeatLeaseGrant,
  type SeatSummary,
} from '../transport/seatLease';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const LEASE_1 = 'lse_01J00000000000000000000001';
const LEASE_2 = 'lse_01J00000000000000000000002';
const LEASE_3 = 'lse_01J00000000000000000000003';
const RECEIPT_1 = 'cmd_01J00000000000000000000001';
const SECRET_TOKEN = 'tok_s07b_secret_never_render';
const SECRET_SLOT_KEY = 'slot_secret_hash_never_render';
const SECRET_CTX_ID = 'ctx_secret_never_render';
const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};

function makeGrant(now: number, leaseId = LEASE_3, fencingSeq = 1): SeatLeaseGrant {
  return {
    leaseId,
    leaseToken: SECRET_TOKEN,
    fencingSeq,
    poolEpoch: 1,
    placementEpoch: 1,
    heartbeatAfterSec: 30,
    expiresAtSecs: now + 150,
  };
}

function makeDraft(orgId = ORG_A): Draft {
  return {
    id: 'doc_01J00000000000000000000001',
    orgId,
    cmdId: RECEIPT_1,
    revision: 1,
    idempotencyKey: 'idem-s07b-y5',
    date: '2026-04-15',
    number: 'Счёт S07b-01',
    ocrBoxes: [],
    lines: [{id: 'l1', amount: {minor: '12500', currency: 'RUB'}}],
    resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
  };
}

function makePage(draft: Draft): Page {
  return {
    orgId: draft.orgId,
    screen: fixture.chiefAccountant as unknown as Page['screen'],
    drafts: [draft],
    dimensions: [
      {warehouse: 'wh_1', variant: 'sku_1'},
      {warehouse: 'wh_2', variant: 'sku_2'},
    ],
  };
}

async function problem(status: number, code: string, requestId = 'req-s07b-1'): Promise<PersonaProblem> {
  return PersonaProblem.from(new Response(JSON.stringify({code, status}), {
    status,
    headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
  }));
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = '';
  clearAllSeatSessionsStores();
});

describe('S07b admin seat sessions and confirmed eviction', () => {
  it('strictly whitelists active summaries, strips secrets, and validates S07a eviction contract', async () => {
    expect(isSeatEvictFreed(parseSeatEvictResult({
      status: 'soft_evict_pending',
      clientGraceWindow: 900,
      fencingSeq: 1,
      released: false,
    }))).toBe(false);
    expect(isSeatEvictFreed(parseSeatEvictResult({
      status: 'evicted',
      clientGraceWindow: 0,
      fencingSeq: 2,
      released: false,
    }))).toBe(false);
    expect(isSeatEvictFreed(parseSeatEvictResult({
      status: 'released',
      clientGraceWindow: 0,
    }))).toBe(false);
    expect(isSeatEvictFreed(parseSeatEvictResult({
      status: 'evicted',
      clientGraceWindow: 0,
      fencingSeq: 2,
      released: true,
    }))).toBe(true);
    expect(() => parseSeatEvictResult({status: 'evicted', fencingSeq: -1})).toThrow(TypeError);
    expect(() => parseSeatEvictResult({status: 'evicted', released: 'yes'})).toThrow(TypeError);

    expect(isUnknownEvictOutcome(new TypeError('Failed to fetch'))).toBe(true);
    expect(isUnknownEvictOutcome(await problem(503, 'aifina.infra.upstream_unavailable'))).toBe(true);
    expect(isUnknownEvictOutcome(await problem(408, 'request_timeout'))).toBe(true);
    expect(isUnknownEvictOutcome(await problem(403, 'SEAT_LEASE_INVALID'))).toBe(false);
    expect(isUnknownEvictOutcome(await problem(409, 'SEAT_FENCING_MISMATCH'))).toBe(false);
    expect(isUnknownEvictOutcome(await problem(422, 'aifina.validation.invalid_payload'))).toBe(false);

    const now = Math.floor(Date.now() / 1000);
    const fetchMock = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) =>
      new Response(JSON.stringify([
        {
          leaseId: LEASE_1,
          clientKind: 'flutter_desktop',
          expiresAtSecs: now + 120,
          principalId: 'usr_01J00000000000000000000001',
          status: 'soft_evict_pending',
          fencingSeq: 3,
          evictionReason: 'admin_soft_evict',
          leaseToken: SECRET_TOKEN,
          slotKey: SECRET_SLOT_KEY,
          executionContextId: SECRET_CTX_ID,
        },
        {
          leaseId: LEASE_2,
          clientKind: 'web_browser',
          expiresAtSecs: now + 150,
          leaseToken: SECRET_TOKEN,
        },
      ]), {status: 200, headers: {'content-type': 'application/json'}}),
    );
    vi.stubGlobal('fetch', fetchMock);
    const api = createSeatLeaseApi();
    const rows = await api.active();
    expect(rows).toEqual([
      {
        leaseId: LEASE_1,
        clientKind: 'flutter_desktop',
        expiresAtSecs: now + 120,
        principalId: 'usr_01J00000000000000000000001',
        status: 'soft_evict_pending',
        fencingSeq: 3,
        evictionReason: 'admin_soft_evict',
      },
      {
        leaseId: LEASE_2,
        clientKind: 'web_browser',
        expiresAtSecs: now + 150,
      },
    ]);
    const serialized = JSON.stringify(rows);
    expect(serialized).not.toContain(SECRET_TOKEN);
    expect(serialized).not.toContain(SECRET_SLOT_KEY);
    expect(serialized).not.toContain(SECRET_CTX_ID);

    // Confirm wire body matches backend admission.rs (leaseId, expectedFencingSeq, confirm).
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({status: 'evicted', clientGraceWindow: 0, fencingSeq: 4, released: true}), {
        status: 200,
        headers: {'content-type': 'application/json'},
      }),
    );
    const ev = await api.evict!(LEASE_1, {expectedFencingSeq: 3, confirm: true});
    expect(ev).toEqual({status: 'evicted', clientGraceWindow: 0, fencingSeq: 4, released: true});
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe(
      JSON.stringify({confirm: true, expectedFencingSeq: 3, leaseId: LEASE_1}),
    );
  });

  it('separates own release from admin eviction and re-reads active list after each action', async () => {
    const now = Math.floor(Date.now() / 1000);
    let rows: SeatSummary[] = [
      {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120, principalId: 'usr_self', fencingSeq: 1},
      {leaseId: LEASE_2, clientKind: 'flutter_desktop', expiresAtSecs: now + 150, principalId: 'usr_other', fencingSeq: 5},
    ];
    const onReleaseOwn = vi.fn(async () => {
      rows = rows.filter(r => r.leaseId !== LEASE_1);
    });
    const evictCalls: Array<{leaseId: string; opts: SeatEvictOptions | AbortSignal | undefined}> = [];
    const active = vi.fn(async () => rows.map(r => ({...r})));
    const seats: SeatLeaseApi = {
      active,
      acquire: vi.fn(async () => makeGrant(now)),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
      evict: vi.fn(async (leaseId, opts) => {
        evictCalls.push({leaseId, opts});
        const o = opts && !(opts instanceof AbortSignal) ? opts : {};
        if (o.confirm) {
          rows = rows.filter(r => r.leaseId !== leaseId);
          return {status: 'evicted', clientGraceWindow: 0, fencingSeq: 6, released: true};
        }
        rows = rows.map(r => r.leaseId === leaseId
          ? {...r, status: 'soft_evict_pending', evictionReason: 'admin_soft_evict'}
          : r);
        return {status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: 5, released: false};
      }),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(SeatSessionsPanel, {
      seats,
      scopeKey: `${ORG_A}::instance_admin::inst_1`,
      ownLeaseId: LEASE_1,
      onReleaseOwn,
      activeOrgId: ORG_A,
      activeRole: 'instance_admin',
    });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-seat-row]').length).toBe(2));
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');
      expect(host.querySelector(`[data-af-seat-own-badge="${LEASE_1}"]`)).toBeTruthy();
      expect(host.querySelector(`[data-af-seat-evict-start="${LEASE_1}"]`)).toBeNull();
      expect(host.querySelector(`[data-af-seat-release-own="${LEASE_1}"]`)).toBeTruthy();
      expect(host.querySelector(`[data-af-seat-evict-start="${LEASE_2}"]`)).toBeTruthy();
      expect(host.textContent).toContain('usr_self');
      expect(host.textContent).toContain('usr_other');
      expect(host.textContent).toContain('Настольный клиент (flutter_desktop)');

      // Cancel confirmation returns focus to trigger button.
      const startBtn = host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_2}"]`)!;
      startBtn.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-cancel="${LEASE_2}"]`)!.click();
      await nextTick();
      expect(document.activeElement?.getAttribute('data-af-seat-evict-start')).toBe(LEASE_2);
      expect(evictCalls).toHaveLength(0);

      // Own release calls onReleaseOwn (NEVER admin evict!) and re-reads active().
      const activeBeforeRelease = active.mock.calls.length;
      host.querySelector<HTMLButtonElement>(`[data-af-seat-release-own="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-seat-row]').length).toBe(1));
      expect(onReleaseOwn).toHaveBeenCalledTimes(1);
      expect(evictCalls).toHaveLength(0);
      expect(active.mock.calls.length).toBeGreaterThan(activeBeforeRelease);
      expect(host.querySelector('[data-af-seat-sessions-notice="1"]')?.textContent).toContain('Своё место');

      // Admin step 1: soft evict keeps slot occupied (1) and sends confirm: false.
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_2}"]`)!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_2}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-seat-evict-confirm-final="${LEASE_2}"]`)).toBeTruthy());
      expect(evictCalls[0]).toEqual({leaseId: LEASE_2, opts: {confirm: false, expectedFencingSeq: 5}});
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 1');
      expect(host.textContent).toContain('soft_evict_pending');
      expect(host.textContent).toContain('не считается освобождением');

      // Admin step 2: confirm eviction sends expectedFencingSeq + confirm: true, then re-reads active().
      const activeBeforeConfirm = active.mock.calls.length;
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-confirm-final="${LEASE_2}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-seat-row]').length).toBe(0));
      expect(evictCalls[1]).toEqual({leaseId: LEASE_2, opts: {confirm: true, expectedFencingSeq: 5}});
      expect(active.mock.calls.length).toBeGreaterThan(activeBeforeConfirm);
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 0');
      expect(host.querySelector('[data-af-seat-sessions-notice="1"]')?.textContent).toContain('поколение 6');
    } finally {
      app.unmount();
    }
  });

  it('preserves pending/unknown eviction across unmount/remount, isolates org scopes, and handles 409/403/503', async () => {
    const now = Math.floor(Date.now() / 1000);
    let activeMode: 'both' | 'only2' | '403' | '503' = 'both';
    let evictBehavior: 'drop' | '409' | 'evicted' = 'drop';
    const evictSpy = vi.fn(async (_leaseId: string, _opts?: SeatEvictOptions | AbortSignal) => {
      if (evictBehavior === 'drop') throw new TypeError('Connection reset');
      if (evictBehavior === '409') throw await problem(409, 'SEAT_FENCING_MISMATCH', 'req-409');
      return {status: 'evicted', clientGraceWindow: 0, fencingSeq: 2, released: true};
    });
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => {
        if (activeMode === '403') throw await problem(403, 'SEAT_LEASE_INVALID', 'req-403-no-admin');
        if (activeMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', 'req-503-list');
        if (activeMode === 'only2') {
          return [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150}];
        }
        return [
          {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120, fencingSeq: 1},
          {leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150, fencingSeq: 1},
        ];
      }),
      acquire: vi.fn(async () => makeGrant(now)),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
      evict: evictSpy,
    };

    const scopeA = `${ORG_A}::instance_admin::inst_1`;
    const scopeB = `${ORG_B}::instance_admin::inst_1`;

    // 1. Lost evict response puts LEASE_1 into unknown_outcome without freeing slot or retrying.
    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(SeatSessionsPanel, {seats, scopeKey: scopeA, activeOrgId: ORG_A, activeRole: 'instance_admin'});
    app1.mount(host1);
    await vi.waitFor(() => expect(host1.querySelectorAll('[data-af-seat-row]').length).toBe(2));
    host1.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
    await nextTick();
    host1.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
    await vi.waitFor(() => expect(host1.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome'));
    expect(host1.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');
    expect(evictSpy).toHaveBeenCalledTimes(1);

    // 2. Unmount and remount panel (screen switch / resize / close+reopen): unknown_outcome SURVIVES, 0 duplicate evict calls!
    app1.unmount();
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(SeatSessionsPanel, {seats, scopeKey: scopeA, activeOrgId: ORG_A, activeRole: 'instance_admin'});
    app2.mount(host2);
    await vi.waitFor(() => expect(host2.querySelectorAll('[data-af-seat-row]').length).toBe(2));
    expect(host2.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome');
    expect(host2.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');
    expect(evictSpy).toHaveBeenCalledTimes(1);

    // 3. Re-read without admin authority (403) clears privileged rows, shows requestId, never claims freed.
    activeMode = '403';
    host2.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
    await vi.waitFor(() => expect(host2.querySelector('[data-af-seat-sessions-error="1"]')?.textContent).toContain('req-403-no-admin'));
    expect(host2.querySelectorAll('[data-af-seat-row]').length).toBe(0);
    expect(host2.textContent).toContain('Занятость не изменена');
    expect(host2.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome');
    app2.unmount();

    // 4. Org switch isolates pending state: ORG_B MUST NOT see ORG_A's unknown_outcome!
    activeMode = 'both';
    const scopeRef = ref(scopeB);
    const orgRef = ref(ORG_B);
    const host3 = document.createElement('div');
    document.body.append(host3);
    const app3 = createApp({
      setup: () => ({seats, scopeRef, orgRef}),
      components: {SeatSessionsPanel},
      template: '<SeatSessionsPanel :seats="seats" :scope-key="scopeRef" :active-org-id="orgRef" active-role="instance_admin" />',
    });
    app3.mount(host3);
    await vi.waitFor(() => expect(host3.querySelectorAll('[data-af-seat-row]').length).toBe(2));
    expect(host3.querySelector('[data-af-seat-soft-evict="1"]')).toBeNull();

    // 5. 409 SEAT_FENCING_MISMATCH keeps slot occupied and reports conflict.
    evictBehavior = '409';
    host3.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
    await nextTick();
    host3.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
    await vi.waitFor(() => expect(host3.querySelector('[data-af-seat-sessions-error="1"]')?.textContent).toContain('SEAT_FENCING_MISMATCH'));
    expect(host3.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');

    // 6. Confirmed eviction followed by failing active() re-read stays in awaiting_reread!
    evictBehavior = 'evicted';
    // Inject soft_evict_pending via server response before confirming.
    activeMode = 'both';
    host3.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
    await nextTick();
    activeMode = '503';
    host3.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
    await vi.waitFor(() => expect(host3.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('awaiting_reread'));
    expect(host3.querySelector('[data-af-seat-sessions-notice="1"]')?.textContent).toContain('повторное чтение списка не удалось');

    // Once active() succeeds without LEASE_1, awaiting_reread clears.
    activeMode = 'only2';
    host3.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
    await vi.waitFor(() => expect(host3.querySelectorAll('[data-af-seat-row]').length).toBe(1));
    expect(host3.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toBeNull();
    app3.unmount();
  });

  it('Y5 full client scenario: soft_evict_pending blocks 3rd client, confirmed eviction frees exactly 1 slot for single post', async () => {
    const now = Math.floor(Date.now() / 1000);
    const pool = new Map<string, {status: 'active' | 'soft_evict_pending'; fencingSeq: number; expiresAtSecs: number; clientKind: string}>([
      [LEASE_1, {status: 'active', fencingSeq: 1, expiresAtSecs: now + 120, clientKind: 'web_browser'}],
      [LEASE_2, {status: 'active', fencingSeq: 1, expiresAtSecs: now + 140, clientKind: 'flutter_desktop'}],
    ]);
    const cap = 2;
    const seats: SeatLeaseApi = {
      active: vi.fn(async () =>
        [...pool.entries()].map(([leaseId, s]) => ({
          leaseId,
          clientKind: s.clientKind,
          expiresAtSecs: s.expiresAtSecs,
          status: s.status,
          fencingSeq: s.fencingSeq,
          ...(s.status === 'soft_evict_pending' ? {evictionReason: 'admin_soft_evict'} : {}),
        })),
      ),
      acquire: vi.fn(async () => {
        if (pool.size >= cap) throw await problem(429, 'SEAT_POOL_EXHAUSTED', 'req-y5-full');
        pool.set(LEASE_3, {status: 'active', fencingSeq: 1, expiresAtSecs: now + 150, clientKind: 'web_browser'});
        return makeGrant(now, LEASE_3, 1);
      }),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
      evict: vi.fn(async (leaseId, opts) => {
        const entry = pool.get(leaseId);
        if (!entry) throw await problem(403, 'SEAT_LEASE_INVALID');
        const o = opts && !(opts instanceof AbortSignal) ? opts : {};
        if (o.expectedFencingSeq !== undefined && o.expectedFencingSeq !== entry.fencingSeq) {
          throw await problem(409, 'SEAT_FENCING_MISMATCH');
        }
        if (o.confirm) {
          pool.delete(leaseId);
          return {status: 'evicted', clientGraceWindow: 0, fencingSeq: entry.fencingSeq + 1, released: true};
        }
        entry.status = 'soft_evict_pending';
        return {status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: entry.fencingSeq, released: false};
      }),
    };

    const draft = makeDraft(ORG_A);
    const post = vi.fn(async () => ({aggregateId: draft.id, cmdReceiptId: RECEIPT_1, journalEntryId: 'jrn_01J00000000000000000000001'}));
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => []),
      post,
      seats,
    };

    const adminHost = document.createElement('div');
    const clientHost = document.createElement('div');
    document.body.append(adminHost, clientHost);
    const adminApp = createApp(SeatSessionsPanel, {seats, scopeKey: `${ORG_A}::instance_admin::y5`, activeOrgId: ORG_A, activeRole: 'instance_admin'});
    const clientApp = createApp(DetailSplitDocWorkbench, {page: makePage(draft), api, active: true, orgId: ORG_A, bookmark: () => {}});
    adminApp.mount(adminHost);
    clientApp.mount(clientHost);
    try {
      await vi.waitFor(() => expect(adminHost.querySelectorAll('[data-af-seat-row]').length).toBe(2));
      const postBtn = () => [...clientHost.querySelectorAll('button')].find(
        b => b.textContent === 'Post document' || b.textContent === 'Подтвердить проведение',
      )!;
      // 3rd client blocked at 2/2.
      postBtn().click();
      await vi.waitFor(() => expect(clientHost.querySelector('[data-af-seat-status="exhausted"]')).toBeTruthy());
      expect(post).not.toHaveBeenCalled();

      // Admin soft-evicts LEASE_1 -> still 2/2 occupied!
      adminHost.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
      await nextTick();
      adminHost.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(adminHost.querySelector(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeTruthy());
      expect(adminHost.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');

      // 3rd client STILL gets 429 during soft_evict_pending!
      const recoverBtn = () => [...clientHost.querySelectorAll('button')].find(
        b => b.textContent === 'Проверить место и обновить черновик',
      )!;
      recoverBtn().click();
      await vi.waitFor(() => expect(pool.size).toBe(2));
      await vi.waitFor(() => expect(clientHost.querySelector('[data-af-seat-status="exhausted"]')).toBeTruthy());
      expect(post).not.toHaveBeenCalled();

      // Admin confirms eviction -> re-read shows 1/2 occupied.
      adminHost.querySelector<HTMLButtonElement>(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(adminHost.querySelectorAll('[data-af-seat-row]').length).toBe(1));
      expect(adminHost.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 1');

      // 3rd client recovers, explicitly confirms, and posts EXACTLY ONCE.
      recoverBtn().click();
      await vi.waitFor(() => expect(clientHost.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('подтвердите проведение заново'));
      expect(post).not.toHaveBeenCalled();
      postBtn().click();
      await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(1));
      await vi.waitFor(() => expect(clientHost.textContent).toContain('POSTED'));
      expect(adminHost.textContent).not.toContain(SECRET_TOKEN);
      expect(clientHost.textContent).not.toContain(SECRET_TOKEN);
    } finally {
      adminApp.unmount();
      clientApp.unmount();
    }
  });

  it('S07b-B1: avoids zero-button deadlock after lost evict and active() reread (active status, omitted S07a status, soft_evict_pending, and awaiting_reread)', async () => {
    const now = Math.floor(Date.now() / 1000);
    type ListMode = 'active_seq1' | 'active_seq2' | 'omitted_status' | 'soft_pending' | 'only2';
    type EvictMode = 'drop' | 'soft' | 'evicted_keep' | 'evicted_remove';
    let listMode: ListMode = 'active_seq1';
    let evictMode: EvictMode = 'drop';
    let hasLease1 = true;
    const evictCalls: Array<{leaseId: string; opts: SeatEvictOptions | AbortSignal | undefined}> = [];

    const seats: SeatLeaseApi = {
      active: vi.fn(async () => {
        if (listMode === 'only2' || !hasLease1) {
          return [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150}];
        }
        if (listMode === 'active_seq1') {
          return [
            {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120, status: 'active', fencingSeq: 1},
            {leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150, status: 'active', fencingSeq: 1},
          ];
        }
        if (listMode === 'active_seq2') {
          return [
            {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120, status: 'active', fencingSeq: 2},
            {leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150, status: 'active', fencingSeq: 1},
          ];
        }
        if (listMode === 'soft_pending') {
          return [
            {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120, status: 'soft_evict_pending', fencingSeq: 2, evictionReason: 'admin_soft_evict'},
            {leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150, status: 'active', fencingSeq: 1},
          ];
        }
        // Live S07a backend shape: no status, no fencingSeq, no principalId, no evictionReason.
        return [
          {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120},
          {leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 150},
        ];
      }),
      acquire: vi.fn(async () => makeGrant(now)),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
      evict: vi.fn(async (leaseId, opts) => {
        evictCalls.push({leaseId, opts});
        if (evictMode === 'drop') throw new TypeError('Connection reset');
        if (evictMode === 'soft') {
          listMode = 'soft_pending';
          return {status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: 2, released: false};
        }
        if (evictMode === 'evicted_keep') {
          return {status: 'evicted', clientGraceWindow: 0, fencingSeq: 3, released: true};
        }
        hasLease1 = false;
        listMode = 'only2';
        return {status: 'evicted', clientGraceWindow: 0, fencingSeq: 4, released: true};
      }),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(SeatSessionsPanel, {
      seats,
      scopeKey: `${ORG_A}::instance_admin::b1`,
      activeOrgId: ORG_A,
      activeRole: 'instance_admin',
    });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-seat-row]').length).toBe(2));

      // 1. Lost evict -> unknown_outcome still exposes explicit «Подтвердить прекращение» (no zero-button deadlock).
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome'));
      expect(host.querySelector(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)?.textContent).toContain('Подтвердить прекращение');
      expect(evictCalls).toHaveLength(1);

      // 2. Re-read returns LEASE_1 with status === 'active' and fresh fencingSeq: 2.
      //    Panel clears stale unknown_outcome, shows factual active status and «Завершить сеанс» button, 0 auto-retries.
      listMode = 'active_seq2';
      host.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toBeNull());
      expect(host.querySelector(`[data-af-seat-row="${LEASE_1}"] [data-af-seat-row-status="active"]`)?.textContent).toContain('активен');
      expect(host.querySelector(`[data-af-seat-evict-start="${LEASE_1}"]`)?.textContent).toContain('Завершить сеанс');
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');
      expect(host.querySelector('[data-af-seat-sessions-notice="1"]')?.textContent).toContain('остаётся активным на сервере');
      expect(evictCalls).toHaveLength(1);

      // Repeating eviction uses the fresh server fencingSeq: 2.
      evictMode = 'drop';
      listMode = 'omitted_status';
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome'));
      expect(evictCalls[1]).toEqual({leaseId: LEASE_1, opts: {confirm: false, expectedFencingSeq: 2}});

      // 3. Re-read returns live S07a backend shape (NO status, NO fencingSeq):
      //    unknown_outcome stays visible (never falsely freed) AND «Подтвердить прекращение» (confirm: true) is available.
      const activeBeforeRecheck = vi.mocked(seats.active).mock.calls.length;
      host.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
      await vi.waitFor(() => expect(vi.mocked(seats.active).mock.calls.length).toBe(activeBeforeRecheck + 1));
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-recheck]')?.hasAttribute('disabled')).toBe(false));
      await nextTick();
      expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome');
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');
      expect(host.querySelector(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeTruthy();
      expect(evictCalls).toHaveLength(2);

      // 4. Re-read returns status === 'soft_evict_pending' -> transitions cleanly to soft_evict_pending with confirm button.
      listMode = 'soft_pending';
      host.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('soft_evict_pending'));
      expect(host.querySelector(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeTruthy();
      expect(evictCalls).toHaveLength(2);

      // 5. awaiting_reread when confirmed evict returns released: true but live S07a active() still lists LEASE_1 without status:
      //    keeps awaiting_reread, keeps occupied count at 2, and still exposes «Подтвердить прекращение» (confirm: true).
      evictMode = 'evicted_keep';
      listMode = 'omitted_status';
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('awaiting_reread'));
      expect(evictCalls[2]).toEqual({leaseId: LEASE_1, opts: {confirm: true, expectedFencingSeq: 2}});
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');
      expect(host.querySelector(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeTruthy();

      // 6. Clicking «Подтвердить прекращение» again sends confirm: true with fencingSeq: 3; once removed from active(), slot frees.
      evictMode = 'evicted_remove';
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-seat-row]').length).toBe(1));
      expect(evictCalls[3]).toEqual({leaseId: LEASE_1, opts: {confirm: true, expectedFencingSeq: 3}});
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 1');
      expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toBeNull();
    } finally {
      app.unmount();
    }
  });
});
