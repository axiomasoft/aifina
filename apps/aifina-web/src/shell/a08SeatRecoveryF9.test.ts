// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {
  createSeatLeaseManager,
  type SeatLeaseApi,
  type SeatLeaseGrant,
  type SeatSummary,
} from '../transport/seatLease';
import {
  type ChannelLike,
  type LockManagerLike,
} from '../transport/seatTabCoordinator';
import {clearAllStoredAttempts} from '../workbench/postAttempts';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ACTOR_A = 'act_01J00000000000000000000001';
const ACTOR_B = 'act_01J00000000000000000000002';
const DOC_17 = 'doc_01J00000000000000000000017';
const LEASE_1 = 'lse_01J00000000000000000000001';
const LEASE_2 = 'lse_01J00000000000000000000002';
const RECEIPT_1 = 'cmd_01J00000000000000000000001';
const SECRET_TOKEN = 'tok_secret_a08_never_leak_to_dom_or_storage';

const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};

function makeDraft(revision = 1, orgId = ORG_A): Draft {
  return {
    id: DOC_17,
    orgId,
    cmdId: RECEIPT_1,
    revision,
    idempotencyKey: `idem-a08-r${revision}`,
    date: '2026-12-20',
    number: 'Счёт А-17',
    ocrBoxes: [],
    lines: [{id: 'l1', amount: {minor: '125000', currency: 'RUB'}}],
    resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
  };
}

function makePage(draft: Draft): Page {
  return {
    orgId: draft.orgId,
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts: [draft],
    queueCount: 1,
    queueComplete: true,
    dimensions: [
      {warehouse: 'wh_1', variant: 'sku_1'},
      {warehouse: 'wh_2', variant: 'sku_2'},
    ],
  };
}

function makeGrant(overrides: Partial<SeatLeaseGrant> = {}): SeatLeaseGrant {
  const now = Math.floor(Date.now() / 1000);
  return {
    leaseId: LEASE_1,
    leaseToken: SECRET_TOKEN,
    fencingSeq: 1,
    poolEpoch: 1,
    placementEpoch: 1,
    heartbeatAfterSec: 10,
    expiresAtSecs: now + 120,
    ...overrides,
  };
}

async function problem(status: number, code: string, requestId = 'req-a08-1'): Promise<PersonaProblem> {
  return PersonaProblem.from(new Response(JSON.stringify({code, status}), {
    status,
    headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
  }));
}

function createFakeBus() {
  const listeners = new Map<string, Set<(ev: MessageEvent<unknown>) => void>>();
  return (name: string): ChannelLike => {
    const set = listeners.get(name) ?? new Set();
    listeners.set(name, set);
    const local = new Set<(ev: MessageEvent<unknown>) => void>();
    return {
      postMessage(message) {
        for (const fn of [...set]) {
          if (!local.has(fn)) fn({data: message} as MessageEvent<unknown>);
        }
      },
      addEventListener(_type, listener) {
        set.add(listener);
        local.add(listener);
      },
      removeEventListener(_type, listener) {
        set.delete(listener);
        local.delete(listener);
      },
      close() {
        for (const fn of local) set.delete(fn);
        local.clear();
      },
    };
  };
}

function createSerialLocks(): LockManagerLike {
  let chain: Promise<unknown> = Promise.resolve();
  return {
    request<T>(_name: string, fn: () => Promise<T>): Promise<T> {
      const next = chain.then(fn, fn);
      chain = next.then(() => undefined, () => undefined);
      return next;
    },
  };
}

function makeFakePool(maxSeats: number) {
  let seq = 0;
  let now = Math.floor(Date.now() / 1000);
  const byCtx = new Map<string, SeatLeaseGrant>();
  const ctxByLease = new Map<string, string>();
  let failHeartbeat: PersonaProblem | null = null;
  let failActive: PersonaProblem | null = null;
  let failAcquire: PersonaProblem | null = null;
  const acquireCalls: string[] = [];
  const releaseCalls: string[] = [];

  const api: SeatLeaseApi = {
    active: vi.fn(async (): Promise<SeatSummary[]> => {
      if (failActive) throw failActive;
      const out: SeatSummary[] = [];
      for (const g of byCtx.values()) {
        if (g.expiresAtSecs > now) {
          out.push({leaseId: g.leaseId, clientKind: 'web_browser', expiresAtSecs: g.expiresAtSecs, fencingSeq: g.fencingSeq});
        }
      }
      return out;
    }),
    acquire: vi.fn(async (executionContextId: string): Promise<SeatLeaseGrant> => {
      acquireCalls.push(executionContextId);
      if (failAcquire) throw failAcquire;
      const existing = byCtx.get(executionContextId);
      if (existing && existing.expiresAtSecs > now) {
        const renewed = {...existing, fencingSeq: existing.fencingSeq + 1, expiresAtSecs: now + 120};
        byCtx.set(executionContextId, renewed);
        return renewed;
      }
      const activeCount = [...byCtx.values()].filter(g => g.expiresAtSecs > now).length;
      if (activeCount >= maxSeats) {
        throw await problem(429, 'SEAT_POOL_EXHAUSTED', 'req-pool-full');
      }
      seq++;
      const leaseId = seq === 1 ? LEASE_1 : LEASE_2;
      const grant = makeGrant({leaseId, fencingSeq: 1, expiresAtSecs: now + 120});
      byCtx.set(executionContextId, grant);
      ctxByLease.set(leaseId, executionContextId);
      return grant;
    }),
    heartbeat: vi.fn(async (grant: SeatLeaseGrant): Promise<SeatLeaseGrant> => {
      if (failHeartbeat) throw failHeartbeat;
      const ctx = ctxByLease.get(grant.leaseId);
      const live = ctx ? byCtx.get(ctx) : undefined;
      if (!ctx || !live || live.expiresAtSecs <= now || live.fencingSeq !== grant.fencingSeq) {
        throw await problem(403, 'SEAT_LEASE_INVALID', 'req-hb-invalid');
      }
      const renewed = {...live, expiresAtSecs: now + 120};
      byCtx.set(ctx, renewed);
      return renewed;
    }),
    release: vi.fn(async (grant: SeatLeaseGrant): Promise<void> => {
      releaseCalls.push(grant.leaseId);
      const ctx = ctxByLease.get(grant.leaseId);
      if (ctx) {
        byCtx.delete(ctx);
        ctxByLease.delete(grant.leaseId);
      }
    }),
  };

  return {
    api,
    acquireCalls,
    releaseCalls,
    setNow: (t: number) => { now = t; },
    getNow: () => now,
    activeCount: () => [...byCtx.values()].filter(g => g.expiresAtSecs > now).length,
    setFailHeartbeat: (p: PersonaProblem | null) => { failHeartbeat = p; },
    setFailActive: (p: PersonaProblem | null) => { failActive = p; },
    setFailAcquire: (p: PersonaProblem | null) => { failAcquire = p; },
    evictAll: () => { byCtx.clear(); ctxByLease.clear(); },
    occupyExternal: (ctx: string, leaseId = LEASE_2) => {
      const g = makeGrant({leaseId, expiresAtSecs: now + 90});
      byCtx.set(ctx, g);
      ctxByLease.set(leaseId, ctx);
    },
  };
}

function createInMemoryStorage(): Storage {
  const data = new Map<string, string>();
  return {
    get length() { return data.size; },
    clear: () => { data.clear(); },
    getItem: key => data.get(key) ?? null,
    key: idx => [...data.keys()][idx] ?? null,
    removeItem: key => { data.delete(key); },
    setItem: (key, value) => { data.set(key, String(value)); },
  };
}

let testStorage: Storage | null = null;

beforeEach(() => {
  testStorage = createInMemoryStorage();
  vi.stubGlobal('localStorage', testStorage);
});

afterEach(() => {
  document.body.innerHTML = '';
  testStorage?.clear();
  try { sessionStorage?.clear(); } catch { /* ignore */ }
  clearAllStoredAttempts();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('A08 F9 seat loss, two-tab sharing, unreachable server, and draft recovery', () => {
  it('shares a single seat between two tabs of the same (orgId, actorId), hands off on close, and isolates a second employee', async () => {
    const pool = makeFakePool(1);
    const busFactory = createFakeBus();
    class TestBC {
      private inner: ChannelLike;
      constructor(name: string) { this.inner = busFactory(name); }
      postMessage(m: unknown) { this.inner.postMessage(m); }
      addEventListener(t: 'message', l: (ev: MessageEvent<unknown>) => void) { this.inner.addEventListener(t, l); }
      removeEventListener(t: 'message', l: (ev: MessageEvent<unknown>) => void) { this.inner.removeEventListener(t, l); }
      close() { this.inner.close(); }
    }
    vi.stubGlobal('BroadcastChannel', TestBC);
    Object.defineProperty(globalThis.navigator, 'locks', {configurable: true, value: createSerialLocks()});

    const tab1 = createSeatLeaseManager({api: pool.api, scopeKey: `${ORG_A}::${ACTOR_A}`, nowSecs: pool.getNow});
    const tab2 = createSeatLeaseManager({api: pool.api, scopeKey: `${ORG_A}::${ACTOR_A}`, nowSecs: pool.getNow});
    const empB = createSeatLeaseManager({api: pool.api, scopeKey: `${ORG_A}::${ACTOR_B}`, nowSecs: pool.getNow});

    // Two tabs of the same employee acquire concurrently -> only ONE seat acquired, ZERO lease tokens in storage!
    expect(tab1.executionContextId).toBe(tab2.executionContextId);
    expect(empB.executionContextId).not.toBe(tab1.executionContextId);

    const [g1, g2] = await Promise.all([tab1.acquire(), tab2.acquire()]);
    expect(g1.leaseId).toBe(g2.leaseId);
    expect(pool.acquireCalls).toHaveLength(1);
    expect(pool.activeCount()).toBe(1);
    expect(JSON.stringify(testStorage ? Object.fromEntries(Array.from({length: testStorage.length}, (_, i) => {
      const k = testStorage!.key(i)!;
      return [k, testStorage!.getItem(k)];
    })) : {})).not.toContain(SECRET_TOKEN);

    // Second employee in the same org MUST NOT share employee A's seat and gets 429 on the last seat.
    await expect(empB.acquire()).rejects.toMatchObject({code: 'SEAT_POOL_EXHAUSTED'});
    expect(pool.activeCount()).toBe(1);

    // Closing tab 1 hands off ownership to tab 2 WITHOUT releasing the server lease.
    await tab1.release({force: false});
    expect(pool.releaseCalls).toHaveLength(0);
    expect(pool.activeCount()).toBe(1);
    expect(tab2.hasActiveGrant()).toBe(true);

    // Closing the last tab (tab 2) releases the seat cleanly on the server.
    await tab2.release({force: false});
    expect(pool.releaseCalls).toHaveLength(1);
    expect(pool.activeCount()).toBe(0);
  });

  it('refreshes occupancy on heartbeat failure and never treats an unreachable server as freed', async () => {
    const pool = makeFakePool(1);
    const updates: string[] = [];
    const manager = createSeatLeaseManager({
      api: pool.api,
      nowSecs: pool.getNow,
      onChange: s => updates.push(`${s.status}:${s.occupancyKnown}:${s.occupancyError}:${s.occupiedCount}`),
    });
    await manager.acquire();
    expect(pool.activeCount()).toBe(1);

    // Case 1: Heartbeat fails with 503 BEFORE expiry, while active() IS reachable and shows 1 seat occupied.
    pool.setFailHeartbeat(await problem(503, 'aifina.infra.upstream_unavailable', 'req-503-hb'));
    await expect(manager.ensureForWrite()).rejects.toMatchObject({status: 503});
    let snap = manager.getSnapshot();
    expect(snap.status).toBe('error'); // NOT prematurely revoked before expiry
    expect(snap.expiresAtSecs).not.toBeNull();
    expect(snap.occupancyKnown).toBe(true);
    expect(snap.occupancyError).toBe(false);
    expect(snap.occupiedCount).toBe(1);
    expect(snap.occupiedSeats?.[0]?.leaseId).toBe(LEASE_1);

    // Case 2: Both heartbeat AND active() become unreachable (503) -> MUST NOT report 0 freed seats.
    pool.setFailActive(await problem(503, 'aifina.infra.upstream_unavailable', 'req-503-active'));
    await expect(manager.ensureForWrite()).rejects.toMatchObject({status: 503});
    snap = manager.getSnapshot();
    expect(snap.status).toBe('error');
    expect(snap.occupancyKnown).toBe(false);
    expect(snap.occupancyError).toBe(true);

    // Case 3: Manual read-only refresh succeeds once active() returns again (without calling acquire).
    pool.setFailActive(null);
    const refreshed = await manager.refreshOccupancy();
    expect(refreshed).toBe(true);
    expect(manager.getSnapshot().occupancyKnown).toBe(true);
    expect(manager.getSnapshot().occupiedCount).toBe(1);
    expect(pool.acquireCalls).toHaveLength(1);
  });

  it('F9: preserves edits on renewal loss, unreachable server, close & reopen with rev bump, and recovers without repeating sent op', async () => {
    const pool = makeFakePool(1);
    const draftR1 = makeDraft(1, ORG_A);
    let serverRev = 1;
    let postCalls = 0;

    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(makeDraft(serverRev, ORG_A))),
      search: vi.fn(async () => [{id: DOC_17, label: 'Счёт А-17'}]),
      post: vi.fn(async (d: Draft, _g?: SeatLeaseGrant) => {
        postCalls++;
        if (postCalls === 1) throw await problem(422, 'aifina.validation.invalid_payload');
        return {aggregateId: d.id, cmdReceiptId: RECEIPT_1, journalEntryId: 'jrn_01J00000000000000000000001'};
      }),
      seats: pool.api,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draftR1),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      // Edit local line dimension (wh_1 -> wh_2).
      host.querySelector<HTMLElement>('section')!.dispatchEvent(new KeyboardEvent('keydown', {key: 'F4', bubbles: true}));
      await nextTick();
      const select = host.querySelector<HTMLSelectElement>('select[aria-label="Stock dimension l1"]')!;
      select.value = 'wh_2/sku_2';
      select.dispatchEvent(new Event('change'));
      await nextTick();

      const postBtn = () => [...host.querySelectorAll('button')].find(
        b => b.textContent === 'Post document' || b.textContent === 'Подтвердить проведение',
      )!;

      // Acquire seat on first post attempt (server returns 422 so draft stays open for edit/retry).
      postBtn().click();
      await vi.waitFor(() => expect(postCalls).toBe(1));
      expect(pool.activeCount()).toBe(1);

      // Now heartbeat AND active() become unreachable (503) during editing!
      pool.setFailHeartbeat(await problem(503, 'aifina.infra.upstream_unavailable'));
      pool.setFailActive(await problem(503, 'aifina.infra.upstream_unavailable'));
      postBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-occupancy-state="unavailable"]')).toBeTruthy());

      // Write is blocked, draft edits kept, server unavailability explicitly NOT treated as release, leaseToken hidden.
      expect(postCalls).toBe(1);
      expect(postBtn().disabled).toBe(true);
      expect(host.textContent).toContain('не означает освобождение');
      expect(host.textContent).not.toContain(SECRET_TOKEN);

      // Read-only search stays available.
      const paletteBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Command palette')!;
      paletteBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[aria-label="Command palette"]')?.textContent).toContain('Счёт А-17'));

      // Close detail window and reopen after server rev bumped r1 -> r2; local edit MUST survive!
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Вернуться к очереди')!.click();
      await nextTick();
      serverRev = 2;
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_17}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('была r1, стала r2'));
      expect(host.querySelector<HTMLElement>(`[data-af-line-resource="wh_2 / sku_2"]`)).toBeTruthy();

      // Another employee takes the seat -> read-only "Обновить список мест" refreshes list without calling acquire!
      pool.evictAll();
      pool.occupyExternal('other-employee-ctx', LEASE_2);
      pool.setFailActive(null);
      pool.setFailHeartbeat(null);
      const acquireBeforeRefresh = pool.acquireCalls.length;
      host.querySelector<HTMLButtonElement>('[data-af-seat-refresh-occupancy="1"]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-seat-occupied-id="${LEASE_2}"]`)).toBeTruthy());
      expect(pool.acquireCalls.length).toBe(acquireBeforeRefresh);
      expect(host.textContent).not.toContain(SECRET_TOKEN);

      // Other employee releases the last seat -> recover verifies rights + r2, no auto-post.
      pool.evictAll();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить место и обновить черновик')!.click();
      await vi.waitFor(() => expect(postBtn().disabled).toBe(false));
      expect(postCalls).toBe(1);
      expect(postBtn().textContent).toBe('Подтвердить проведение');

      // Explicit confirm sends r2 with preserved wh_2/sku_2 and active seat grant.
      postBtn().click();
      await vi.waitFor(() => expect(postCalls).toBe(2));
      const secondCall = (api.post as ReturnType<typeof vi.fn>).mock.calls[1] as [Draft, SeatLeaseGrant];
      expect(secondCall[0].revision).toBe(2);
      expect(secondCall[0].resources.l1).toEqual({scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'});
      expect(secondCall[1].leaseId).toBeTruthy();
      expect(host.textContent).toContain('POSTED');
    } finally {
      app.unmount();
    }
  });

  it('does not allow retrying an already sent uncertain command after seat recovery', async () => {
    const pool = makeFakePool(1);
    const draft = makeDraft(1, ORG_A);
    let postCalls = 0;
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => []),
      post: vi.fn(async () => {
        postCalls++;
        throw new TypeError('network drop after commit');
      }),
      seats: pool.api,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));
      expect(postCalls).toBe(1);
      // Even if a seat recovery trigger fires, no duplicate post occurs and attempt remains uncertain.
      window.dispatchEvent(new Event('aifina:seat-release-requested'));
      await nextTick();
      expect(postCalls).toBe(1);
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
    } finally {
      app.unmount();
    }
  });
});
