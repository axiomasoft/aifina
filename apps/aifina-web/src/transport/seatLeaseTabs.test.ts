// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {PersonaProblem, type Destination, type Draft, type Page, type PersonaTransport} from '../shell/personaTransport';
import {SeatSessionsPanel} from '../shell/SeatSessionsPanel';
import {clearAllSeatSessionsStores} from '../shell/seatSessionsStore';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  createSeatLeaseApi,
  createSeatLeaseManager,
  isSeatEvictFreed,
  isUnknownAcquireOutcome,
  parseSeatEvictResult,
  type SeatLeaseApi,
  type SeatLeaseGrant,
  type SeatSnapshot,
} from './seatLease';
import {
  seatProfileContextKey,
  type ChannelLike,
  type LockManagerLike,
  type StorageLike,
} from './seatTabCoordinator';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const LEASE_1 = 'lse_01J00000000000000000000001';
const LEASE_2 = 'lse_01J00000000000000000000002';
const RECEIPT_1 = 'cmd_01J00000000000000000000001';
const SECRET_TOKEN = 'tok_secret_never_persisted_in_storage_or_dom';
const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};

function makeStorage(): StorageLike & {dump: () => Record<string, string>} {
  const map = new Map<string, string>();
  return {
    getItem: k => map.get(k) ?? null,
    setItem: (k, v) => { map.set(k, v); },
    removeItem: k => { map.delete(k); },
    dump: () => Object.fromEntries(map.entries()),
  };
}

function makeChannelBus() {
  const channels = new Map<string, Set<(ev: MessageEvent<unknown>) => void>>();
  return (name: string): ChannelLike => {
    let set = channels.get(name);
    if (!set) {
      set = new Set();
      channels.set(name, set);
    }
    const listeners = set;
    const own = new Set<(ev: MessageEvent<unknown>) => void>();
    return {
      postMessage(message: unknown) {
        for (const fn of [...listeners]) {
          if (!own.has(fn)) {
            fn({data: message} as MessageEvent<unknown>);
          }
        }
      },
      addEventListener(_type, listener) {
        own.add(listener);
        listeners.add(listener);
      },
      removeEventListener(_type, listener) {
        own.delete(listener);
        listeners.delete(listener);
      },
      close() {
        for (const fn of own) listeners.delete(fn);
        own.clear();
      },
    };
  };
}

function makeSerialLocks(): LockManagerLike {
  const queues = new Map<string, Promise<unknown>>();
  return {
    async request<T>(name: string, fn: () => Promise<T>): Promise<T> {
      const prev = queues.get(name) ?? Promise.resolve();
      let release!: () => void;
      const gate = new Promise<void>(resolve => { release = resolve; });
      const chained = prev.then(() => gate);
      queues.set(name, chained);
      await prev;
      try {
        return await fn();
      } finally {
        release();
        if (queues.get(name) === chained) queues.delete(name);
      }
    },
  };
}

function makeGrant(now: number, overrides: Partial<SeatLeaseGrant> = {}): SeatLeaseGrant {
  return {
    leaseId: LEASE_1,
    leaseToken: SECRET_TOKEN,
    fencingSeq: 1,
    poolEpoch: 1,
    placementEpoch: 1,
    heartbeatAfterSec: 30,
    expiresAtSecs: now + 150,
    ...overrides,
  };
}

function makeDraft(revision = 1, orgId = ORG_A): Draft {
  return {
    id: 'doc_01J00000000000000000000001',
    orgId,
    cmdId: RECEIPT_1,
    revision,
    idempotencyKey: `idem-s06b-r${revision}`,
    date: '2026-04-15',
    number: 'Счёт S06b-01',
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

async function problem(status: number, code: string, requestId = 'req-s06b-1'): Promise<PersonaProblem> {
  return PersonaProblem.from(new Response(JSON.stringify({code, status}), {
    status,
    headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
  }));
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (typeof localStorage !== 'undefined' && typeof localStorage.clear === 'function') {
    localStorage.clear();
  }
  document.body.innerHTML = '';
  clearAllSeatSessionsStores();
});

describe('S06b multi-tab seat lease lifecycle', () => {
  it('shares ONE seat across 10 tabs, hands off owner heartbeat on close, never persists leaseToken, and releases only on last tab', async () => {
    vi.useFakeTimers();
    const now = 1_800_000_000;
    const acquireCalls: string[] = [];
    const heartbeatCalls: SeatLeaseGrant[] = [];
    const releaseCalls: SeatLeaseGrant[] = [];
    let currentSeq = 0;

    const api: SeatLeaseApi = {
      active: vi.fn(async () => [{leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 150}]),
      acquire: vi.fn(async (ctxId: string) => {
        acquireCalls.push(ctxId);
        currentSeq += 1;
        return makeGrant(now, {fencingSeq: currentSeq});
      }),
      heartbeat: vi.fn(async (g: SeatLeaseGrant) => {
        heartbeatCalls.push(g);
        return {...g, expiresAtSecs: now + 300};
      }),
      release: vi.fn(async (g: SeatLeaseGrant) => {
        releaseCalls.push(g);
      }),
    };

    const liveStorage = makeStorage();
    const liveBus = makeChannelBus();
    const liveLocks = makeSerialLocks();
    vi.stubGlobal('localStorage', liveStorage);
    vi.stubGlobal('BroadcastChannel', class {
      private inner = liveBus('aifina:seat-lease:v1');
      postMessage(msg: unknown) { this.inner.postMessage(msg); }
      addEventListener(type: 'message', fn: (ev: MessageEvent<unknown>) => void) { this.inner.addEventListener(type, fn); }
      removeEventListener(type: 'message', fn: (ev: MessageEvent<unknown>) => void) { this.inner.removeEventListener(type, fn); }
      close() { this.inner.close(); }
    });
    Object.defineProperty(navigator, 'locks', {value: liveLocks, configurable: true});

    const tenTabs = Array.from({length: 10}, () =>
      createSeatLeaseManager({api, scopeKey: ORG_A, nowSecs: () => now}),
    );

    // All 10 tabs share the exact same profile executionContextId.
    const ctxIds = new Set(tenTabs.map(t => t.executionContextId));
    expect(ctxIds.size).toBe(1);
    expect(liveStorage.getItem(seatProfileContextKey(ORG_A))).toBe(tenTabs[0]!.executionContextId);

    // All 10 tabs call acquire() concurrently -> strictly ONE POST /acquire (no 409 takeover!).
    const acquirePromises = tenTabs.map(t => t.acquire());
    await vi.advanceTimersByTimeAsync(500);
    const grants = await Promise.all(acquirePromises);
    expect(acquireCalls).toHaveLength(1);
    expect(new Set(grants.map(g => g.leaseId)).size).toBe(1);
    expect(new Set(grants.map(g => g.fencingSeq)).size).toBe(1);
    expect(tenTabs.filter(t => t.isOwner())).toHaveLength(1);

    // Zero leaseToken bytes in localStorage.
    expect(JSON.stringify(liveStorage.dump())).not.toContain(SECRET_TOKEN);

    // Close a non-owner tab (tab 9): release() MUST NOT be called.
    const ownerIdx = tenTabs.findIndex(t => t.isOwner());
    const nonOwnerIdx = ownerIdx === 0 ? 1 : 0;
    await tenTabs[nonOwnerIdx]!.release();
    expect(releaseCalls).toHaveLength(0);

    // Close the OWNER tab: release() MUST NOT be called; ownership hands off to exactly 1 surviving tab.
    await tenTabs[ownerIdx]!.release();
    expect(releaseCalls).toHaveLength(0);
    const survivors = tenTabs.filter((_, i) => i !== ownerIdx && i !== nonOwnerIdx);
    const newOwners = survivors.filter(t => t.isOwner());
    expect(newOwners).toHaveLength(1);
    expect(acquireCalls).toHaveLength(1); // No takeover!

    // New owner runs the next heartbeat seamlessly.
    await vi.advanceTimersByTimeAsync(30_000);
    expect(heartbeatCalls).toHaveLength(1);
    expect(heartbeatCalls[0]!.fencingSeq).toBe(1);

    // Close 7 more tabs -> still 1 alive -> STILL 0 release() calls!
    for (let i = 0; i < 7; i++) {
      await survivors[i]!.release();
    }
    expect(releaseCalls).toHaveLength(0);

    // Close the LAST remaining tab -> server release() IS called exactly once!
    await survivors[7]!.release();
    expect(releaseCalls).toHaveLength(1);
    expect(releaseCalls[0]!.leaseId).toBe(LEASE_1);
  });

  it('propagates explicit logout release to all sibling tabs and isolates cross-org scopes', async () => {
    vi.useFakeTimers();
    const now = 1_800_000_000;
    const liveStorage = makeStorage();
    const liveBus = makeChannelBus();
    vi.stubGlobal('localStorage', liveStorage);
    vi.stubGlobal('BroadcastChannel', class {
      private inner = liveBus('aifina:seat-lease:v1');
      postMessage(msg: unknown) { this.inner.postMessage(msg); }
      addEventListener(type: 'message', fn: (ev: MessageEvent<unknown>) => void) { this.inner.addEventListener(type, fn); }
      removeEventListener(type: 'message', fn: (ev: MessageEvent<unknown>) => void) { this.inner.removeEventListener(type, fn); }
      close() { this.inner.close(); }
    });
    Object.defineProperty(navigator, 'locks', {value: makeSerialLocks(), configurable: true});

    const releaseSpy = vi.fn(async () => {});
    let seq = 0;
    const api: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => makeGrant(now, {leaseId: ++seq === 1 ? LEASE_1 : LEASE_2, fencingSeq: seq})),
      heartbeat: vi.fn(async g => g),
      release: releaseSpy,
    };

    const orgATab1 = createSeatLeaseManager({api, scopeKey: ORG_A, nowSecs: () => now});
    const orgATab2 = createSeatLeaseManager({api, scopeKey: ORG_A, nowSecs: () => now});
    const orgBTab1 = createSeatLeaseManager({api, scopeKey: ORG_B, nowSecs: () => now});

    const p1 = orgATab1.acquire();
    await vi.advanceTimersByTimeAsync(100);
    await p1;
    const p2 = orgATab2.acquire();
    await vi.advanceTimersByTimeAsync(100);
    await p2;
    const pb = orgBTab1.acquire();
    await vi.advanceTimersByTimeAsync(100);
    await pb;

    // Org A tabs share LEASE_1; Org B has its own LEASE_2.
    expect(orgATab1.hasActiveGrant()).toBe(true);
    expect(orgATab2.hasActiveGrant()).toBe(true);
    expect(orgBTab1.hasActiveGrant()).toBe(true);

    // Explicit logout on Org A tab 1 releases LEASE_1 and revokes Org A tab 2, leaving Org B untouched!
    await orgATab1.release({force: true});
    expect(releaseSpy).toHaveBeenCalledTimes(1);
    expect(orgATab2.hasActiveGrant()).toBe(false);
    expect(orgATab2.getSnapshot().status).toBe('revoked');
    expect(orgBTab1.hasActiveGrant()).toBe(true);

    // Closing Org B releases LEASE_2 separately.
    await orgBTab1.release();
    expect(releaseSpy).toHaveBeenCalledTimes(2);
  });

  it('distinguishes transient heartbeat failure before expiry from expiry revocation and propagates expiry', async () => {
    vi.useFakeTimers();
    let now = 1_800_000_000;
    const liveStorage = makeStorage();
    const liveBus = makeChannelBus();
    vi.stubGlobal('localStorage', liveStorage);
    vi.stubGlobal('BroadcastChannel', class {
      private inner = liveBus('aifina:seat-lease:v1');
      postMessage(msg: unknown) { this.inner.postMessage(msg); }
      addEventListener(type: 'message', fn: (ev: MessageEvent<unknown>) => void) { this.inner.addEventListener(type, fn); }
      removeEventListener(type: 'message', fn: (ev: MessageEvent<unknown>) => void) { this.inner.removeEventListener(type, fn); }
      close() { this.inner.close(); }
    });
    Object.defineProperty(navigator, 'locks', {value: makeSerialLocks(), configurable: true});

    const api: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => makeGrant(now, {heartbeatAfterSec: 10, expiresAtSecs: now + 40})),
      heartbeat: vi.fn(async () => { throw await problem(503, 'aifina.infra.upstream_unavailable'); }),
      release: vi.fn(async () => {}),
    };

    const statuses: SeatSnapshot[] = [];
    const tab1 = createSeatLeaseManager({
      api,
      scopeKey: ORG_A,
      nowSecs: () => now,
      onChange: s => statuses.push(s),
    });
    const tab2 = createSeatLeaseManager({api, scopeKey: ORG_A, nowSecs: () => now});

    const pAcq = tab1.acquire();
    await vi.advanceTimersByTimeAsync(100);
    await pAcq;
    expect(tab1.hasActiveGrant()).toBe(true);
    expect(tab2.hasActiveGrant()).toBe(true);

    // At t+10s heartbeat hits transient 503 BEFORE expiry (t+40s):
    // status is 'error' (NOT 'revoked'), and expiresAtSecs remains visible!
    now += 10;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(tab1.getSnapshot().status).toBe('error');
    expect(tab1.getSnapshot().expiresAtSecs).toBe(1_800_000_040);

    // At t+40s lease actually expires -> transitions to 'revoked' (SEAT_LEASE_EXPIRED) and revokes tab2!
    now += 30;
    await vi.advanceTimersByTimeAsync(30_000);
    expect(tab1.getSnapshot().status).toBe('revoked');
    expect(tab1.getSnapshot().errorCode).toBe('SEAT_LEASE_EXPIRED');
    expect(tab1.hasActiveGrant()).toBe(false);
    expect(tab2.getSnapshot().status).toBe('revoked');
    expect(tab2.hasActiveGrant()).toBe(false);

    await tab1.release();
    await tab2.release();
  });

  it('checks active() BEFORE retrying acquire() after an unknown acquire outcome and blocks retry if active() fails', async () => {
    const now = Math.floor(Date.now() / 1000);
    const callOrder: string[] = [];
    let acquireMode: 'drop' | 'ok' = 'drop';
    let activeMode: 'ok' | '503' = 'ok';
    const api: SeatLeaseApi = {
      active: vi.fn(async () => {
        callOrder.push('active');
        if (activeMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable');
        return [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 90}];
      }),
      acquire: vi.fn(async () => {
        callOrder.push('acquire');
        if (acquireMode === 'drop') throw new TypeError('Failed to fetch');
        return makeGrant(now);
      }),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };

    expect(isUnknownAcquireOutcome(new TypeError('Failed to fetch'))).toBe(true);
    expect(isUnknownAcquireOutcome(await problem(503, 'aifina.infra.upstream_unavailable'))).toBe(true);
    expect(isUnknownAcquireOutcome(await problem(429, 'SEAT_POOL_EXHAUSTED'))).toBe(false);
    expect(isUnknownAcquireOutcome(await problem(409, 'SLOT_CONTESTED'))).toBe(false);
    expect(isUnknownAcquireOutcome(await problem(403, 'SEAT_LEASE_INVALID'))).toBe(false);

    const mgr = createSeatLeaseManager({api, executionContextId: 'ctx-unknown-test'});
    // 1. acquire drops -> manager immediately inspects active().
    await expect(mgr.acquire()).rejects.toThrow(TypeError);
    expect(callOrder).toEqual(['acquire', 'active']);
    expect(mgr.getSnapshot().acquireUnknown).toBe(true);
    expect(mgr.getSnapshot().activeCheckedBeforeRetry).toBe(true);
    expect(mgr.getSnapshot().occupiedCount).toBe(1);

    // 2. Retry while active() fails -> MUST NOT call acquire() blindly!
    callOrder.length = 0;
    activeMode = '503';
    acquireMode = 'ok';
    await expect(mgr.acquire()).rejects.toMatchObject({status: 503});
    expect(callOrder).toEqual(['active']);

    // 3. Retry once active() succeeds -> calls active() FIRST, then acquire().
    callOrder.length = 0;
    activeMode = 'ok';
    const grant = await mgr.acquire();
    expect(callOrder).toEqual(['active', 'acquire']);
    expect(grant.leaseId).toBe(LEASE_1);
    expect(mgr.getSnapshot().acquireUnknown).toBe(false);
  });

  it('preserves draft edits and refuses auto-post after unknown acquire recovery in workbench DOM', async () => {
    const now = Math.floor(Date.now() / 1000);
    const draft = makeDraft(1, ORG_A);
    let dropAcquire = true;
    const callOrder: string[] = [];
    const post = vi.fn(async () => ({aggregateId: draft.id, cmdReceiptId: RECEIPT_1}));
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => {
        callOrder.push('active');
        return [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 100}];
      }),
      acquire: vi.fn(async () => {
        callOrder.push('acquire');
        if (dropAcquire) throw new TypeError('Network lost');
        return makeGrant(now);
      }),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => []),
      post,
      seats,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      const postBtn = () => [...host.querySelectorAll('button')].find(
        b => b.textContent === 'Post document' || b.textContent === 'Подтвердить проведение',
      )!;
      postBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-status="error"]')).toBeTruthy());
      expect(host.textContent).toContain('Исход выдачи рабочего места неизвестен');
      expect(host.textContent).toContain('Активные места сверены');
      expect(post).not.toHaveBeenCalled();

      dropAcquire = false;
      callOrder.length = 0;
      const recoverBtn = [...host.querySelectorAll('button')].find(
        b => b.textContent === 'Проверить место и обновить черновик',
      )!;
      recoverBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('подтвердите проведение заново'));
      expect(callOrder).toEqual(['active', 'acquire']);
      expect(post).not.toHaveBeenCalled();
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт S06b-01');
    } finally {
      app.unmount();
    }
  });

  it('Y5 SeatSessionsPanel: enforces soft_evict_pending != freed, supports recheck, and handles 403/503 negative transitions', async () => {
    const now = Math.floor(Date.now() / 1000);
    expect(isSeatEvictFreed(parseSeatEvictResult({status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: 1, released: false}))).toBe(false);
    expect(isSeatEvictFreed(parseSeatEvictResult({status: 'released', clientGraceWindow: 0}))).toBe(false);
    expect(isSeatEvictFreed(parseSeatEvictResult({status: 'evicted', clientGraceWindow: 0, fencingSeq: 2, released: false}))).toBe(false);
    expect(isSeatEvictFreed(parseSeatEvictResult({status: 'evicted', clientGraceWindow: 0, fencingSeq: 2, released: true}))).toBe(true);

    let listMode: 'two' | 'one' | '403' = 'two';
    let evictMode: 'pending' | '503' = '503';
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => {
        if (listMode === '403') throw await problem(403, 'aifina.auth.permission_denied', 'req-403');
        if (listMode === 'one') return [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 120}];
        return [
          {leaseId: LEASE_1, clientKind: 'web_browser', expiresAtSecs: now + 120},
          {leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: now + 140},
        ];
      }),
      acquire: vi.fn(async () => makeGrant(now)),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
      evict: vi.fn(async () => {
        if (evictMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', 'req-503');
        return {status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: 1, released: false};
      }),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(SeatSessionsPanel, {seats, scopeKey: 's06b-y5-test'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-seat-row]').length).toBe(2));
      expect(host.textContent).toContain('Настройки → Рабочие места → Активные сеансы');
      expect(host.textContent).not.toContain(SECRET_TOKEN);

      // Negative evict 503: ambiguous outcome is tracked as unknown_outcome, NEVER freed.
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-sessions-error="1"]')?.textContent).toContain('req-503'));
      expect(host.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)?.getAttribute('data-af-evict-phase')).toBe('unknown_outcome');
      expect(host.querySelector('[data-af-seat-occupancy="1"]')?.textContent).toContain('Занято мест: 2');

      // Recheck clears unknown_outcome when list is confirmed again without pending marker?
      // Clear store to start fresh soft-evict transition check.
      clearAllSeatSessionsStores();
      app.unmount();
      const host2 = document.createElement('div');
      document.body.append(host2);
      const app2 = createApp(SeatSessionsPanel, {seats, scopeKey: 's06b-y5-soft'});
      app2.mount(host2);
      try {
        await vi.waitFor(() => expect(host2.querySelectorAll('[data-af-seat-row]').length).toBe(2));
        evictMode = 'pending';
        host2.querySelector<HTMLButtonElement>(`[data-af-seat-evict-start="${LEASE_1}"]`)!.click();
        await nextTick();
        host2.querySelector<HTMLButtonElement>(`[data-af-seat-evict-yes="${LEASE_1}"]`)!.click();
        await vi.waitFor(() => expect(host2.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toBeTruthy());
        expect(host2.textContent).toContain('soft_evict_pending');
        expect(host2.textContent).toContain('не считается освобождением');

        // Recheck when server now reports only LEASE_2 clears the pending row.
        listMode = 'one';
        host2.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
        await vi.waitFor(() => expect(host2.querySelectorAll('[data-af-seat-row]').length).toBe(1));
        expect(host2.querySelector(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toBeNull();

        // Negative 403 on recheck displays error + requestId and clears stale rows.
        listMode = '403';
        host2.querySelector<HTMLButtonElement>('[data-af-seat-recheck]')!.click();
        await vi.waitFor(() => expect(host2.querySelector('[data-af-seat-sessions-error="1"]')?.textContent).toContain('aifina.auth.permission_denied'));
        expect(host2.textContent).toContain('req-403');
        expect(host2.querySelectorAll('[data-af-seat-row]').length).toBe(0);
      } finally {
        app2.unmount();
      }
    } finally {
      app.unmount();
    }
  });

  it('createSeatLeaseApi().evict validates leaseId and matches backend /api/v1/licensing/seats/evict wire format', async () => {
    const fetchMock = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) =>
      new Response(JSON.stringify({status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: 1, released: false}), {
        status: 200,
        headers: {'content-type': 'application/json'},
      }),
    );
    vi.stubGlobal('fetch', fetchMock);
    const api = createSeatLeaseApi();
    await expect(api.evict!('bad_id')).rejects.toThrow(TypeError);
    await expect(api.evict!(LEASE_1, {expectedFencingSeq: -1, confirm: true})).rejects.toThrow(TypeError);
    const res = await api.evict!(LEASE_1);
    expect(res).toEqual({status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: 1, released: false});
    expect(String(fetchMock.mock.calls[0]?.[0])).toContain('/api/v1/licensing/seats/evict');
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(JSON.stringify({leaseId: LEASE_1}));

    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({status: 'evicted', clientGraceWindow: 0, fencingSeq: 2, released: true}), {
        status: 200,
        headers: {'content-type': 'application/json'},
      }),
    );
    const confirmed = await api.evict!(LEASE_1, {expectedFencingSeq: 1, confirm: true});
    expect(confirmed).toEqual({status: 'evicted', clientGraceWindow: 0, fencingSeq: 2, released: true});
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe(
      JSON.stringify({confirm: true, expectedFencingSeq: 1, leaseId: LEASE_1}),
    );
  });
});
