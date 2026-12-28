// @vitest-environment happy-dom
import {createApp} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  parseJournalLookupResponse,
  classifyJournalReadError,
  personaTransport,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {HttpProblem} from '../transport/http';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {isValidPostReceipt} from '../workbench/postAttempts';
import fixture from '../generated/schemas/dual_persona.json';

const DOC_1 = 'doc_01J00000000000000000000001';
const ORG_1 = 'org_01J00000000000000000000001';
const ORG_2 = 'org_01J00000000000000000000002';
const CMD_1 = 'cmd_01J00000000000000000000001';
const CMD_2 = 'cmd_01J00000000000000000000002';
const GRP_1 = 'jrn_01J00000000000000000000001';
const JRN_RSBU = 'jrn_01J00000000000000000000011';
const JRN_MGMT = 'jrn_01J00000000000000000000012';

function makeDraft(): Draft {
  return {
    id: DOC_1,
    orgId: ORG_1,
    cmdId: CMD_1,
    revision: 1,
    idempotencyKey: 'idem-f11b-34050',
    date: '2026-10-15',
    number: 'PRI-001',
    ocrBoxes: [],
    lines: [
      {id: 'ln_1', amount: {minor: '10000', currency: 'RUB'}},
      {id: 'ln_2', amount: {minor: '24050', currency: 'RUB'}},
    ],
    resources: {},
  };
}

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json', ...headers},
  });
}

describe('F11b journal read separation and multi-book scoping (K9, K12)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('keeps confirmed post receipt when journal read fails with 503 and retries only read', async () => {
    let postCalls = 0;
    let journalCalls = 0;
    vi.stubGlobal('fetch', vi.fn(async (url: RequestInfo | URL) => {
      const target = String(url);
      if (target.includes('/post')) {
        postCalls += 1;
        return jsonResponse({
          data: {aggregateId: DOC_1, orgId: ORG_1, revision: 1},
          meta: {cmdReceiptId: CMD_1},
        });
      }
      if (target.includes('studio.journal')) {
        journalCalls += 1;
        if (journalCalls === 1) {
          return jsonResponse(
            {code: 'aifina.infra.network_unavailable', retryable: true},
            503,
            {'x-request-id': 'req_jrn_lost_1'},
          );
        }
        return jsonResponse({
          postingGroupId: GRP_1,
          cmdReceiptId: CMD_1,
          orgId: ORG_1,
          entries: [
            {journalEntryId: JRN_RSBU, bookCode: 'RSBU'},
            {journalEntryId: JRN_MGMT, bookCode: 'MGMT'},
          ],
        });
      }
      throw new Error(`Unexpected URL: ${target}`);
    }));

    const ack = await personaTransport.post(makeDraft());
    expect(postCalls).toBe(1);
    expect(journalCalls).toBe(1);
    expect(ack.aggregateId).toBe(DOC_1);
    expect(ack.cmdReceiptId).toBe(CMD_1);
    expect(ack.journalReadStatus).toBe('unavailable');
    expect(ack.journalRequestId).toBe('req_jrn_lost_1');
    expect(ack.journalEntryId).toBeUndefined();
    expect(ack.journalEntries).toEqual([]);

    // Retry ONLY the journal read; POST count must stay at 1.
    const retry = await personaTransport.readJournalGroup!(DOC_1, {
      expectedOrgId: ORG_1,
      expectedReceiptId: CMD_1,
    });
    expect(postCalls).toBe(1);
    expect(journalCalls).toBe(2);
    expect(retry.status).toBe('found');
    expect(retry.postingGroupId).toBe(GRP_1);
    expect(retry.entries.map(e => e.journalEntryId)).toEqual([JRN_RSBU, JRN_MGMT]);
  });

  it('distinguishes 403 forbidden (with support requestId) from missing record (404 / null)', async () => {
    vi.stubGlobal('fetch', vi.fn(async (url: RequestInfo | URL) => {
      const target = String(url);
      if (target.includes('/post')) {
        return jsonResponse({
          data: {aggregateId: DOC_1, orgId: ORG_1, revision: 1},
          meta: {cmdReceiptId: CMD_1},
        });
      }
      return jsonResponse(
        {code: 'aifina.authz.forbidden'},
        403,
        {'x-request-id': 'req_jrn_403'},
      );
    }));

    const ack = await personaTransport.post(makeDraft());
    expect(ack.cmdReceiptId).toBe(CMD_1);
    expect(ack.journalReadStatus).toBe('forbidden');
    expect(ack.journalRequestId).toBe('req_jrn_403');
    expect(ack.journalErrorCode).toBe('aifina.authz.forbidden');
    expect(ack.journalEntryId).toBeUndefined();

    // Missing record is explicitly not_found, distinct from forbidden.
    vi.stubGlobal('fetch', vi.fn(async () =>
      jsonResponse({journalEntryId: null}),
    ));
    const missing = await personaTransport.readJournalGroup!(DOC_1);
    expect(missing.status).toBe('not_found');
    expect(missing.legacyResponse).toBe(true);
    expect(missing.journalEntryId).toBeNull();
    expect(missing.status).not.toBe('forbidden');

    const classified404 = classifyJournalReadError(
      await HttpProblem.from(jsonResponse({code: 'aifina.docs.not_found'}, 404, {'x-request-id': 'req_404'})),
    );
    expect(classified404.status).toBe('not_found');
    expect(classified404.requestId).toBe('req_404');
  });

  it('does not leak journal entries on foreign receipt (mismatched orgId/aggregateId/revision)', async () => {
    const journalSpy = vi.fn();
    vi.stubGlobal('fetch', vi.fn(async (url: RequestInfo | URL) => {
      const target = String(url);
      if (target.includes('/post')) {
        return jsonResponse({
          data: {aggregateId: DOC_1, orgId: ORG_2, revision: 1},
          meta: {cmdReceiptId: CMD_2},
        });
      }
      journalSpy(target);
      return jsonResponse({journalEntryId: JRN_RSBU});
    }));

    const ack = await personaTransport.post(makeDraft());
    expect(ack.foreignReceipt).toBe(true);
    expect(journalSpy).not.toHaveBeenCalled();
    expect(ack.journalEntryId).toBeUndefined();
    expect(ack.journalReadStatus).toBeUndefined();
  });

  it('scopes multi-book groups by selected book, allowedBooks, authority, orgId, and receiptId', () => {
    const multiBook = {
      postingGroupId: GRP_1,
      cmdReceiptId: CMD_1,
      orgId: ORG_1,
      entries: [
        {journalEntryId: JRN_RSBU, bookCode: 'RSBU'},
        {journalEntryId: JRN_MGMT, bookCode: 'MGMT'},
      ],
    };

    // Full profile finds the whole group.
    const full = parseJournalLookupResponse(multiBook, {expectedOrgId: ORG_1, expectedReceiptId: CMD_1});
    expect(full.status).toBe('found');
    expect(full.entries).toHaveLength(2);
    expect(full.postingGroupId).toBe(GRP_1);

    // Selected book reveals only its own entry.
    const rsbuOnly = parseJournalLookupResponse(multiBook, {bookCode: 'RSBU'});
    expect(rsbuOnly.status).toBe('found');
    expect(rsbuOnly.entries.map(e => e.journalEntryId)).toEqual([JRN_RSBU]);
    expect(rsbuOnly.scopeMismatch).toBe(true);

    // Unauthorized book never reveals entries from another book.
    const deniedBook = parseJournalLookupResponse(multiBook, {bookCode: 'MGMT', allowedBooks: ['RSBU']});
    expect(deniedBook.status).toBe('forbidden');
    expect(deniedBook.entries).toEqual([]);
    expect(deniedBook.journalEntryId).toBeNull();

    // Revoked journal read ability hides entries even if caller passed a payload.
    const revoked = parseJournalLookupResponse(multiBook, {canReadJournal: false});
    expect(revoked.status).toBe('forbidden');
    expect(revoked.entries).toEqual([]);

    // Foreign receiptId or orgId is rejected.
    const wrongReceipt = parseJournalLookupResponse(multiBook, {expectedReceiptId: CMD_2});
    expect(wrongReceipt.status).toBe('not_found');
    expect(wrongReceipt.scopeMismatch).toBe(true);
    expect(wrongReceipt.entries).toEqual([]);

    const wrongOrg = parseJournalLookupResponse(multiBook, {expectedOrgId: ORG_2});
    expect(wrongOrg.status).toBe('not_found');
    expect(wrongOrg.scopeMismatch).toBe(true);
    expect(wrongOrg.entries).toEqual([]);

    // Legacy single-entry response remains compatible.
    const legacy = parseJournalLookupResponse({journalEntryId: JRN_RSBU});
    expect(legacy.status).toBe('found');
    expect(legacy.legacyResponse).toBe(true);
    expect(legacy.journalEntryId).toBe(JRN_RSBU);
  });

  it('reconcilePost recognizes multi-book entries and rethrows 403 instead of falling through', async () => {
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/actions/')) {
        return jsonResponse({
          envelopeKind: 'action_result',
          objectId: DOC_1,
          attemptKey: 'idem-f11b-34050',
          receiptId: CMD_1,
          result: 'accepted',
          effects: 1,
        });
      }
      if (url.includes(`/api/v1/docs/primary/${DOC_1}`)) {
        return jsonResponse({code: 'not_found'}, 404);
      }
      return jsonResponse({
        postingGroupId: GRP_1,
        cmdReceiptId: CMD_1,
        entries: [
          {journalEntryId: JRN_RSBU, bookCode: 'RSBU'},
          {journalEntryId: JRN_MGMT, bookCode: 'MGMT'},
        ],
      });
    }));
    const rec = await personaTransport.reconcilePost!(DOC_1, 1, 'idem-f11b-34050');
    expect(rec).toEqual({
      outcome: 'posted',
      journalEntryId: JRN_RSBU,
      cmdReceiptId: CMD_1,
      docId: DOC_1,
      idempotencyKey: 'idem-f11b-34050',
    });

    vi.stubGlobal('fetch', vi.fn(async () => jsonResponse(
      {code: 'aifina.authz.forbidden'},
      403,
      {'x-request-id': 'req_rec_403'},
    )));
    await expect(personaTransport.reconcilePost!(DOC_1, 1, 'idem-f11b-34050')).rejects.toMatchObject({
      status: 403,
      requestId: 'req_rec_403',
    });
  });

  it('wires journalReadStatus, multi-book entries, retry-read-only, forbidden+requestId, and foreignReceipt rejection in DetailSplitDocWorkbench', async () => {
    const draft: Draft = {
      ...makeDraft(),
      resources: {
        ln_1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'},
        ln_2: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_2'},
      },
    };
    expect(isValidPostReceipt(draft, {
      aggregateId: DOC_1,
      cmdReceiptId: CMD_1,
      orgId: ORG_1,
      revision: 1,
      foreignReceipt: true,
    })).toBe(false);

    const post = vi.fn<PersonaTransport['post']>(async () => ({
      aggregateId: DOC_1,
      cmdReceiptId: CMD_1,
      orgId: ORG_1,
      revision: 1,
      journalReadStatus: 'unavailable',
      journalEntries: [],
      journalRequestId: 'req_wb_503',
      journalReason: 'Ответ журнала потерян.',
    }));
    const readJournalGroup = vi.fn<NonNullable<PersonaTransport['readJournalGroup']>>(async () => ({
      status: 'found',
      postingGroupId: GRP_1,
      cmdReceiptId: CMD_1,
      journalEntryId: JRN_RSBU,
      entries: [
        {journalEntryId: JRN_RSBU, bookCode: 'RSBU', postingGroupId: GRP_1, orgId: ORG_1},
        {journalEntryId: JRN_MGMT, bookCode: 'MGMT', postingGroupId: GRP_1, orgId: ORG_1},
      ],
    }));
    const page: Page = {
      orgId: ORG_1,
      screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
      drafts: [draft],
      queueCount: 1,
    };
    const api: PersonaTransport = {
      shell: async () => ({active: {role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench'}, destinations: [], orgId: ORG_1}),
      activate: async () => {},
      screen: async () => page,
      search: async () => [],
      post,
      readJournalGroup,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page,
      api,
      active: true,
      orgId: ORG_1,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      const postBtn = await vi.waitFor(() => {
        const btn = Array.from(host.querySelectorAll('button')).find(b => b.textContent === 'Post document');
        expect(btn).toBeTruthy();
        return btn!;
      });
      postBtn.click();
      await vi.waitFor(() => {
        const art = host.querySelector(`[data-af-attempt-doc="${DOC_1}"]`);
        expect(art?.getAttribute('data-af-attempt-state')).toBe('posted');
        expect(art?.getAttribute('data-af-journal-read-status')).toBe('unavailable');
        expect(art?.textContent).toContain(CMD_1);
        expect(art?.textContent).toContain('req_wb_503');
      });
      expect(post).toHaveBeenCalledTimes(1);

      // Retry ONLY journal read; POST count stays 1 and multi-book group renders!
      host.querySelector<HTMLButtonElement>(`[data-af-retry-journal-read="${DOC_1}"]`)!.click();
      await vi.waitFor(() => {
        expect(host.querySelector(`[data-af-journal-group="${GRP_1}"]`)).toBeTruthy();
      });
      expect(post).toHaveBeenCalledTimes(1);
      expect(readJournalGroup).toHaveBeenCalledTimes(1);
      expect(readJournalGroup).toHaveBeenCalledWith(DOC_1, {
        expectedOrgId: ORG_1,
        expectedReceiptId: CMD_1,
      });
      expect(host.querySelector(`[data-af-journal-entry="${JRN_RSBU}"]`)?.textContent).toContain('RSBU');
      expect(host.querySelector(`[data-af-journal-entry="${JRN_MGMT}"]`)?.textContent).toContain('MGMT');

      // Now simulate 403 on journal read — receipt remains intact, forbidden alert shows requestId.
      readJournalGroup.mockResolvedValueOnce({
        status: 'forbidden',
        entries: [],
        journalEntryId: null,
        requestId: 'req_wb_403',
        errorCode: 'aifina.authz.forbidden',
        reason: 'Нет полномочий для чтения журнала.',
      });
      host.querySelector<HTMLButtonElement>(`[data-af-attempt-doc="${DOC_1}"] button`)!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-journal-forbidden="1"]')?.textContent).toContain('req_wb_403');
      });
      expect(host.querySelector(`[data-af-post-receipt="${CMD_1}"]`)).toBeTruthy();
      expect(host.querySelector('[data-af-journal-not-found="1"]')).toBeNull();
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
