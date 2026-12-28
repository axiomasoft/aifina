// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';
import { parseMoneyDto } from '../transport/apiClient';
import {
  DealInvoices,
  SETTLEMENT_CONTRACT_VERSION_V2,
  SETTLEMENT_SCHEMA_VERSION_V2,
  SETTLEMENT_SNAPSHOT_KIND_V2,
  createHttpSettlementReadGateway,
  type SettlementInvoiceRowV2,
  type SettlementReadGateway,
  type SettlementSnapshotRequestV2,
  type SettlementSnapshotV2,
} from './dealInvoices';

/**
 * Regression test for signal-only coalesced read-refresh (`C58a`: Z296, Z297, Z299, Z300).
 *
 * Neighbor stubs explicitly marked:
 * - `gateway` / `vi.stubGlobal('fetch', ...)`: stubbed `sibling_settlement_v2` backend responses.
 */

const ORG_A = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const ORG_B = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W9';
const DEAL_D = '01963a80-7c10-7000-8000-0000000000da';
const DOC_A = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8A1';
const DOC_B = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8B2';
const VAULT_PDF = 'vault://sha256/' + 'a'.repeat(64);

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
  status: SettlementInvoiceRowV2['settlementState'];
  vaulterRef?: string | null;
}): SettlementInvoiceRowV2 {
  return {
    rowKey: `${ORG_A}:${DEAL_D}:${opts.invoiceId}:RUB`,
    invoiceId: opts.invoiceId,
    number: opts.number,
    date: '2026-12-16',
    currency: 'RUB',
    documentStatus: 'POSTED',
    settlementState: opts.status,
    documentRevision: '1',
    settlementVersion: opts.version,
    snapshot: opts.snapshot,
    totalGross: money(opts.total),
    paid: money(opts.paid),
    due: money(opts.due),
    openItemPresent: true,
    historyAvailable: opts.paid !== '0',
    discrepancyCode: null,
    allowedActions: opts.paid !== '0' ? ['view', 'open', 'pdf', 'history'] : ['view', 'open'],
    vaulterRef: opts.vaulterRef ?? null,
  };
}

function makeSnapshot(opts: {
  orgId?: string;
  policyEpoch?: number;
  version: string;
  snapshot: string;
  items: readonly SettlementInvoiceRowV2[];
  nextCursor?: string | null;
  complete?: boolean;
  sourceTimeUtc?: string;
  stalenessSeconds?: number;
}): SettlementSnapshotV2 {
  const complete = opts.complete ?? true;
  const totalGross = opts.items.reduce((acc, r) => acc + BigInt(r.totalGross.minor), 0n);
  const paid = opts.items.reduce((acc, r) => acc + BigInt(r.paid.minor), 0n);
  const due = opts.items.reduce((acc, r) => acc + BigInt(r.due.minor), 0n);
  return {
    kind: SETTLEMENT_SNAPSHOT_KIND_V2,
    schemaVersion: SETTLEMENT_SCHEMA_VERSION_V2,
    contractVersion: SETTLEMENT_CONTRACT_VERSION_V2,
    orgId: opts.orgId ?? ORG_A,
    role: 'sales_manager',
    policyEpoch: opts.policyEpoch ?? 7,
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

function mountElement(gateway: SettlementReadGateway, orgId = ORG_A, policyEpoch = 7): DealInvoices {
  const el = document.createElement('aifina-deal-invoices') as DealInvoices;
  el.dealUuid = DEAL_D;
  el.settlementGateway = gateway;
  el.settlementScope = { orgId, policyEpoch, rightsVersion: policyEpoch };
  document.body.append(el);
  return el;
}

describe('DealInvoices settlement signal refresh (C58a)', () => {
  it('Z296 & Z297: reads on mount without events, never accumulates paidMinor, coalesces burst signals, and selects b beyond page 1', async () => {
    const snapshots: SettlementSnapshotV2[] = [
      // Initial mount: r10
      makeSnapshot({
        version: 'r10',
        snapshot: 'snap_r10',
        items: [
          makeRow({ invoiceId: DOC_A, number: '183', version: 'r10', snapshot: 'snap_r10', total: '1000000', paid: '0', due: '1000000', status: 'UNPAID' }),
          makeRow({ invoiceId: DOC_B, number: '184', version: 'r10', snapshot: 'snap_r10', total: '250000', paid: '0', due: '250000', status: 'UNPAID' }),
        ],
      }),
      // After first 400000 notification: r11
      makeSnapshot({
        version: 'r11',
        snapshot: 'snap_r11',
        items: [
          makeRow({ invoiceId: DOC_A, number: '183', version: 'r11', snapshot: 'snap_r11', total: '1000000', paid: '400000', due: '600000', status: 'PARTIAL' }),
          makeRow({ invoiceId: DOC_B, number: '184', version: 'r11', snapshot: 'snap_r11', total: '250000', paid: '0', due: '250000', status: 'UNPAID' }),
        ],
      }),
      // Two-page r12: page 1 has a (700000/300000 PARTIAL), page 2 has b (0/250000 UNPAID)
      makeSnapshot({
        version: 'r12',
        snapshot: 'snap_r12',
        items: [
          makeRow({ invoiceId: DOC_A, number: '183', version: 'r12', snapshot: 'snap_r12', total: '1000000', paid: '700000', due: '300000', status: 'PARTIAL' }),
        ],
        nextCursor: 'cur_page_2',
        complete: true,
      }),
      makeSnapshot({
        version: 'r12',
        snapshot: 'snap_r12',
        items: [
          makeRow({ invoiceId: DOC_B, number: '184', version: 'r12', snapshot: 'snap_r12', total: '250000', paid: '0', due: '250000', status: 'UNPAID' }),
        ],
        nextCursor: null,
        complete: true,
      }),
    ];

    let idx = 0;
    const requested: SettlementSnapshotRequestV2[] = [];
    const gateway: SettlementReadGateway = {
      async getSnapshot(req) {
        requested.push(req);
        if (req.cursor === 'cur_page_2') {
          return snapshots[3]!;
        }
        const snap = snapshots[Math.min(idx, 2)]!;
        idx = Math.min(idx + 1, 2);
        return snap;
      },
    };

    const el = mountElement(gateway);
    const paymentEvents = vi.fn();
    el.addEventListener('aifina:payment-settled', paymentEvents);
    el.addEventListener('aifina:invoice-created', paymentEvents);

    try {
      // Mount read fires automatically with zero events (r10)
      await vi.waitFor(() => expect(el.settlementVersion).toBe('r10'));
      expect(el.settlementRows).toHaveLength(2);
      expect(el.settlementRows[0]?.paid.minor).toBe('0');
      expect(el.settlementRows[0]?.due.minor).toBe('1000000');

      // Signal carrying cumulative 400000 -> refreshes r11
      await el.notifyExternalSignal({ eventType: 'payment-settled', paidMinor: '400000', status: 'PARTIAL' });
      expect(el.settlementVersion).toBe('r11');
      const a11 = el.settlementRows.find((r) => r.invoiceId === DOC_A);
      expect(a11?.paid.minor).toBe('400000');
      expect(a11?.due.minor).toBe('600000');

      // Burst of repeated incomplete signals (700000 + duplicate 700000 + invoice-created without currency)
      // Must NOT sum 400000 + 700000 and must coalesce concurrent reads!
      await Promise.all([
        el.notifyExternalSignal({ eventType: 'payment-settled', paidMinor: '700000', status: 'PARTIAL' }),
        el.notifyExternalSignal({ eventType: 'payment-settled', paidMinor: '700000', status: 'PARTIAL' }),
        el.notifyExternalSignal({ eventType: 'invoice-created', invoiceId: DOC_A }),
        el.notifyExternalSignal({ eventType: 'aifina.payment.reconciled.v1', status: 'paid', paidMinor: '1000000' }),
      ]);

      expect(el.settlementVersion).toBe('r12');
      expect(el.settlementCoalescedSignalCount).toBeGreaterThanOrEqual(1);
      // Wait for trailing coalesced read to settle
      await vi.waitFor(() => expect(el.settlementRows).toHaveLength(2));

      const a12 = el.settlementRows.find((r) => r.invoiceId === DOC_A);
      const b12 = el.settlementRows.find((r) => r.invoiceId === DOC_B);
      expect(a12?.paid.minor).toBe('700000');
      expect(a12?.due.minor).toBe('300000');
      expect(a12?.settlementState).toBe('PARTIAL');
      expect(b12?.paid.minor).toBe('0');
      expect(b12?.due.minor).toBe('250000');

      // Select b (came from page 2 beyond first page boundary)
      expect(el.selectSettlementInvoice(DOC_B)).toBe(true);
      expect(el.settlementSelectedInvoiceId).toBe(DOC_B);
      const selectedLi = el.shadowRoot?.querySelector(`li[data-invoice-id="${DOC_B}"]`) as HTMLElement | null;
      expect(selectedLi?.dataset.selected).toBe('true');
      expect(paymentEvents).not.toHaveBeenCalled();

      // Verify HTTP gateway uses exact live path & unwraps { data, meta } envelope
      const fetchSpy = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(
        Response.json({ data: snapshots[2], meta: { nextCursor: 'cur_page_2', policyEpoch: 7 } }),
      );
      vi.stubGlobal('fetch', fetchSpy);
      const httpGw = createHttpSettlementReadGateway('/api/v1/seams/sibling', async () => 'tok-1');
      const livePage = await httpGw.getSnapshot(
        { dealUuid: DEAL_D, limit: 50, schemaVersion: '2.0' },
        new AbortController().signal,
      );
      expect(fetchSpy.mock.calls[0]?.[0]).toBe(
        `/api/v1/seams/sibling/deals/${DEAL_D}/settlement-snapshot?limit=50&schemaVersion=2.0`,
      );
      expect(livePage.settlementVersion).toBe('r12');
    } finally {
      el.remove();
      vi.unstubAllGlobals();
    }
  });

  it('Z299 & Z300: ignores out-of-order r12 after r13, isolates foreign org signals, wipes first frame on org switch / revoke / expiry, and restores selection b', async () => {
    let releaseDelayed!: (snap: SettlementSnapshotV2) => void;
    const r13 = makeSnapshot({
      orgId: ORG_A,
      policyEpoch: 7,
      version: 'r13',
      snapshot: 'snap_r13',
      items: [
        makeRow({ invoiceId: DOC_A, number: '183', version: 'r13', snapshot: 'snap_r13', total: '1000000', paid: '500000', due: '500000', status: 'PARTIAL', vaulterRef: VAULT_PDF }),
        makeRow({ invoiceId: DOC_B, number: '184', version: 'r13', snapshot: 'snap_r13', total: '250000', paid: '0', due: '250000', status: 'UNPAID' }),
      ],
    });
    const r12 = makeSnapshot({
      orgId: ORG_A,
      policyEpoch: 7,
      version: 'r12',
      snapshot: 'snap_r12',
      items: [
        makeRow({ invoiceId: DOC_A, number: '183', version: 'r12', snapshot: 'snap_r12', total: '1000000', paid: '700000', due: '300000', status: 'PARTIAL' }),
      ],
    });

    let mode: 'r13' | 'r12' | 'delayed_pdf' | 'org_b' | 'r13_epoch8' = 'r13';
    const gateway: SettlementReadGateway = {
      async getSnapshot() {
        if (mode === 'r13') return r13;
        if (mode === 'r12') return r12;
        if (mode === 'delayed_pdf') {
          return new Promise<SettlementSnapshotV2>((resolve) => {
            releaseDelayed = resolve;
          });
        }
        if (mode === 'org_b') {
          return makeSnapshot({ orgId: ORG_B, policyEpoch: 1, version: 'r1', snapshot: 'snap_b1', items: [] });
        }
        return makeSnapshot({
          orgId: ORG_A,
          policyEpoch: 8,
          version: 'r13',
          snapshot: 'snap_r13_e8',
          items: r13.items.map((i) => ({ ...i, snapshot: 'snap_r13_e8' })),
        });
      },
    };

    const el = mountElement(gateway, ORG_A, 7);
    try {
      await vi.waitFor(() => expect(el.settlementVersion).toBe('r13'));
      expect(el.selectSettlementInvoice(DOC_B)).toBe(true);

      // Out-of-order r12 arriving after r13 MUST be ignored (due stays 500000)
      mode = 'r12';
      expect(await el.refreshSettlement()).toBe(false);
      expect(el.settlementVersion).toBe('r13');
      expect(el.settlementIgnoredStaleCount).toBe(1);
      expect(el.settlementRows.find((r) => r.invoiceId === DOC_A)?.due.minor).toBe('500000');

      // Z300: foreign company signal isolated (zero extra reads, zero changes)
      const readsBeforeForeign = el.settlementReadCount;
      expect(await el.notifyExternalSignal({ eventType: 'aifina.payment.reconciled.v1', orgId: ORG_B, status: 'paid' })).toBe(false);
      expect(el.settlementReadCount).toBe(readsBeforeForeign);

      // Start delayed r13 with PDF, then switch ORG_A -> ORG_B synchronously: first frame MUST have zero rows/PDF!
      mode = 'delayed_pdf';
      const pendingPdfRead = el.refreshSettlement();
      await vi.waitFor(() => expect(releaseDelayed).toBeTypeOf('function'));

      mode = 'org_b';
      el.settlementScope = { orgId: ORG_B, policyEpoch: 1 };
      // Check FIRST FRAME immediately (synchronously, before awaiting network):
      expect(el.shadowRoot?.querySelectorAll('[data-settlement-list] li')).toHaveLength(0);
      expect(el.shadowRoot?.querySelectorAll('[data-pdf-link]')).toHaveLength(0);
      expect(el.settlementRows).toHaveLength(0);
      expect(el.settlementTotals).toBeNull();

      // Release stale delayed r13 from ORG_A while in ORG_B -> MUST be discarded!
      releaseDelayed(r13);
      await pendingPdfRead;
      await vi.waitFor(() => expect(el.settlementState).toBe('empty_confirmed'));
      expect(el.shadowRoot?.querySelectorAll('[data-pdf-link]')).toHaveLength(0);
      expect(el.settlementRows).toHaveLength(0);

      // Re-admit ORG_A with epoch 8 & preselected b -> restored after fresh read
      mode = 'r13_epoch8';
      el.settlementScope = { orgId: ORG_A, policyEpoch: 8, selectedInvoiceId: DOC_B };
      await vi.waitFor(() => expect(el.settlementVersion).toBe('r13'));
      expect(el.settlementSelectedInvoiceId).toBe(DOC_B);
      expect(el.shadowRoot?.querySelectorAll('[data-pdf-link]')).toHaveLength(1);

      // Revoke p7 synchronously -> first frame wiped (rows, PDF, totals)
      el.revokeSettlementAccess();
      expect(el.settlementState).toBe('revoked');
      expect(el.shadowRoot?.querySelectorAll('[data-settlement-list] li')).toHaveLength(0);
      expect(el.shadowRoot?.querySelectorAll('[data-pdf-link]')).toHaveLength(0);
      expect(el.settlementTotals).toBeNull();

      // Restore after new admission in A -> b selection remembered
      el.settlementScope = { orgId: ORG_A, policyEpoch: 8 };
      await vi.waitFor(() => expect(el.settlementVersion).toBe('r13'));
      expect(el.settlementSelectedInvoiceId).toBe(DOC_B);

      // Expire after token TTL T synchronously -> first frame wiped
      el.expireSettlementSession();
      expect(el.settlementState).toBe('expired');
      expect(el.shadowRoot?.querySelectorAll('[data-settlement-list] li')).toHaveLength(0);
      expect(el.shadowRoot?.querySelectorAll('[data-pdf-link]')).toHaveLength(0);
    } finally {
      el.remove();
    }
  });
});
