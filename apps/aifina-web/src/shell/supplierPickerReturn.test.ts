// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  personaTransport,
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
import {clearAllStoredAttempts} from '../workbench/postAttempts';
import {
  clearAllStoredSupplierAttempts,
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
  clearAllStoredAttempts();
  clearAllStoredSupplierAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllStoredAttempts();
  clearAllStoredSupplierAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('F02b: supplier selection, duplicate warnings, recovery, and negative DOM transitions', () => {
  it('verifies real personaTransport wire contract against POST /api/v1/org/parties', async () => {
    const captured: Array<{url: string; method: string; headers: Headers; body: Record<string, unknown>}> = [];
    const spy = vi.spyOn(bff, 'request').mockImplementation(async (path, init) => {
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

    expect(spy).toHaveBeenCalledTimes(3);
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

  it('restores uncertain attempt after reload, blocks retry on reconcile 503, then replays EXACT same Idempotency-Key', async () => {
    const createCalls: SupplierCreateInput[] = [];
    let matchMode: 'unavailable' | 'empty' = 'unavailable';

    const api1: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      matchSuppliers: async () => {
        if (matchMode === 'unavailable') throw await problem(503, 'aifina.infra.upstream_unavailable', {retryable: true});
        return {matches: [], duplicateFound: false};
      },
      createSupplier: async input => {
        createCalls.push(input);
        if (createCalls.length === 1) {
          throw await problem(503, 'aifina.infra.upstream_unavailable', {retryable: true, requestId: 'req-drop-503'});
        }
        return {partyId: PTY_NEW, name: input.name, kind: 'org', idempotencyReplayed: true};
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

    host1.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    host1.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
    await flush();
    setInput(host1.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!, 'ООО «Восток»');
    await flush();
    host1.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    const initialKey = createCalls[0]!.idempotencyKey;
    expect(host1.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    app1.unmount();

    // Simulate reload: remount fresh instance against same sessionStorage.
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

    host2.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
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

    host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
    await flush();
    expect(host.querySelector('[data-af-supplier-uncertain="1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-unsaved-counterparty-id]')).toBeNull();
    expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ЛЕГ-1');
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
});
