// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';
import { parseMoneyDto } from '../transport/apiClient';
import {
  DealInvoices,
  SETTLEMENT_CONTRACT_VERSION_V2,
  SETTLEMENT_HISTORY_KIND_V2,
  SETTLEMENT_SCHEMA_VERSION_V2,
  SETTLEMENT_SNAPSHOT_KIND_V2,
  createHttpSettlementReadGateway,
  type SettlementHistoryRequestV2,
  type SettlementHistoryV2,
  type SettlementInvoiceRowV2,
  type SettlementReadGateway,
  type SettlementSnapshotV2,
} from './dealInvoices';

/**
 * Regression test for settlement movement history v2, reversal lineage, history-only 403,
 * offline 90s staleness, and Z301 failure isolation (`C58b`: Z296, Z298, Z299, Z301).
 *
 * Neighbor stubs explicitly marked:
 * - `gateway` / `vi.stubGlobal('fetch', ...)`: stubbed `sibling_settlement_v2` backend responses.
 */

const ORG_A = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const ORG_B = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W9';
const DEAL_D = '01963a80-7c10-7000-8000-0000000000da';
const DOC_A = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8A1';
const DOC_B = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8B2';
const BATCH_1 = 'sbt_01J9Z8K4M2N6P8Q0R2S4T6V8C1';
const BATCH_2 = 'sbt_01J9Z8K4M2N6P8Q0R2S4T6V8C2';
const BATCH_3 = 'sbt_01J9Z8K4M2N6P8Q0R2S4T6V8C3';

function money(minor: string, currency = 'RUB') {
  return parseMoneyDto({ minor, currency });
}

function makeRow(opts: {
  invoiceId: string;
  number: string;
  version: string;
  snapshot: string;
  total: string;
  paid: string;
  due: string;
  state: SettlementInvoiceRowV2['settlementState'];
  allowHistory?: boolean;
}): SettlementInvoiceRowV2 {
  const historyAvailable = opts.paid !== '0';
  const allowHistory = opts.allowHistory ?? historyAvailable;
  return {
    rowKey: `${ORG_A}:${DEAL_D}:${opts.invoiceId}:RUB`,
    invoiceId: opts.invoiceId,
    number: opts.number,
    date: '2026-12-16',
    currency: 'RUB',
    documentStatus: 'POSTED',
    settlementState: opts.state,
    documentRevision: '1',
    settlementVersion: opts.version,
    snapshot: opts.snapshot,
    totalGross: money(opts.total),
    paid: money(opts.paid),
    due: money(opts.due),
    openItemPresent: true,
    historyAvailable,
    discrepancyCode: null,
    allowedActions: allowHistory ? ['view', 'open', 'pdf', 'history'] : ['view', 'open', 'pdf'],
  };
}

function makeSnapshot(opts: {
  version: string;
  snapshot: string;
  items: readonly SettlementInvoiceRowV2[];
  complete?: boolean;
  nextCursor?: string | null;
  stalenessSeconds?: number;
  sourceTimeUtc?: string;
}): SettlementSnapshotV2 {
  const complete = opts.complete ?? true;
  const totalGross = opts.items.reduce((acc, r) => acc + BigInt(r.totalGross.minor), 0n);
  const paid = opts.items.reduce((acc, r) => acc + BigInt(r.paid.minor), 0n);
  const due = opts.items.reduce((acc, r) => acc + BigInt(r.due.minor), 0n);
  return {
    kind: SETTLEMENT_SNAPSHOT_KIND_V2,
    schemaVersion: SETTLEMENT_SCHEMA_VERSION_V2,
    contractVersion: SETTLEMENT_CONTRACT_VERSION_V2,
    orgId: ORG_A,
    role: 'sales_manager',
    policyEpoch: 7,
    mappingVersion: 1,
    assignmentEpoch: 1,
    dealUuid: DEAL_D,
    snapshot: opts.snapshot,
    settlementVersion: opts.version,
    sourceTimeUtc: opts.sourceTimeUtc ?? '2026-12-16T12:00:00Z',
    stalenessSeconds: opts.stalenessSeconds ?? 0,
    complete,
    totalsByCurrency: complete
      ? [
          {
            currency: 'RUB',
            totalGross: money(totalGross.toString()),
            paid: money(paid.toString()),
            due: money(due.toString()),
            invoiceCount: opts.items.length,
          },
        ]
      : null,
    items: opts.items,
    nextCursor: opts.nextCursor ?? null,
  };
}

function makeHistoryR13(overrides?: Partial<SettlementHistoryV2>): SettlementHistoryV2 {
  return {
    kind: SETTLEMENT_HISTORY_KIND_V2,
    schemaVersion: SETTLEMENT_SCHEMA_VERSION_V2,
    contractVersion: SETTLEMENT_CONTRACT_VERSION_V2,
    orgId: ORG_A,
    role: 'sales_manager',
    policyEpoch: 7,
    mappingVersion: 1,
    assignmentEpoch: 1,
    dealUuid: DEAL_D,
    invoiceId: DOC_A,
    currency: 'RUB',
    snapshot: 'snap_r13',
    settlementVersion: 'r13',
    sourceTimeUtc: '2026-12-16T12:05:00Z',
    stalenessSeconds: 0,
    complete: true,
    netPaid: money('500000'),
    due: money('500000'),
    movements: [
      {
        movementId: 'slg_01J9Z8K4M2N6P8Q0R2S4T6V8M1',
        batchId: BATCH_1,
        date: '2026-12-16',
        sign: '+',
        amount: money('400000'),
        kind: 'CLEARING',
        basisRef: 'je_01J9Z8K4M2N6P8Q0R2S4T6V8J1',
        reversalOfBatchId: null,
      },
      {
        movementId: 'slg_01J9Z8K4M2N6P8Q0R2S4T6V8M2',
        batchId: BATCH_2,
        date: '2026-12-16',
        sign: '+',
        amount: money('300000'),
        kind: 'CLEARING',
        basisRef: 'je_01J9Z8K4M2N6P8Q0R2S4T6V8J2',
        reversalOfBatchId: null,
      },
      {
        movementId: 'slg_01J9Z8K4M2N6P8Q0R2S4T6V8M3',
        batchId: BATCH_3,
        date: '2026-12-16',
        sign: '-',
        amount: money('200000'),
        kind: 'UNALLOCATION',
        basisRef: 'je_01J9Z8K4M2N6P8Q0R2S4T6V8J3',
        reversalOfBatchId: BATCH_1,
      },
    ],
    nextCursor: null,
    ...overrides,
  };
}

describe('DealInvoices settlement movement history and Z301 isolation (C58b)', () => {
  it('Z298: ignores unconfirmed refund hint, verifies r13 reversal lineage, links reversalOfBatchId, denies history on 403 while keeping rows, and restores focus', async () => {
    const r12Stale = makeSnapshot({
      version: 'r12',
      snapshot: 'snap_r12',
      stalenessSeconds: 45,
      items: [
        makeRow({ invoiceId: DOC_A, number: '183', version: 'r12', snapshot: 'snap_r12', total: '1000000', paid: '700000', due: '300000', state: 'PARTIAL' }),
        makeRow({ invoiceId: DOC_B, number: '184', version: 'r12', snapshot: 'snap_r12', total: '250000', paid: '0', due: '250000', state: 'UNPAID' }),
      ],
    });
    const r13 = makeSnapshot({
      version: 'r13',
      snapshot: 'snap_r13',
      items: [
        makeRow({ invoiceId: DOC_A, number: '183', version: 'r13', snapshot: 'snap_r13', total: '1000000', paid: '500000', due: '500000', state: 'PARTIAL' }),
        makeRow({ invoiceId: DOC_B, number: '184', version: 'r13', snapshot: 'snap_r13', total: '250000', paid: '0', due: '250000', state: 'UNPAID' }),
      ],
    });

    let currentSnap = r12Stale;
    let historyMode: 'ok' | 'forbidden' | 'broken_reversal' = 'ok';
    const historyRequests: SettlementHistoryRequestV2[] = [];

    const gateway: SettlementReadGateway = {
      async getSnapshot() {
        return currentSnap;
      },
      async getHistory(req) {
        historyRequests.push(req);
        if (historyMode === 'forbidden') {
          throw Object.assign(new Error('Forbidden ledger.entry.read'), { status: 403, code: 'aifina.authz.denied' });
        }
        if (historyMode === 'broken_reversal') {
          return makeHistoryR13({
            movements: [
              {
                movementId: 'slg_bad',
                batchId: BATCH_3,
                date: '2026-12-16',
                sign: '-',
                amount: money('200000'),
                kind: 'UNALLOCATION',
                basisRef: 'je_bad',
                reversalOfBatchId: null,
              },
            ],
          });
        }
        return makeHistoryR13();
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    el.dealUuid = DEAL_D;
    el.settlementGateway = gateway;
    el.settlementScope = { orgId: ORG_A, policyEpoch: 7 };
    document.body.append(el);

    try {
      await vi.waitFor(() => expect(el.settlementVersion).toBe('r12'));

      // Unconfirmed refund notification MUST NOT decrement paid; last verified r12 stays with staleness age 45s
      await el.notifyExternalSignal({ eventType: 'refund-pending', invoiceId: DOC_A, paidMinor: '-200000' });
      expect(el.settlementRows.find((r) => r.invoiceId === DOC_A)?.paid.minor).toBe('700000');
      expect(el.shadowRoot?.querySelector('[data-settlement-notice]')?.textContent).toContain('45 с');

      // Confirmed r13: a paid 500000 / due 500000, b paid 0 / due 250000, total due 750000
      currentSnap = r13;
      expect(await el.refreshSettlement()).toBe(true);
      expect(el.settlementRows.find((r) => r.invoiceId === DOC_A)?.paid.minor).toBe('500000');
      expect(el.settlementRows.find((r) => r.invoiceId === DOC_A)?.due.minor).toBe('500000');
      expect(el.settlementRows.find((r) => r.invoiceId === DOC_B)?.paid.minor).toBe('0');
      expect(el.settlementRows.find((r) => r.invoiceId === DOC_B)?.due.minor).toBe('250000');
      expect(el.settlementTotals?.[0]?.due.minor).toBe('750000');

      // History 403 keeps visible invoice rows intact and blocks history panel
      historyMode = 'forbidden';
      expect(await el.openSettlementHistory(DOC_A)).toBe(false);
      expect(el.settlementHistoryDenied).toBe(true);
      expect(el.settlementRows).toHaveLength(2);
      expect((el.shadowRoot?.querySelector('[data-settlement-history]') as HTMLElement).hidden).toBe(true);
      expect(el.shadowRoot?.querySelector('[data-settlement-notice]')?.textContent).toContain('Нет доступа к истории');

      // Restore history access and verify broken UNALLOCATION (missing reversalOfBatchId) is rejected
      el.restoreSettlementHistoryAccess();
      historyMode = 'broken_reversal';
      expect(await el.openSettlementHistory(DOC_A)).toBe(false);
      expect((el.shadowRoot?.querySelector('[data-settlement-history]') as HTMLElement).hidden).toBe(true);

      // Valid r13 history: 400000 + 300000 - 200000, bound to exact snapshot & version
      historyMode = 'ok';
      expect(await el.openSettlementHistory(DOC_A)).toBe(true);
      expect(historyRequests.at(-1)?.snapshot).toBe('snap_r13');
      expect(historyRequests.at(-1)?.settlementVersion).toBe('r13');
      expect(historyRequests.at(-1)?.currency).toBe('RUB');
      expect(el.settlementHistoryMovements).toHaveLength(3);

      // Click reversal link on UNALLOCATION -> highlights & focuses original CLEARING batch BATCH_1
      const revLink = el.shadowRoot?.querySelector(`[data-reversal-link="${BATCH_1}"]`) as HTMLButtonElement | null;
      expect(revLink).not.toBeNull();
      revLink!.click();
      expect(el.settlementHistoryHighlightedBatchId).toBe(BATCH_1);
      const sourceMove = el.shadowRoot?.querySelector(`li[data-batch-id="${BATCH_1}"]`) as HTMLElement | null;
      expect(sourceMove?.dataset.highlighted).toBe('true');

      // Revoking history-only access wipes open history immediately while leaving invoice rows intact
      el.revokeSettlementHistoryAccess();
      expect((el.shadowRoot?.querySelector('[data-settlement-history]') as HTMLElement).hidden).toBe(true);
      expect(el.settlementRows).toHaveLength(2);

      // Re-open and close via return button -> restores focus/selection on invoice row a
      el.restoreSettlementHistoryAccess();
      expect(await el.openSettlementHistory(DOC_A)).toBe(true);
      const backBtn = el.shadowRoot?.querySelector('[data-history-back="true"]') as HTMLButtonElement | null;
      backBtn!.click();
      expect((el.shadowRoot?.querySelector('[data-settlement-history]') as HTMLElement).hidden).toBe(true);
      expect(el.settlementSelectedInvoiceId).toBe(DOC_A);
      const selectedRow = el.shadowRoot?.querySelector(`li[data-invoice-id="${DOC_A}"]`) as HTMLElement | null;
      expect(selectedRow?.dataset.selected).toBe('true');

      // Verify live HTTP path for getHistory unwraps { data, meta }
      const fetchSpy = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(
        Response.json({ data: makeHistoryR13(), meta: { nextCursor: null, policyEpoch: 7 } }),
      );
      vi.stubGlobal('fetch', fetchSpy);
      const httpGw = createHttpSettlementReadGateway('/api/v1/seams/sibling', async () => 'tok-h');
      const liveHist = await httpGw.getHistory!(
        { dealUuid: DEAL_D, invoiceId: DOC_A, limit: 50, schemaVersion: '2.0', currency: 'RUB', snapshot: 'snap_r13', settlementVersion: 'r13' },
        new AbortController().signal,
      );
      expect(fetchSpy.mock.calls[0]?.[0]).toBe(
        `/api/v1/seams/sibling/deals/${DEAL_D}/invoices/${DOC_A}/settlement-history?limit=50&schemaVersion=2.0&currency=RUB&snapshot=snap_r13&settlementVersion=r13`,
      );
      expect(liveHist.netPaid.minor).toBe('500000');

      // Org switch clears both rows and open history in frame 1
      expect(await el.openSettlementHistory(DOC_A)).toBe(true);
      el.settlementScope = { orgId: ORG_B, policyEpoch: 1 };
      expect(el.settlementRows).toHaveLength(0);
      expect((el.shadowRoot?.querySelector('[data-settlement-history]') as HTMLElement).hidden).toBe(true);
    } finally {
      el.remove();
      vi.unstubAllGlobals();
    }
  });

  it('Z301: shows offline_stale age 90s on outage, drops totals on page-2 failure, currency mismatch, repeated cursor, and 403, then recovers cleanly', async () => {
    let nowMs = 1_766_822_400_000;
    const r12 = makeSnapshot({
      version: 'r12',
      snapshot: 'snap_r12',
      items: [
        makeRow({ invoiceId: DOC_A, number: '183', version: 'r12', snapshot: 'snap_r12', total: '1000000', paid: '700000', due: '300000', state: 'PARTIAL' }),
        makeRow({ invoiceId: DOC_B, number: '184', version: 'r12', snapshot: 'snap_r12', total: '250000', paid: '0', due: '250000', state: 'UNPAID' }),
      ],
    });
    const r12Page1 = makeSnapshot({
      version: 'r12',
      snapshot: 'snap_r12_p',
      items: [makeRow({ invoiceId: DOC_A, number: '183', version: 'r12', snapshot: 'snap_r12_p', total: '1000000', paid: '700000', due: '300000', state: 'PARTIAL' })],
      nextCursor: 'cur_2',
      complete: true,
    });
    const r12DupCursor = makeSnapshot({
      version: 'r12',
      snapshot: 'snap_r12_dup',
      items: [makeRow({ invoiceId: DOC_A, number: '183', version: 'r12', snapshot: 'snap_r12_dup', total: '1000000', paid: '700000', due: '300000', state: 'PARTIAL' })],
      nextCursor: 'cur_loop',
      complete: true,
    });

    let mode: 'r12' | 'offline' | 'page2_fail' | 'currency_mismatch' | 'repeated_cursor' | 'forbidden' = 'r12';
    const gateway: SettlementReadGateway = {
      async getSnapshot(req) {
        if (mode === 'r12') return r12;
        if (mode === 'offline') throw new TypeError('Failed to fetch');
        if (mode === 'page2_fail') {
          if (req.cursor === 'cur_2') throw new TypeError('Network dropped on page 2');
          return r12Page1;
        }
        if (mode === 'currency_mismatch') {
          throw Object.assign(new Error('Currency mismatch'), { status: 409, code: 'aifina.conflict.currency_mismatch' });
        }
        if (mode === 'repeated_cursor') {
          return r12DupCursor;
        }
        throw Object.assign(new Error('Forbidden'), { status: 403, code: 'aifina.authz.denied' });
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    el.settlementClockMs = () => nowMs;
    el.dealUuid = DEAL_D;
    el.settlementGateway = gateway;
    el.settlementScope = { orgId: ORG_A, policyEpoch: 7 };
    document.body.append(el);

    try {
      await vi.waitFor(() => expect(el.settlementVersion).toBe('r12'));

      // 1. Offline after 90s -> keeps last verified slice with explicit age 90 s
      nowMs += 90_000;
      mode = 'offline';
      expect(await el.refreshSettlement()).toBe(false);
      expect(el.settlementState).toBe('offline_stale');
      expect(el.settlementStalenessSeconds).toBe(90);
      expect(el.shadowRoot?.querySelector('[data-settlement-notice]')?.textContent).toContain('Нет связи');
      expect(el.shadowRoot?.querySelector('[data-settlement-notice]')?.textContent).toContain('90 с');
      expect(el.settlementRows).toHaveLength(2);

      // 2. Page-2 abort -> incomplete, strictly NO total
      mode = 'page2_fail';
      expect(await el.refreshSettlement()).toBe(false);
      expect(el.settlementState).toBe('incomplete');
      expect(el.settlementTotals).toBeNull();
      expect((el.shadowRoot?.querySelector('[data-settlement-totals]') as HTMLElement).hidden).toBe(true);

      // 3. Currency mismatch -> strictly NO total
      mode = 'currency_mismatch';
      expect(await el.refreshSettlement()).toBe(false);
      expect(el.settlementState).toBe('currency_mismatch');
      expect(el.settlementTotals).toBeNull();

      // 4. Repeated cursor -> strictly NO total
      mode = 'repeated_cursor';
      expect(await el.refreshSettlement()).toBe(false);
      expect(el.settlementState).toBe('repeated_cursor');
      expect(el.settlementTotals).toBeNull();

      // 5. Revoked 403 -> NO summary, NO rows
      mode = 'forbidden';
      expect(await el.refreshSettlement()).toBe(false);
      expect(el.settlementState).toBe('forbidden');
      expect(el.settlementRows).toHaveLength(0);
      expect(el.settlementTotals).toBeNull();

      // 6. Recovery -> reloads full r12 cleanly
      mode = 'r12';
      expect(await el.refreshSettlement()).toBe(true);
      expect(el.settlementState).toBe('ready');
      expect(el.settlementRows).toHaveLength(2);
      expect(el.settlementTotals?.[0]?.due.minor).toBe('550000');
    } finally {
      el.remove();
    }
  });
});
