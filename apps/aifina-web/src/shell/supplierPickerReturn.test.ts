// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  personaTransport,
  resetSupplierMatchCapability,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
  type SupplierCreateInput,
  type SupplierCreateResult,
  type SupplierMatchCandidate,
  type SupplierMatchInput,
  type SupplierMatchResult,
} from './personaTransport';
import {bff} from '../transport/bffClient';
import {clearAllDraftSnapshots} from '../transport/sessionDraftRecovery';
import {clearAllStoredAttempts} from '../workbench/postAttempts';
import {
  clearAllStoredSupplierAttempts,
  clearSupplierPayloadMemoryForTests,
  loadStoredSupplierAttempt,
} from '../workbench/supplierPicker';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const PTY_WINNER = 'pty_01J00000000000000000000010';
const PTY_NEW = 'pty_01J00000000000000000000012';
const DOC_1 = 'doc_01J00000000000000000000184';
const CMD_1 = 'cmd_01J00000000000000000000184';
const JRN_1 = 'jrn_01J00000000000000000000184';

const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
};

function makeDraft(id: string, number: string, orgId = ORG_A): Draft {
  return {
    id,
    orgId,
    cmdId: `cmd_${id.slice(4)}`,
    revision: 1,
    idempotencyKey: `post-${id}`,
    date: '2026-12-21',
    number,
    docKind: 'УПД',
    ocrBoxes: [],
    resources: {},
    lines: [{id: 'l1', lineNo: 1, description: 'Товар', amount: {minor: '10000', currency: 'RUB'}}],
  };
}

function makeChiefPage(opts: Partial<Page> = {}): Page {
  return {
    orgId: ORG_A,
    orgTitle: 'ООО «Чистая база»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-24T01:00:00Z',
    asOf: '2026-12-24T01:00:00Z',
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts: [],
    queueEmptyConfirmed: true,
    queueComplete: true,
    queueCount: 0,
    canCreateDraft: true,
    ...opts,
  };
}

async function problem(
  status: number,
  code: string,
  opts: {
    retryable?: boolean;
    requestId?: string;
    violations?: Array<{field: string; code: string; message: string}>;
  } = {},
): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(
      JSON.stringify({
        code,
        status,
        retryable: opts.retryable ?? false,
        ...(opts.violations ? {violations: opts.violations} : {}),
      }),
      {
        status,
        headers: {
          'content-type': 'application/problem+json',
          'x-request-id': opts.requestId ?? 'req-f02b-1',
        },
      },
    ),
  );
}

function setInput(el: HTMLInputElement, value: string): void {
  el.value = value;
  el.dispatchEvent(new Event('input', {bubbles: true}));
}

async function flush(times = 4): Promise<void> {
  for (let i = 0; i < times; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

beforeEach(() => {
  clearAllDraftSnapshots();
  clearAllStoredAttempts();
  clearAllStoredSupplierAttempts();
  resetSupplierMatchCapability();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllDraftSnapshots();
  clearAllStoredAttempts();
  clearAllStoredSupplierAttempts();
  resetSupplierMatchCapability();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('F02b: supplier selection, duplicate warnings, recovery, and negative DOM transitions', () => {
  it('F02B-03: blocks matchOnly POST without confirmed capability and handles unexpected 201 write response', async () => {
    const spy = vi.spyOn(bff, 'request').mockImplementation(async (path, init) => {
      if (path === '/api/v1/ui/shell') {
        return new Response(
          JSON.stringify({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
          {status: 200, headers: {'content-type': 'application/json; charset=utf-8'}},
        );
      }
      throw new Error(`Unexpected call to ${path} (${init?.method ?? 'GET'})`);
    });

    // Legacy backend (no `capabilities.supplierMatch` in ui/shell): ZERO POSTs sent!
    await personaTransport.shell();
    const blocked = await personaTransport.matchSuppliers!({
      name: 'ООО «Север»',
      dedupFingerprint: 'ru.inn:7707083893',
    });
    expect(blocked.legacyResponse).toBe(true);
    expect(blocked.searchBlocked).toBe(true);
    expect(blocked.matches).toEqual([]);
    expect(spy).toHaveBeenCalledTimes(1); // only /api/v1/ui/shell

    // Backend advertises capability, then unexpectedly replies with 201 write payload on matchOnly!
    spy.mockImplementation(async path => {
      if (path === '/api/v1/ui/shell') {
        return new Response(
          JSON.stringify({
            active: CHIEF,
            destinations: [CHIEF],
            orgId: ORG_A,
            capabilities: {supplierMatch: true},
          }),
          {status: 200, headers: {'content-type': 'application/json; charset=utf-8'}},
        );
      }
      return new Response(
        JSON.stringify({
          data: {partyId: PTY_WINNER, kind: 'org', name: 'ООО «Старый»'},
          meta: {requestId: 'cmd_legacy_write', cmdReceiptId: CMD_1},
        }),
        {status: 201, headers: {'content-type': 'application/json; charset=utf-8'}},
      );
    });

    await personaTransport.shell();
    const unexpected = await personaTransport.matchSuppliers!({name: 'ООО «Старый»'});
    expect(unexpected.legacyResponse).toBe(true);
    expect(unexpected.unexpectedWrite).toMatchObject({
      partyId: PTY_WINNER,
      name: 'ООО «Старый»',
      kind: 'org',
    });
    expect(unexpected.cmdReceiptId).toBe(CMD_1);
    expect(unexpected.attemptKey).toMatch(/^idem_pm_/);

    // Mount DOM with unexpected write result -> stays uncertain, create/confirmCreate hidden, 0 second POST!
    const createSpy = vi.fn<NonNullable<PersonaTransport['createSupplier']>>();
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A, capabilities: {supplierMatch: true}}),
      activate: async () => {},
      screen: async () => makeChiefPage({capabilities: {supplierMatch: true}}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => unexpected,
      createSupplier: createSpy,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({capabilities: {supplierMatch: true}}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Старый»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();

    expect(host.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-retry-same-key]')).toBeNull();
    expect(host.querySelector<HTMLButtonElement>(`[data-af-supplier-candidate="${PTY_WINNER}"]`)).toBeTruthy();
    host.querySelector<HTMLButtonElement>(`[data-af-supplier-candidate="${PTY_WINNER}"]`)!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);
    expect(createSpy).not.toHaveBeenCalled();
    app.unmount();
  });

  it('verifies real personaTransport wire contract against POST /api/v1/org/parties', async () => {
    const captured: Array<{url: string; method: string; headers: Headers; body: Record<string, unknown>}> = [];
    const spy = vi.spyOn(bff, 'request').mockImplementation(async (path, init) => {
      if (path === '/api/v1/ui/shell') {
        return new Response(
          JSON.stringify({
            active: CHIEF,
            destinations: [CHIEF],
            orgId: ORG_A,
            capabilities: {supplierMatch: true},
          }),
          {status: 200, headers: {'content-type': 'application/json; charset=utf-8'}},
        );
      }
      const headers = new Headers(init?.headers);
      const body = init?.body ? JSON.parse(String(init.body)) as Record<string, unknown> : {};
      captured.push({url: path, method: init?.method ?? 'GET', headers, body});
      if (body['matchOnly'] === true) {
        return new Response(
          JSON.stringify({
            data: {
              matches: [{
                partyId: PTY_WINNER,
                kind: 'org',
                name: 'ООО «Север»',
                dedupFingerprint: 'ru.inn:7707083893',
                matchReason: 'dedup_fingerprint',
              }],
              duplicateFound: true,
              created: false,
            },
            meta: {requestId: 'cmd_req_1', policyEpoch: 1},
          }),
          {status: 200, headers: {'content-type': 'application/json; charset=utf-8'}},
        );
      }
      if (body['confirmCreate'] !== true) {
        throw await problem(409, 'aifina.party.duplicate_candidate', {
          requestId: 'cmd_dup_1',
          violations: [{field: '/name', code: 'normalized_name', message: `${PTY_WINNER} · ООО «Север»`}],
        });
      }
      return new Response(
        JSON.stringify({
          data: {partyId: PTY_NEW, kind: 'org', name: 'ООО Север', piiSubjectId: null},
          meta: {requestId: 'cmd_ok_1', cmdReceiptId: CMD_1, idempotencyReplayed: true, policyEpoch: 1},
        }),
        {
          status: 201,
          headers: {
            'content-type': 'application/json; charset=utf-8',
            'x-idempotency-replayed': 'true',
          },
        },
      );
    });

    await personaTransport.shell();
    const matchRes = await personaTransport.matchSuppliers!({
      name: 'ООО «Север»',
      dedupFingerprint: 'ru.inn:7707083893',
      searchQuery: 'Север',
    });
    expect(matchRes.duplicateFound).toBe(true);
    expect(matchRes.matches).toEqual([{
      partyId: PTY_WINNER,
      kind: 'org',
      name: 'ООО «Север»',
      dedupFingerprint: 'ru.inn:7707083893',
      matchReason: 'dedup_fingerprint',
    }]);

    await expect(
      personaTransport.createSupplier!({
        name: 'ООО Север',
        checkDuplicates: true,
        idempotencyKey: 'idem_party_unconf_0001',
      }),
    ).rejects.toMatchObject({
      status: 409,
      code: 'aifina.party.duplicate_candidate',
      violations: [{field: '/name', code: 'normalized_name', message: `${PTY_WINNER} · ООО «Север»`}],
    });

    const created = await personaTransport.createSupplier!({
      name: 'ООО Север',
      checkDuplicates: true,
      confirmCreate: true,
      idempotencyKey: 'idem_party_conf_000002',
    });
    expect(created).toEqual({
      partyId: PTY_NEW,
      name: 'ООО Север',
      kind: 'org',
      idempotencyReplayed: true,
      cmdReceiptId: CMD_1,
    });

    expect(spy).toHaveBeenCalledTimes(4);
    expect(captured).toHaveLength(3);
    for (const req of captured) {
      expect(req.url).toBe('/api/v1/org/parties');
      expect(req.method).toBe('POST');
      expect(req.headers.get('AiFina-Version')).toBe('2026-10-01');
      const idemKey = req.headers.get('Idempotency-Key') ?? '';
      expect(idemKey.length).toBeGreaterThanOrEqual(16);
      expect(idemKey.length).toBeLessThanOrEqual(128);
      expect(/\s/.test(idemKey)).toBe(false);
      // Boundary-Free Payload Law: never send orgId/tenantId/actorId in payload.
      expect(req.body['orgId']).toBeUndefined();
      expect(req.body['tenantId']).toBeUndefined();
      expect(req.body['actorId']).toBeUndefined();
    }
    expect(captured[0]!.body).toMatchObject({
      kind: 'org',
      name: 'ООО «Север»',
      dedupFingerprint: 'ru.inn:7707083893',
      searchQuery: 'Север',
      matchOnly: true,
    });
    expect(captured[2]!.body).toMatchObject({
      kind: 'org',
      name: 'ООО Север',
      checkDuplicates: true,
      confirmCreate: true,
    });
  });

  it('K3: handles race + interrupted create + reconcile + single card + reopen preserves draft and supplier', async () => {
    const serverParties: SupplierMatchCandidate[] = [];
    const createCalls: SupplierCreateInput[] = [];
    let failCreateOnce = true;

    const matchSuppliers = vi.fn<NonNullable<PersonaTransport['matchSuppliers']>>(async (input: SupplierMatchInput): Promise<SupplierMatchResult> => {
      const fp = input.dedupFingerprint?.trim();
      const normName = input.name.trim().toLowerCase();
      const hits = serverParties.filter(p =>
        (fp && p.dedupFingerprint === fp)
        || (normName && p.name.toLowerCase().includes(normName)),
      );
      return {matches: hits, duplicateFound: hits.length > 0};
    });

    const createSupplier = vi.fn<NonNullable<PersonaTransport['createSupplier']>>(async (input: SupplierCreateInput): Promise<SupplierCreateResult> => {
      createCalls.push(input);
      if (failCreateOnce) {
        failCreateOnce = false;
        // Meanwhile employee B registers the supplier first!
        serverParties.push({
          partyId: PTY_WINNER,
          kind: 'org',
          name: 'ООО «Север»',
          dedupFingerprint: 'ru.inn:7707083893',
          matchReason: 'dedup_fingerprint',
        });
        throw new TypeError('Failed to fetch');
      }
      throw await problem(409, 'aifina.party.duplicate_detected', {
        requestId: 'cmd_dup_exact',
        violations: [{field: '/dedupFingerprint', code: 'dedup_fingerprint', message: `${PTY_WINNER} · ООО «Север»`}],
      });
    });

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers,
      createSupplier,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      orgTitle: 'ООО «Чистая база»',
      period: '2026-12-01 — 2026-12-31',
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    // Open new receipt form and fill draft fields.
    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'ПСТ-101');
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="date"]')!, '2026-12-24');
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="sumText"]')!, '340.50');
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="note"]')!, 'Первое поступление');
    await flush();

    // Open supplier picker, search empty catalog, attempt create -> response drops!
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Север»');
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="fingerprint"]')!, 'ru.inn:7707083893');
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-note="1"]')?.textContent).toContain('Совпадения не найдены');

    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();

    // Uncertain attempt persisted, no blind retry performed, receipt fields untouched!
    expect(host.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-uncertain-badge="1"]')?.textContent).toBe('Проверяем результат');
    expect(host.querySelector('[data-af-supplier-retry-same-key]')).toBeNull();
    expect(createCalls).toHaveLength(1);
    expect(loadStoredSupplierAttempt(ORG_A)?.attemptKey).toBe(createCalls[0]!.idempotencyKey);
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-101');

    // Reconcile finds Employee B's winning supplier -> exact duplicate warning, NO confirmCreate override!
    host.querySelector<HTMLButtonElement>('[data-af-supplier-reconcile]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-duplicate-warning="detected"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(serverParties).toHaveLength(1);

    // Select winning confirmed supplier -> returns to receipt form with ALL fields intact.
    host.querySelector<HTMLButtonElement>(`[data-af-supplier-candidate="${PTY_WINNER}"]`)!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-picker]')).toBeNull();
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')?.value).toBe('ООО «Север»');
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-101');
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="sumText"]')?.value).toBe('340.50');
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="note"]')?.value).toBe('Первое поступление');
    expect(loadStoredSupplierAttempt(ORG_A)).toBeNull();

    // Window resize preserves draft and selected supplier.
    window.dispatchEvent(new Event('resize'));
    await flush();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);

    // Close and reopen receipt form -> shows SAME supplier and SAME draft.
    host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-draft]')).toBeNull();
    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')?.value).toBe('ООО «Север»');
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-101');
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="sumText"]')?.value).toBe('340.50');

    // Manual edit of counterparty name clears stale counterpartyId so name and ID cannot diverge.
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')!, 'Другой контрагент');
    await flush();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')).toBeNull();
    app.unmount();
  });

  it('handles disputed duplicate_candidate with Escape/cancel preserving previous selection, then confirmCreate with fresh Idempotency-Key', async () => {
    const createCalls: SupplierCreateInput[] = [];
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => ({
        matches: [{partyId: PTY_WINNER, name: 'ООО «Север»', matchReason: 'normalized_name'}],
        duplicateFound: true,
      }),
      createSupplier: async input => {
        createCalls.push(input);
        if (!input.confirmCreate) {
          throw await problem(409, 'aifina.party.duplicate_candidate', {
            requestId: 'cmd_cand_1',
            violations: [{field: '/name', code: 'normalized_name', message: `${PTY_WINNER} · ООО «Север»`}],
          });
        }
        return {partyId: PTY_NEW, name: input.name, kind: 'org'};
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'ПСТ-202');
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Север»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();

    // Disputed duplicate shows warning + candidate + explicit confirm button.
    expect(host.querySelector('[data-af-supplier-duplicate-warning="candidate"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeTruthy();

    // Select existing supplier first.
    host.querySelector<HTMLButtonElement>(`[data-af-supplier-candidate="${PTY_WINNER}"]`)!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);

    // Reopen picker and press Escape -> closes ONLY picker, preserves receipt form & selected supplier!
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    host.querySelector<HTMLElement>('section')!.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));
    await flush();
    expect(host.querySelector('[data-af-supplier-picker]')).toBeNull();
    expect(host.querySelector('[data-af-unsaved-draft="true"]')).toBeTruthy();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);

    // Reopen picker, cancel -> preserves previous supplier and draft.
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-cancel]')!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);

    // Reopen picker, create again -> disputed 409 -> confirmCreate uses a FRESH Idempotency-Key!
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ооо север');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    const unconfirmedKey = createCalls.at(-1)!.idempotencyKey;
    host.querySelector<HTMLButtonElement>('[data-af-supplier-confirm-create]')!.click();
    await flush();
    const confirmedCall = createCalls.at(-1)!;
    expect(confirmedCall.confirmCreate).toBe(true);
    expect(confirmedCall.idempotencyKey).not.toBe(unconfirmedKey);
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_NEW);
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-202');
    app.unmount();
  });

  it('F02B-01: name-only match during reconcile keeps attempt uncertain, forbids confirmCreate, and replays original key to single card', async () => {
    const serverParties: SupplierMatchCandidate[] = [];
    const committedByKey = new Map<string, SupplierCreateResult>();
    const createCalls: SupplierCreateInput[] = [];

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A, capabilities: {supplierMatch: true}}),
      activate: async () => {},
      screen: async () => makeChiefPage({capabilities: {supplierMatch: true}}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => ({matches: [...serverParties], duplicateFound: serverParties.length > 0}),
      createSupplier: async input => {
        createCalls.push(input);
        const existing = committedByKey.get(input.idempotencyKey);
        if (existing) {
          return {...existing, idempotencyReplayed: true};
        }
        // Commit succeeds server-side WITHOUT fingerprint, then response is dropped!
        const created: SupplierCreateResult = {
          partyId: PTY_NEW,
          name: input.name,
          kind: 'org',
          cmdReceiptId: CMD_1,
        };
        committedByKey.set(input.idempotencyKey, created);
        serverParties.push({
          partyId: PTY_NEW,
          name: input.name,
          kind: 'org',
          matchReason: 'normalized_name',
        });
        throw new TypeError('Failed to fetch');
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({capabilities: {supplierMatch: true}}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'БЗФ-1');
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Без ИНН»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();

    const initialKey = createCalls[0]!.idempotencyKey;
    expect(host.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();

    // Reconcile returns ONLY a normalized_name match.
    host.querySelector<HTMLButtonElement>('[data-af-supplier-reconcile]')!.click();
    await flush();
    // MUST stay uncertain, MUST preserve initialKey, MUST forbid create/confirmCreate!
    expect(host.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-attempt-key]')?.getAttribute('data-af-supplier-attempt-key')).toBe(initialKey);
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(loadStoredSupplierAttempt(ORG_A)?.attemptKey).toBe(initialKey);

    // Replay with original key returns 201 replayed + receipt, independent read confirms 1 card!
    host.querySelector<HTMLButtonElement>('[data-af-supplier-retry-same-key]')!.click();
    await flush();
    expect(createCalls).toHaveLength(2);
    expect(createCalls[1]!.idempotencyKey).toBe(initialKey);
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_NEW);
    expect(host.querySelector('[data-af-unsaved-counterparty-receipt]')?.getAttribute('data-af-unsaved-counterparty-receipt')).toBe(CMD_1);
    expect(host.querySelector('[data-af-unsaved-counterparty-replayed="true"]')).toBeTruthy();
    expect(serverParties).toHaveLength(1);
    expect(loadStoredSupplierAttempt(ORG_A)).toBeNull();
    app.unmount();
  });

  it('F02B-02: cancel protects previous selection from late create response, and typing protects input from delayed match', async () => {
    let resolveCreate: ((v: SupplierCreateResult) => void) | null = null;
    let resolveFirstMatch: ((v: SupplierMatchResult) => void) | null = null;
    let matchCount = 0;

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async input => {
        matchCount++;
        if (matchCount === 1) {
          return new Promise<SupplierMatchResult>(resolve => { resolveFirstMatch = resolve; });
        }
        return {matches: [], duplicateFound: false, reason: input.name};
      },
      createSupplier: async () => new Promise<SupplierCreateResult>(resolve => { resolveCreate = resolve; }),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    // Seed initial confirmed supplier PTY_WINNER in the receipt form.
    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')!, 'ООО «Прежний»');
    await flush();

    // Start delayed match for "Первый", then change input to "Второй" before it resolves!
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'Первый');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'Второй');
    await flush();
    resolveFirstMatch!({
      matches: [{partyId: PTY_WINNER, name: 'ООО «Устаревший»', matchReason: 'normalized_name'}],
      duplicateFound: true,
    });
    await flush();
    expect(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')?.value).toBe('Второй');
    expect(host.querySelector('[data-af-supplier-candidates]')).toBeNull();

    // Start createSupplier for "Второй", immediately click "Отмена", then resolve late 201!
    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-cancel]')!.click();
    await flush();
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')?.value).toBe('ООО «Прежний»');

    resolveCreate!({partyId: PTY_NEW, name: 'Второй', kind: 'org', cmdReceiptId: CMD_1});
    await flush();
    // Form value MUST remain untouched; late created card is recorded as unapplied outcome!
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')?.value).toBe('ООО «Прежний»');
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-unapplied-hint="1"]')).toBeTruthy();

    // Reopen picker -> shows unapplied result and receipt so user can explicitly apply it!
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-unapplied="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-receipt]')?.getAttribute('data-af-supplier-receipt')).toBe(CMD_1);
    expect(host.querySelector<HTMLButtonElement>(`[data-af-supplier-candidate="${PTY_NEW}"]`)).toBeTruthy();
    app.unmount();
  });

  it('F02B-04: 403 on reconcile preserves uncertain attempt key, masks details, and reconciles after access restored', async () => {
    const createCalls: SupplierCreateInput[] = [];
    let matchMode: 'forbidden' | 'empty' = 'forbidden';

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => {
        if (matchMode === 'forbidden') throw await problem(403, 'aifina.auth.forbidden', {requestId: 'req-403-rec'});
        return {matches: [], duplicateFound: false};
      },
      createSupplier: async input => {
        createCalls.push(input);
        if (createCalls.length === 1) throw new TypeError('Failed to fetch');
        return {partyId: PTY_NEW, name: input.name, kind: 'org', idempotencyReplayed: true, cmdReceiptId: CMD_1};
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Секрет»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    const initialKey = createCalls[0]!.idempotencyKey;

    // 403 on reconcile MUST preserve attemptKey & storage while hiding sensitive inputs/candidates!
    host.querySelector<HTMLButtonElement>('[data-af-supplier-reconcile]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-error="auth"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-field="name"]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-candidates]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-retry-same-key]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-attempt-key]')?.getAttribute('data-af-supplier-attempt-key')).toBe(initialKey);
    expect(loadStoredSupplierAttempt(ORG_A)?.attemptKey).toBe(initialKey);

    // Close and reopen picker -> attemptKey stays preserved!
    host.querySelector<HTMLButtonElement>('[data-af-supplier-cancel]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-attempt-key]')?.getAttribute('data-af-supplier-attempt-key')).toBe(initialKey);

    // Restore access for same role -> reconcile and replay EXACT same key with 0 duplicate effects!
    matchMode = 'empty';
    host.querySelector<HTMLButtonElement>('[data-af-supplier-reconcile]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-retry-same-key]')!.click();
    await flush();
    expect(createCalls).toHaveLength(2);
    expect(createCalls[1]!.idempotencyKey).toBe(initialKey);
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_NEW);
    app.unmount();
  });

  it('F02B-05: restores full receipt draft together with uncertain attempt, keeps PII out of sessionStorage, and handles heap wipe', async () => {
    const createCalls: SupplierCreateInput[] = [];
    let matchMode: 'prev' | 'unavailable' | 'empty' = 'prev';

    const api1: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => {
        if (matchMode === 'prev') {
          return {
            matches: [{partyId: PTY_WINNER, name: 'ООО «Прежний»', kind: 'org', matchReason: 'normalized_name'}],
            duplicateFound: true,
          };
        }
        if (matchMode === 'unavailable') throw await problem(503, 'aifina.infra.upstream_unavailable', {retryable: true});
        return {matches: [], duplicateFound: false};
      },
      createSupplier: async input => {
        createCalls.push(input);
        if (createCalls.length === 1) {
          throw await problem(503, 'aifina.infra.upstream_unavailable', {retryable: true, requestId: 'req-drop-503'});
        }
        return {partyId: PTY_NEW, name: input.name, kind: 'org', idempotencyReplayed: true, cmdReceiptId: CMD_1};
      },
    };

    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api: api1,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app1.mount(host1);
    await flush();

    // Fill ALL receipt fields + select a previous confirmed supplier first.
    host1.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host1.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'ПСТ-505');
    setInput(host1.querySelector<HTMLInputElement>('[data-af-unsaved-field="date"]')!, '2026-12-25');
    setInput(host1.querySelector<HTMLInputElement>('[data-af-unsaved-field="sumText"]')!, '1250.75');
    setInput(host1.querySelector<HTMLInputElement>('[data-af-unsaved-field="note"]')!, 'Важное примечание');
    host1.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host1.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Прежний»');
    await flush();
    host1.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    host1.querySelector<HTMLButtonElement>(`[data-af-supplier-candidate="${PTY_WINNER}"]`)!.click();
    await flush();
    expect(host1.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);

    // Reopen picker and start creating another supplier -> 503 uncertain!
    matchMode = 'unavailable';
    host1.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host1.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Восток»');
    setInput(host1.querySelector<HTMLInputElement>('[data-af-supplier-field="fingerprint"]')!, 'ru.inn:7707000001');
    await flush();
    host1.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    const initialKey = createCalls[0]!.idempotencyKey;
    expect(host1.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();

    // Verify ZERO PII / amounts / draft bodies / tokens in sessionStorage!
    for (let i = 0; i < sessionStorage.length; i++) {
      const val = sessionStorage.getItem(sessionStorage.key(i)!) ?? '';
      expect(val).not.toContain('Восток');
      expect(val).not.toContain('7707000001');
      expect(val).not.toContain('ПСТ-505');
      expect(val).not.toContain('1250.75');
      expect(val).not.toContain('Важное примечание');
      expect(val).not.toContain('Прежний');
    }
    app1.unmount();

    // Simulate client remount: ALL receipt fields, previous supplier AND uncertain attempt restore together!
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api: api1,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    await flush();

    expect(host2.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-505');
    expect(host2.querySelector<HTMLInputElement>('[data-af-unsaved-field="date"]')?.value).toBe('2026-12-25');
    expect(host2.querySelector<HTMLInputElement>('[data-af-unsaved-field="sumText"]')?.value).toBe('1250.75');
    expect(host2.querySelector<HTMLInputElement>('[data-af-unsaved-field="note"]')?.value).toBe('Важное примечание');
    expect(host2.querySelector<HTMLInputElement>('[data-af-unsaved-field="counterparty"]')?.value).toBe('ООО «Прежний»');
    expect(host2.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_WINNER);
    expect(host2.querySelector('[data-af-supplier-pending-hint="1"]')).toBeTruthy();
    host2.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    expect(host2.querySelector('[data-af-supplier-attempt-key]')?.getAttribute('data-af-supplier-attempt-key')).toBe(initialKey);
    expect(host2.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')?.disabled).toBe(true);

    // Reconcile fails with 503 -> stays uncertain, retry button remains hidden.
    host2.querySelector<HTMLButtonElement>('[data-af-supplier-reconcile]')!.click();
    await flush();
    expect(host2.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    expect(host2.querySelector('[data-af-supplier-retry-same-key]')).toBeNull();

    // Reconcile succeeds with empty list -> retry with EXACT SAME attemptKey!
    matchMode = 'empty';
    host2.querySelector<HTMLButtonElement>('[data-af-supplier-reconcile]')!.click();
    await flush();
    host2.querySelector<HTMLButtonElement>('[data-af-supplier-retry-same-key]')!.click();
    await flush();

    expect(createCalls).toHaveLength(2);
    expect(createCalls[1]!.idempotencyKey).toBe(initialKey);
    expect(host2.querySelector('[data-af-unsaved-counterparty-id]')?.getAttribute('data-af-unsaved-counterparty-id')).toBe(PTY_NEW);
    expect(loadStoredSupplierAttempt(ORG_A)).toBeNull();
    app2.unmount();

    // Also simulate true full reload (heap wiped, only non-PII attemptKey remains in sessionStorage).
    const host3 = document.createElement('div');
    document.body.append(host3);
    const app3 = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api: api1,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app3.mount(host3);
    await flush();
    host3.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    host3.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host3.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «После F5»');
    await flush();
    createCalls.length = 0;
    host3.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    const f5Key = createCalls[0]!.idempotencyKey;
    app3.unmount();

    clearSupplierPayloadMemoryForTests();
    const restoredAfterHeapWipe = loadStoredSupplierAttempt(ORG_A);
    expect(restoredAfterHeapWipe?.attemptKey).toBe(f5Key);
    expect(restoredAfterHeapWipe?.searchName).toBe('');
    expect(restoredAfterHeapWipe?.dedupFingerprint).toBe('');
    expect(restoredAfterHeapWipe?.attemptPayloadKnown).toBe(false);
  });

  it('F02B-06: clears supplier attempt globally while unmounted and isolates two employees in the same org', async () => {
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      createSupplier: async () => { throw new TypeError('Failed to fetch'); },
    };

    // Part A: unmount -> session-expired while NO component is mounted -> remount SAME org!
    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app1.mount(host1);
    await flush();
    host1.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host1.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'СЕС-1');
    host1.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host1.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Сотрудник 1»');
    await flush();
    host1.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    expect(loadStoredSupplierAttempt(ORG_A)).not.toBeNull();
    app1.unmount();

    // Fire session-expired while component is UNMOUNTED!
    window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'expired'}}));
    expect(loadStoredSupplierAttempt(ORG_A)).toBeNull();

    // Also test logout event while unmounted.
    window.dispatchEvent(new Event('aifina:logout'));
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    await flush();
    expect(host2.querySelector('[data-af-supplier-pending-hint="1"]')).toBeNull();
    host2.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    host2.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    expect(host2.querySelector('[data-af-supplier-attempt-key]')).toBeNull();
    expect(host2.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')?.value).toBe('');
    app2.unmount();

    // Part B: two different employees (`actorScope`) in the SAME org without logout event!
    const hostA = document.createElement('div');
    document.body.append(hostA);
    const appA = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({actorId: 'usr_emp_a'}),
      api,
      active: true,
      orgId: ORG_A,
      actorScope: 'usr_emp_a',
      bookmark: () => {},
    });
    appA.mount(hostA);
    await flush();
    hostA.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(hostA.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'ЕМП-А');
    hostA.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(hostA.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Только А»');
    await flush();
    hostA.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    expect(loadStoredSupplierAttempt(ORG_A, undefined, 'usr_emp_a')).not.toBeNull();
    expect(loadStoredSupplierAttempt(ORG_A, undefined, 'usr_emp_b')).toBeNull();
    appA.unmount();

    const hostB = document.createElement('div');
    document.body.append(hostB);
    const appB = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({actorId: 'usr_emp_b'}),
      api,
      active: true,
      orgId: ORG_A,
      actorScope: 'usr_emp_b',
      bookmark: () => {},
    });
    appB.mount(hostB);
    await flush();
    expect(hostB.querySelector('[data-af-unsaved-draft]')).toBeNull();
    expect(hostB.querySelector('[data-af-supplier-pending-hint="1"]')).toBeNull();
    hostB.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    expect(hostB.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('');
    hostB.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    expect(hostB.querySelector('[data-af-supplier-attempt-key]')).toBeNull();
    expect(hostB.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')?.value).toBe('');
    appB.unmount();
  });

  it('supports legacy pre-F02a responses and rejects malformed empty partyId safely', async () => {
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => ({matches: [], duplicateFound: false, legacyResponse: true}),
      createSupplier: async () => ({partyId: '', name: 'Broken', kind: 'org'}),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'ЛЕГ-1');
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Старый сервер»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-legacy-warning="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeNull();

    // Also verify page.capabilities.supplierMatch === false blocks matchSuppliers completely (0 calls).
    const blockedMatch = vi.fn<NonNullable<PersonaTransport['matchSuppliers']>>();
    const hostBlocked = document.createElement('div');
    document.body.append(hostBlocked);
    const appBlocked = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({capabilities: {supplierMatch: false}}),
      api: {...api, matchSuppliers: blockedMatch},
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    appBlocked.mount(hostBlocked);
    await flush();
    hostBlocked.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    hostBlocked.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(hostBlocked.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Без поиска»');
    await flush();
    hostBlocked.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(blockedMatch).not.toHaveBeenCalled();
    expect(hostBlocked.querySelector('[data-af-supplier-legacy-warning="1"]')).toBeTruthy();
    expect(hostBlocked.querySelector('[data-af-supplier-create]')).toBeNull();
    appBlocked.unmount();

    // Also verify malformed empty partyId from createSupplier stays uncertain without setting counterpartyId.
    const hostMalformed = document.createElement('div');
    document.body.append(hostMalformed);
    const appMalformed = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api: {
        ...api,
        matchSuppliers: async () => ({matches: [], duplicateFound: false}),
        createSupplier: async () => ({partyId: '', name: 'Broken', kind: 'org'}),
      },
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    appMalformed.mount(hostMalformed);
    await flush();
    hostMalformed.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(hostMalformed.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'БРК-1');
    hostMalformed.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(hostMalformed.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Битый ответ»');
    await flush();
    hostMalformed.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    expect(hostMalformed.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    expect(hostMalformed.querySelector('[data-af-unsaved-counterparty-id]')).toBeNull();
    expect(hostMalformed.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('БРК-1');
    appMalformed.unmount();
    app.unmount();
  });

  it('negative DOM transitions: 403/503, org switch isolation, role switch, missing doc, unlock after posted, and history back', async () => {
    // Part A: 403 on supplier match hides candidates/create and preserves receipt draft.
    let matchBehavior: 'forbidden' | 'unavailable' | 'delayed' = 'forbidden';
    let resolveDelayed: ((v: SupplierMatchResult) => void) | null = null;
    const draft = makeDraft(DOC_1, 'УПД-184', ORG_A);
    let posted = false;

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: currentOrg}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        if (after === '=doc_missing') {
          return makeChiefPage({orgId: currentOrg, drafts: [], queueEmptyConfirmed: false, queueComplete: false});
        }
        return makeChiefPage({
          orgId: currentOrg,
          drafts: currentOrg === ORG_A && !posted ? [draft] : [],
          queueCount: currentOrg === ORG_A && !posted ? 1 : 0,
          queueEmptyConfirmed: currentOrg !== ORG_A || posted,
        });
      },
      search: async () => [],
      post: async d => {
        posted = true;
        return {aggregateId: d.id, cmdReceiptId: CMD_1, journalEntryId: JRN_1, orgId: d.orgId, revision: d.revision};
      },
      matchSuppliers: async () => {
        if (matchBehavior === 'forbidden') throw await problem(403, 'aifina.auth.forbidden', {requestId: 'req-403-pty'});
        if (matchBehavior === 'unavailable') throw await problem(503, 'aifina.infra.upstream_unavailable', {retryable: true, requestId: 'req-503-pty'});
        return new Promise<SupplierMatchResult>(resolve => { resolveDelayed = resolve; });
      },
    };

    let currentOrg = ORG_A;
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A, orgTitle: 'ООО «А»'});
    app.mount(host);
    await flush(8);

    // History back from detail pane returns to queue cleanly.
    host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_1}"]`)!.click();
    await flush(6);
    expect(host.querySelector(`[data-af-detail-pane="${DOC_1}"]`)).toBeTruthy();
    window.history.replaceState(null, '', '/');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush(6);
    expect(host.querySelector(`[data-af-detail-pane="${DOC_1}"]`)).toBeNull();

    // Missing document deep-link never auto-substitutes another draft.
    window.history.replaceState(null, '', '/?doc=doc_missing');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush(8);
    expect(host.querySelector('[data-af-doc-missing="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-detail-pane]')).toBeNull();

    // Post existing draft -> unlocks empty-confirmed receipt creation!
    host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_1}"]`)!.click();
    await flush(6);
    const postBtn = Array.from(host.querySelectorAll('button')).find(b => b.textContent?.includes('Post document'))!;
    postBtn.click();
    await flush(8);
    expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy();
    host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
    await flush(6);
    expect(host.querySelector('[data-af-empty-queue="1"]')).toBeTruthy();

    // Open receipt form and supplier picker -> test 403 and 503.
    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!, 'ПСТ-403');
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Закрытый»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-error="auth"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-candidates]')).toBeNull();
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-403');

    // 503 on match keeps draft intact.
    matchBehavior = 'unavailable';
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-error="error"]')).toBeTruthy();
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ПСТ-403');

    // Delayed Org A match ignored when switching to Org B!
    matchBehavior = 'delayed';
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(resolveDelayed).not.toBeNull();

    currentOrg = ORG_B;
    app.unmount();

    const hostB = document.createElement('div');
    document.body.append(hostB);
    const appB = createApp(AfPersonaShell, {api, orgId: ORG_B, orgTitle: 'ООО «Б»'});
    appB.mount(hostB);
    await flush(8);
    // Resolve stale Org A response after switch -> must not appear in Org B!
    resolveDelayed!({matches: [{partyId: PTY_WINNER, name: 'ООО «Север»', matchReason: 'dedup_fingerprint'}], duplicateFound: true});
    await flush();
    expect(hostB.querySelector('[data-af-supplier-candidates]')).toBeNull();
    expect(hostB.querySelector('[data-af-unsaved-draft]')).toBeNull();
    appB.unmount();
  });

  it('F02B-03-R1: keeps legacyBlocked true across repeated name and fingerprint edits until a valid non-legacy match', async () => {
    let returnLegacy = true;
    const createSpy = vi.fn<NonNullable<PersonaTransport['createSupplier']>>();
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => returnLegacy
        ? {matches: [], duplicateFound: false, legacyResponse: true}
        : {matches: [], duplicateFound: false},
      createSupplier: createSpy,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();

    const nameInput = host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!;
    const fpInput = host.querySelector<HTMLInputElement>('[data-af-supplier-field="fingerprint"]')!;
    setInput(nameInput, 'ООО «Старый»');
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();

    expect(host.querySelector('[data-af-supplier-legacy-warning="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();

    // Edit name twice and fingerprint twice — legacyBlocked MUST remain true!
    setInput(nameInput, 'ООО «Старый 1»');
    await flush();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    setInput(nameInput, 'ООО «Старый 2»');
    await flush();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeNull();

    setInput(fpInput, 'ru.inn:7707083893');
    await flush();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    setInput(fpInput, 'ru.inn:7707083894');
    await flush();
    expect(host.querySelector('[data-af-supplier-create]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-confirm-create]')).toBeNull();
    expect(createSpy).not.toHaveBeenCalled();

    // Valid non-legacy match response clears legacyBlocked and re-enables create.
    returnLegacy = false;
    host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-legacy-warning="1"]')).toBeNull();
    expect(host.querySelector('[data-af-supplier-create]')).toBeTruthy();
    expect(createSpy).not.toHaveBeenCalled();
    app.unmount();
  });

  it('F02B-03-R2: resets supplierMatchCapabilityConfirmed when shell() switches to another org without capabilities', async () => {
    let shellCall = 0;
    const spy = vi.spyOn(bff, 'request').mockImplementation(async (path, init) => {
      if (path === '/api/v1/ui/shell') {
        shellCall++;
        const payload = shellCall === 1
          ? {active: CHIEF, destinations: [CHIEF], orgId: ORG_A, capabilities: {supplierMatch: true}}
          : {active: CHIEF, destinations: [CHIEF], orgId: ORG_B};
        return new Response(
          JSON.stringify(payload),
          {status: 200, headers: {'content-type': 'application/json; charset=utf-8'}},
        );
      }
      throw new Error(`Unexpected call to ${path} (${init?.method ?? 'GET'})`);
    });

    await personaTransport.shell();
    // Switch org via shell() WITHOUT firing aifina:scope-changed and WITHOUT capabilities in response.
    await personaTransport.shell();

    const blocked = await personaTransport.matchSuppliers!({
      name: 'ООО «Орг Б»',
      dedupFingerprint: 'ru.inn:7707000002',
    });
    expect(blocked.legacyResponse).toBe(true);
    expect(blocked.searchBlocked).toBe(true);
    expect(blocked.matches).toEqual([]);
    expect(spy).toHaveBeenCalledTimes(2);
    expect(spy.mock.calls.every(([url]) => url === '/api/v1/ui/shell')).toBe(true);
  });
});
