// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {
  createSeatLeaseManager,
  parseSeatLeaseGrant,
  seatGrantHeader,
  type SeatLeaseApi,
  type SeatLeaseGrant,
} from '../transport/seatLease';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const LEASE_1 = 'lse_01J00000000000000000000001';
const LEASE_2 = 'lse_01J00000000000000000000002';
const RECEIPT_1 = 'cmd_01J00000000000000000000001';
const SECRET_TOKEN = 'tok_secret_never_render_in_dom_or_logs';

const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};
const OWNER: Destination = {role: 'owner', screenKey: 'studio.owner_cockpit', title: 'Руководитель'};

function makeDraft(revision = 1, orgId = ORG_A): Draft {
  return {
    id: 'doc_01J00000000000000000000001',
    orgId,
    cmdId: RECEIPT_1,
    revision,
    idempotencyKey: `idem-w09-r${revision}`,
    date: '2026-04-15',
    number: 'Счёт А-01',
    ocrBoxes: [],
    lines: [{id: 'l1', amount: {minor: '34050', currency: 'RUB'}}],
    resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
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
    heartbeatAfterSec: 30,
    expiresAtSecs: now + 150,
    ...overrides,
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

async function problem(status: number, code: string, requestId = 'req-seat-1'): Promise<PersonaProblem> {
  return PersonaProblem.from(new Response(JSON.stringify({code, status}), {
    status,
    headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
  }));
}

afterEach(() => {
  document.body.innerHTML = '';
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('W09 seat lease recovery (V6)', () => {
  it('parses SeatLeaseGrant strictly, serializes JCS header, and parses uppercase license error codes', async () => {
    const grant = makeGrant();
    expect(parseSeatLeaseGrant(grant)).toEqual(grant);
    expect(() => parseSeatLeaseGrant({...grant, leaseId: 'bad'})).toThrow(TypeError);
    expect(() => parseSeatLeaseGrant({...grant, expiresAtSecs: 1})).toThrow(TypeError);
    expect(seatGrantHeader(grant)).toBe(JSON.stringify({
      expiresAtSecs: grant.expiresAtSecs,
      fencingSeq: grant.fencingSeq,
      heartbeatAfterSec: grant.heartbeatAfterSec,
      leaseId: grant.leaseId,
      leaseToken: grant.leaseToken,
      placementEpoch: grant.placementEpoch,
      poolEpoch: grant.poolEpoch,
    }));
    const p = await problem(429, 'SEAT_POOL_EXHAUSTED');
    expect(p.code).toBe('SEAT_POOL_EXHAUSTED');
    expect(p.status).toBe(429);
    expect(p.requestId).toBe('req-seat-1');
  });

  it('V6: blocks only posting when pool is exhausted, keeps reading and edits, recovers after release with explicit re-confirmation', async () => {
    const draft = makeDraft(1, ORG_A);
    const expiry = Math.floor(Date.now() / 1000) + 120;
    let poolFree = false;
    const grant = makeGrant({expiresAtSecs: expiry + 150});

    const seats: SeatLeaseApi = {
      active: vi.fn(async () => poolFree ? [] : [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: expiry}]),
      acquire: vi.fn(async () => {
        if (!poolFree) throw await problem(429, 'SEAT_POOL_EXHAUSTED');
        return grant;
      }),
      heartbeat: vi.fn(async g => ({...g, expiresAtSecs: expiry + 180})),
      release: vi.fn(async () => {}),
    };
    const post = vi.fn(async (_d: Draft, _g?: SeatLeaseGrant) => ({
      aggregateId: draft.id,
      cmdReceiptId: RECEIPT_1,
      journalEntryId: 'jrn_01J00000000000000000000001',
    }));
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => [{id: draft.id, label: 'Счёт А-01'}]),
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
      // Third client edits a line dimension before attempting a seat-requiring write.
      const section = host.querySelector<HTMLElement>('section')!;
      section.dispatchEvent(new KeyboardEvent('keydown', {key: 'F4', bubbles: true}));
      await nextTick();
      const select = host.querySelector<HTMLSelectElement>('select[aria-label="Stock dimension l1"]')!;
      select.value = 'wh_2/sku_2';
      select.dispatchEvent(new Event('change'));
      await nextTick();

      // Attempt posting while another tab holds the last seat.
      const postBtn = () => [...host.querySelectorAll('button')].find(
        b => b.textContent === 'Post document' || b.textContent === 'Подтвердить проведение',
      )!;
      postBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-status="exhausted"]')).toBeTruthy());

      // Only write is blocked; post was never sent; leaseToken is never rendered.
      expect(post).not.toHaveBeenCalled();
      expect(postBtn().disabled).toBe(true);
      expect(host.textContent).toContain('SEAT_POOL_EXHAUSTED');
      expect(host.textContent).toContain('UTC');
      expect(host.textContent).not.toContain(SECRET_TOKEN);

      // Third client can still search and read without a seat.
      const paletteBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Command palette')!;
      paletteBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[aria-label="Command palette"]')?.textContent).toContain('Счёт А-01'));
      expect(api.search).toHaveBeenCalled();

      // Other tab releases the seat cleanly; user triggers recovery.
      poolFree = true;
      const recoverBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить место и обновить черновик')!;
      recoverBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('подтвердите проведение заново'));

      // Rights and document revision were re-read; no auto-post occurred; edited dimension survived.
      expect(api.shell).toHaveBeenCalledTimes(1);
      expect(api.screen).toHaveBeenCalledWith('studio.chief_workbench', `=${draft.id}`);
      expect(post).not.toHaveBeenCalled();
      expect(select.value).toBe('wh_2/sku_2');

      // Ctrl+Enter must not bypass explicit confirmation after recovery.
      section.dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', ctrlKey: true, bubbles: true}));
      await nextTick();
      expect(post).not.toHaveBeenCalled();

      // Explicit confirmation triggers pre-write heartbeat renewal and sends X-Seat-Grant.
      expect(postBtn().textContent).toBe('Подтвердить проведение');
      expect(postBtn().disabled).toBe(false);
      postBtn().click();
      await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(1));
      expect(seats.heartbeat).toHaveBeenCalledTimes(1);
      const sentDraft = post.mock.calls[0]?.[0];
      const sentGrant = post.mock.calls[0]?.[1];
      expect(sentDraft?.resources.l1).toEqual({scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'});
      expect(sentGrant?.leaseId).toBe(LEASE_1);
      expect(host.textContent).not.toContain(SECRET_TOKEN);

      // Logout/unmount releases the active seat.
      app.unmount();
      expect(seats.release).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('detects server revision change on recovery, keeps local edits, and reports conflict before re-confirming', async () => {
    const localDraft = makeDraft(1, ORG_A);
    const serverDraftR2 = makeDraft(2, ORG_A);
    let poolFree = false;
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => {
        if (!poolFree) throw await problem(429, 'SEAT_POOL_EXHAUSTED');
        return makeGrant();
      }),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };
    const post = vi.fn(async (_d: Draft, _g?: SeatLeaseGrant) => ({aggregateId: localDraft.id, cmdReceiptId: RECEIPT_1}));
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(serverDraftR2)),
      search: vi.fn(async () => []),
      post,
      seats,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(localDraft),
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
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-status="exhausted"]')).toBeTruthy());

      poolFree = true;
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить место и обновить черновик')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('была r1, стала r2'));
      expect(post).not.toHaveBeenCalled();

      postBtn().click();
      await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(1));
      expect(post.mock.calls[0]?.[0].revision).toBe(2);
    } finally {
      app.unmount();
    }
  });

  it('stops write on pre-write heartbeat revocation and on background renewal failure', async () => {
    vi.useFakeTimers();
    const draft = makeDraft(1, ORG_A);
    let revokeHeartbeat = false;
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => makeGrant({heartbeatAfterSec: 10})),
      heartbeat: vi.fn(async g => {
        if (revokeHeartbeat) throw await problem(403, 'SEAT_LEASE_INVALID');
        return g;
      }),
      release: vi.fn(async () => {}),
    };
    const statuses: string[] = [];
    const manager = createSeatLeaseManager({
      api: seats,
      onChange: s => statuses.push(s.status),
    });
    await manager.acquire();
    expect(manager.hasActiveGrant()).toBe(true);

    revokeHeartbeat = true;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(manager.hasActiveGrant()).toBe(false);
    expect(statuses.at(-1)).toBe('revoked');

    // UI pre-write heartbeat revocation stops api.post and preserves draft.
    vi.useRealTimers();
    let failHeartbeat = false;
    const seatsUi: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => makeGrant({heartbeatAfterSec: 60})),
      heartbeat: vi.fn(async g => {
        if (failHeartbeat) throw await problem(403, 'SEAT_LEASE_INVALID');
        return g;
      }),
      release: vi.fn(async () => {}),
    };
    let postCalls = 0;
    const post = vi.fn(async (_d: Draft, _g?: SeatLeaseGrant) => {
      postCalls++;
      // First write hits a definitive rejection so the draft is unlocked for a second attempt.
      if (postCalls === 1) throw await problem(422, 'aifina.validation.invalid_payload');
      return {aggregateId: draft.id, cmdReceiptId: RECEIPT_1};
    });
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => []),
      post,
      seats: seatsUi,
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
      // First attempt acquires the lease and hits a transient failure.
      postBtn().click();
      await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(1));
      // Now renewal fails before the next write -> api.post must NOT be called a second time.
      failHeartbeat = true;
      postBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-status="revoked"]')).toBeTruthy());
      expect(seatsUi.heartbeat).toHaveBeenCalledTimes(1);
      expect(post).toHaveBeenCalledTimes(1);
      expect(host.textContent).toContain('SEAT_LEASE_INVALID');
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-01');
      expect(postBtn().disabled).toBe(true);
    } finally {
      app.unmount();
    }
  });

  it('denies owner without primary read permission without acquiring a seat and releases seat on logout event / org switch', async () => {
    const draft = makeDraft(1, ORG_A);
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => makeGrant()),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_B})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => {
        throw await problem(403, 'aifina.auth.permission_denied');
      }),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: draft.id, cmdReceiptId: RECEIPT_1})),
      seats,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_B});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('aifina.auth.permission_denied'));
      expect(seats.acquire).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }

    // Verify logout release event releases an acquired seat.
    const host2 = document.createElement('div');
    document.body.append(host2);
    const api2: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: draft.id, cmdReceiptId: RECEIPT_1})),
      seats,
    };
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api: api2,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    try {
      await nextTick();
      const postBtn = [...host2.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(seats.acquire).toHaveBeenCalledTimes(1));
      window.dispatchEvent(new Event('aifina:seat-release-requested'));
      expect(seats.release).toHaveBeenCalledTimes(1);
    } finally {
      app2.unmount();
    }
  });

  it('keeps legacy transport without seat API working unchanged (rollback compatibility)', async () => {
    const draft = makeDraft(1, ORG_A);
    const post = vi.fn(async () => ({aggregateId: draft.id, cmdReceiptId: RECEIPT_1}));
    const legacyApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api: legacyApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('POSTED'));
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('W09-01: AfPersonaShell forwards X-Seat-Grant end-to-end through real personaTransport.post after exhaustion and release', async () => {
    const draft = makeDraft(1, ORG_A);
    const grant = makeGrant();
    let poolFree = false;
    let capturedSeatGrantHeader = '';
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes(`/api/v1/docs/primary/${draft.id}/post`)) {
        const hdrs = new Headers(init?.headers);
        capturedSeatGrantHeader = hdrs.get('X-Seat-Grant') ?? '';
        return new Response(JSON.stringify({
          data: {aggregateId: draft.id, orgId: ORG_A, revision: draft.revision},
          meta: {cmdReceiptId: RECEIPT_1, requestId: 'req-post-ok', idempotencyReplayed: false, policyEpoch: 1, nextCursor: null},
        }), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url.includes('/api/v1/ui/screens/studio.journal')) {
        return new Response(JSON.stringify({journalEntryId: 'jrn_01J00000000000000000000001'}), {
          status: 200,
          headers: {'content-type': 'application/json'},
        });
      }
      return new Response(JSON.stringify({code: 'not_found'}), {status: 404, headers: {'content-type': 'application/problem+json'}});
    });
    vi.stubGlobal('fetch', fetchMock);

    const seats: SeatLeaseApi = {
      active: vi.fn(async () => poolFree ? [] : [{leaseId: LEASE_2, clientKind: 'web_browser', expiresAtSecs: grant.expiresAtSecs}]),
      acquire: vi.fn(async () => {
        if (!poolFree) throw await problem(429, 'SEAT_POOL_EXHAUSTED');
        return grant;
      }),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makePage(draft)),
      search: vi.fn(async () => []),
      post: personaTransport.post,
      seats,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      const postBtn = () => [...host.querySelectorAll('button')].find(
        b => b.textContent === 'Post document' || b.textContent === 'Подтвердить проведение',
      )!;
      await vi.waitFor(() => expect(postBtn()).toBeTruthy());
      postBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-status="exhausted"]')).toBeTruthy());
      expect(capturedSeatGrantHeader).toBe('');

      poolFree = true;
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить место и обновить черновик')!.click();
      await vi.waitFor(() => {
        const btn = postBtn();
        expect(btn.textContent).toBe('Подтвердить проведение');
        expect(btn.disabled).toBe(false);
      });
      postBtn().click();

      await vi.waitFor(() => expect(capturedSeatGrantHeader).not.toBe(''));
      expect(capturedSeatGrantHeader).toBe(seatGrantHeader(grant));
      expect(host.textContent).not.toContain(SECRET_TOKEN);
    } finally {
      app.unmount();
    }
  });

  it('W09-02: keeps write locked when document disappears or screen re-read fails after acquire until re-verified', async () => {
    const draft = makeDraft(1, ORG_A);
    let poolFree = false;
    let screenMode: 'empty' | '503' | 'found' = 'empty';
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => {
        if (!poolFree) throw await problem(429, 'SEAT_POOL_EXHAUSTED');
        return makeGrant();
      }),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };
    const post = vi.fn(async () => ({aggregateId: draft.id, cmdReceiptId: RECEIPT_1}));
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A})),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => {
        if (screenMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable');
        if (screenMode === 'empty') return {...makePage(draft), drafts: []};
        return makePage(draft);
      }),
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
      const recoverBtn = () => [...host.querySelectorAll('button')].find(
        b => b.textContent === 'Проверить место и обновить черновик',
      )!;
      postBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-status="exhausted"]')).toBeTruthy());

      // Acquire succeeds, but document disappeared -> stale write MUST remain disabled (0 dispatches).
      poolFree = true;
      screenMode = 'empty';
      recoverBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('заблокирована'));
      expect(postBtn().disabled).toBe(true);
      postBtn().click();
      host.querySelector<HTMLElement>('section')!.dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', ctrlKey: true, bubbles: true}));
      await nextTick();
      expect(post).not.toHaveBeenCalled();

      // Re-check fails with 503 after acquire -> write MUST remain disabled (0 dispatches).
      screenMode = '503';
      recoverBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error]')?.textContent).toContain('заблокирована'));
      expect(postBtn().disabled).toBe(true);
      expect(post).not.toHaveBeenCalled();

      // Finally server returns D again -> write unlocks ONLY with explicit confirmation.
      screenMode = 'found';
      recoverBtn().click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-seat-notice="1"]')?.textContent).toContain('подтвердите проведение заново'));
      expect(postBtn().disabled).toBe(false);
      expect(post).not.toHaveBeenCalled();
      postBtn().click();
      await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(1));
    } finally {
      app.unmount();
    }
  });

  it('W09-03: deduplicates concurrent heartbeat renewals and prevents late success from overriding revocation', async () => {
    const grant = makeGrant({heartbeatAfterSec: 10});
    let resolveHb: ((g: SeatLeaseGrant) => void) | undefined;
    let rejectHb: ((e: unknown) => void) | undefined;
    const heartbeat = vi.fn(() => new Promise<SeatLeaseGrant>((res, rej) => {
      resolveHb = res;
      rejectHb = rej;
    }));
    const seats: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => grant),
      heartbeat,
      release: vi.fn(async () => {}),
    };

    // Order 1: in-flight renewal is invalidated by revocation -> late 200 OK MUST NOT restore active.
    const manager = createSeatLeaseManager({api: seats});
    await manager.acquire();
    const pendingWrite = manager.ensureForWrite();
    const pendingWrite2 = manager.ensureForWrite();
    // Deduplicated: only 1 heartbeat HTTP call issued for the same generation.
    expect(heartbeat).toHaveBeenCalledTimes(1);

    await manager.handleWriteProblem(await problem(403, 'SEAT_LEASE_INVALID'));
    expect(manager.getSnapshot().status).toBe('revoked');
    expect(manager.hasActiveGrant()).toBe(false);

    // Late success resolves -> rejected as AbortError and state remains revoked.
    resolveHb?.({...grant, expiresAtSecs: grant.expiresAtSecs + 60});
    await expect(pendingWrite).rejects.toMatchObject({name: 'AbortError'});
    await expect(pendingWrite2).rejects.toMatchObject({name: 'AbortError'});
    expect(manager.getSnapshot().status).toBe('revoked');
    expect(manager.hasActiveGrant()).toBe(false);

    // Order 2: heartbeat fails first -> subsequent handleWriteProblem does not flip state or revive lease.
    await manager.acquire();
    const failingWrite = manager.ensureForWrite();
    rejectHb?.(await problem(403, 'SEAT_LEASE_INVALID'));
    await expect(failingWrite).rejects.toMatchObject({code: 'SEAT_LEASE_INVALID'});
    expect(manager.getSnapshot().status).toBe('revoked');
    expect(manager.hasActiveGrant()).toBe(false);
  });
});
