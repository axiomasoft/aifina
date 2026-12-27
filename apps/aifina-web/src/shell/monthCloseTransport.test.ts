// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createApp, nextTick, type App} from 'vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  COPILOT_ANALYTICS_CATALOG,
  COPILOT_ANALYTICS_REVISION,
  FINDING_REF_SCHEMA_V2,
  LEDGER_PRECHECK_CATALOG,
  LEDGER_PRECHECK_REVISION,
  LEDGER_TO_COPILOT_TRANSLATION_VERSION,
  MONTH_CLOSE_EXPORT_REVOKED_MESSAGE,
  findingRowKey,
  formatMoneyDiffMinor,
  type McExportArtifact,
  type McFindingItem,
} from './monthCloseReadiness';
import {personaTransport, PersonaProblem, type Destination, type Page, type PersonaTransport} from './personaTransport';
import {HttpProblem} from '../transport/http';
import type {UiSchemaV2} from '../transport/apiClient';

let mountedApp: App | null = null;
let container: HTMLElement | null = null;

afterEach(() => {
  mountedApp?.unmount();
  mountedApp = null;
  container?.remove();
  container = null;
  window.history.replaceState(null, '', '/');
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function flush(): Promise<void> {
  await Promise.resolve();
  await nextTick();
  await new Promise(resolve => setTimeout(resolve, 15));
  await nextTick();
}

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'Content-Type': 'application/json', ...headers},
  });
}

function makeL1Ref(params: {
  orgId?: string;
  bookCode?: string;
  postingPeriod?: string;
  checkVersion?: string;
  sourceCode: string;
  displayCode?: string;
  objectKind: string;
  objectId: string;
  actionRoute: string;
  includeTranslation?: boolean;
}) {
  return {
    schemaVersion: FINDING_REF_SCHEMA_V2,
    origin: {
      orgId: params.orgId ?? 'org_01JTESTA',
      bookCode: params.bookCode ?? 'RSBU',
      postingPeriod: params.postingPeriod ?? '2026-12',
      checkVersion: params.checkVersion ?? 'chk-alt-1',
      catalog: LEDGER_PRECHECK_CATALOG,
      revision: LEDGER_PRECHECK_REVISION,
      sourceCode: params.sourceCode,
      objectKind: params.objectKind,
      objectId: params.objectId,
    },
    ...(params.includeTranslation !== false && params.displayCode
      ? {
          translation: {
            targetCatalog: COPILOT_ANALYTICS_CATALOG,
            targetRevision: COPILOT_ANALYTICS_REVISION,
            displayCode: params.displayCode,
            translationVersion: LEDGER_TO_COPILOT_TRANSLATION_VERSION,
          },
        }
      : {}),
    severity: 'BLOCKING',
    source: 'LEDGER_PRECHECK',
    actionRoute: params.actionRoute,
  };
}

function makeChiefPage(orgId = 'org_01JTESTA'): Page {
  return {
    orgId,
    orgTitle: 'ООО Бета (повтор)',
    period: '2026-12',
    role: 'chief_accountant',
    screen: {
      document: {
        schemaJson: {
          schemaId: 'studio.chief_workbench',
          schemaVersion: 'aifina.ui/v2',
          revisionId: 'rev_01J00000000000000000000002' as UiSchemaV2['revisionId'],
          entityRef: 'fin.month_close',
          brandOklch: ['0.6', '0.12', '250'] as const,
          title: 'Рабочее место главбуха',
          root: {component: 'AfPage', id: 'root', children: []},
        },
      },
      bindings: {},
    },
    drafts: [],
    queueCount: 0,
    attentionCount: 0,
    queueEmptyConfirmed: true,
    queueComplete: true,
  };
}

async function mountShell(api: PersonaTransport): Promise<HTMLElement> {
  container = document.createElement('div');
  document.body.appendChild(container);
  mountedApp = createApp(AfPersonaShell, {api});
  mountedApp.mount(container);
  await flush();
  return container;
}

describe('J09b production personaTransport (L1+A1, drilldown, export)', () => {
  it('merges L1 preflight and A1 analytics.month_close_findings while keeping independent A1 rows and translations', async () => {
    const calledUrls: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        calledUrls.push(url);
        if (url.includes('/api/v1/ledger/periods/2026-12/preflight')) {
          return jsonResponse(
            {
              data: {
                orgId: 'org_01JTESTA',
                bookCode: 'RSBU',
                postingPeriod: '2026-12',
                checkVersion: 'l1-v2',
                passed: false,
                findings: [
                  {
                    ruleCode: 'MC-01',
                    severity: 'BLOCKING',
                    objectRef: 'acc_41',
                    message: 'Отрицательный остаток −850',
                    value: {minor: '-850', currency: 'RUB'},
                    findingRef: makeL1Ref({
                      sourceCode: 'MC-01',
                      objectKind: 'account',
                      objectId: 'acc_41',
                      actionRoute: 'ledger.account.entries',
                      includeTranslation: false,
                    }),
                  },
                ],
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        if (url.includes('/api/v1/metadata/views/analytics.month_close_findings')) {
          return jsonResponse(
            {
              data: {
                postingPeriod: '2026-12',
                scheduleSha256: 'sched-sha-abc',
                passed: false,
                rows: [
                  {
                    ruleCode: 'MC-01',
                    severity: 'BLOCKING',
                    objectRef: 'acc_41',
                    message: 'Отрицательный остаток −850 (переведено A1)',
                    value: {minor: '-850', currency: 'RUB'},
                    findingRef: makeL1Ref({
                      sourceCode: 'MC-01',
                      displayCode: 'MC-02',
                      objectKind: 'account',
                      objectId: 'acc_41',
                      actionRoute: 'ledger.account.entries',
                      includeTranslation: true,
                    }),
                  },
                  {
                    ruleCode: 'MC-01',
                    severity: 'WARNING',
                    objectRef: 'period_2026-12',
                    message: 'Самостоятельная проверка помощника A1',
                    findingRef: {
                      schemaVersion: FINDING_REF_SCHEMA_V2,
                      origin: {
                        orgId: 'org_01JTESTA',
                        bookCode: 'RSBU',
                        postingPeriod: '2026-12',
                        checkVersion: 'a1-v2',
                        catalog: COPILOT_ANALYTICS_CATALOG,
                        revision: COPILOT_ANALYTICS_REVISION,
                        sourceCode: 'MC-01',
                        objectKind: 'period',
                        objectId: 'period_2026-12',
                      },
                      severity: 'WARNING',
                      source: 'COPILOT_PREDICATE',
                      actionRoute: 'analytics.check',
                    },
                  },
                ],
                unmappedLedgerBlockers: [
                  {
                    ruleCode: 'MC-21',
                    severity: 'BLOCKING',
                    objectRef: 'finbridge_batch_7',
                    message: 'Нет пары для MC-21',
                    findingRef: makeL1Ref({
                      sourceCode: 'MC-21',
                      objectKind: 'batch',
                      objectId: 'finbridge_batch_7',
                      actionRoute: 'readonly.unmapped',
                      includeTranslation: false,
                    }),
                  },
                ],
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        return jsonResponse({detail: 'unexpected url ' + url}, 404);
      }),
    );

    const snap = await personaTransport.loadMonthCloseReadiness!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
    });

    expect(calledUrls.some(u => u.includes('/api/v1/ledger/periods/2026-12/preflight'))).toBe(true);
    expect(calledUrls.some(u => u.includes('/api/v1/metadata/views/analytics.month_close_findings'))).toBe(true);
    expect(snap.findings.length).toBe(2);
    expect(snap.findings.find(f => f.findingRef?.origin.catalog === LEDGER_PRECHECK_CATALOG)?.displayCode).toBe('MC-02');
    expect(snap.findings.some(f => f.findingRef?.source === 'COPILOT_PREDICATE')).toBe(true);
    expect(snap.unmappedLedgerBlockers.length).toBe(1);
    expect(snap.effectivePassed).toBe(false);
    expect(snap.reconciliationDigest).toBe('sched-sha-abc');
  });

  it('parses exact snake_case MonthCloseFindingRow wire format and merges v1 preflight with v2 A1 without duplicates (J09B-WIRE-01, J09B-MERGE-01)', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        if (url.includes('/api/v1/ledger/periods/2026-12/preflight')) {
          // Exact PrecheckReport wire format from PrecheckAuditEngine::from_sources (no findingRef, no legacyV1).
          return jsonResponse(
            {
              data: {
                postingPeriod: '2026-12',
                checksEvaluated: 36,
                passed: false,
                findings: [
                  {
                    ruleCode: 'MC-01',
                    severity: 'BLOCKING',
                    objectRef: 'acc_41',
                    message: 'Negative closing balance',
                  },
                  {
                    ruleCode: 'MC-12',
                    severity: 'BLOCKING',
                    objectRef: '2026-12',
                    message: 'Trial balance mismatch',
                  },
                  {
                    ruleCode: 'MC-21',
                    severity: 'BLOCKING',
                    objectRef: 'finbridge_batch_7',
                    message: 'Unmapped FinBridge quarantine blocker',
                  },
                ],
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        if (url.includes('/api/v1/metadata/views/analytics.month_close_findings')) {
          // Exact MonthCloseFindingsReport (camelCase envelope) with MonthCloseFindingRow (snake_case items).
          return jsonResponse(
            {
              data: {
                postingPeriod: '2026-12',
                scheduleSha256: 'sched-wire-01',
                packSha256: 'pack-wire-01',
                checksEvaluated: 36,
                passed: false,
                rows: [
                  {
                    rule_code: 'MC-02',
                    severity: 'BLOCKING',
                    object_ref: 'acc_41',
                    message: 'Negative closing balance',
                    finding_ref: makeL1Ref({
                      sourceCode: 'MC-01',
                      displayCode: 'MC-02',
                      objectKind: 'account',
                      objectId: 'acc_41',
                      actionRoute: 'ledger.account.entries',
                      includeTranslation: true,
                    }),
                  },
                  {
                    rule_code: 'MC-01',
                    severity: 'BLOCKING',
                    object_ref: '2026-12',
                    message: 'Trial balance mismatch',
                    finding_ref: makeL1Ref({
                      sourceCode: 'MC-12',
                      displayCode: 'MC-01',
                      objectKind: 'period',
                      objectId: '2026-12',
                      actionRoute: 'ledger.period.reconciliation',
                      includeTranslation: true,
                    }),
                  },
                  {
                    rule_code: 'MC-01',
                    severity: 'WARNING',
                    object_ref: 'period_2026-12',
                    message: 'Standalone copilot warning',
                    finding_ref: {
                      schemaVersion: FINDING_REF_SCHEMA_V2,
                      origin: {
                        orgId: 'org_01JTESTA',
                        bookCode: 'RSBU',
                        postingPeriod: '2026-12',
                        checkVersion: 'sched-wire-01',
                        catalog: COPILOT_ANALYTICS_CATALOG,
                        revision: COPILOT_ANALYTICS_REVISION,
                        sourceCode: 'MC-01',
                        objectKind: 'period',
                        objectId: 'period_2026-12',
                      },
                      severity: 'WARNING',
                      source: 'COPILOT_PREDICATE',
                      actionRoute: 'analytics.check',
                    },
                  },
                ],
                unmappedLedgerBlockers: [
                  {
                    rule_code: 'MC-21',
                    severity: 'BLOCKING',
                    object_ref: 'finbridge_batch_7',
                    message: 'Unmapped FinBridge quarantine blocker',
                    finding_ref: makeL1Ref({
                      sourceCode: 'MC-21',
                      objectKind: 'subledger',
                      objectId: 'finbridge_batch_7',
                      actionRoute: 'ledger.finbridge.quarantine',
                      includeTranslation: false,
                    }),
                  },
                ],
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        return jsonResponse({detail: 'unexpected url ' + url}, 404);
      }),
    );

    const snap = await personaTransport.loadMonthCloseReadiness!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
    });

    expect(snap.legacyV1).toBe(false);
    expect(snap.effectivePassed).toBe(false);
    expect(snap.reconciliationDigest).toBe('sched-wire-01');
    expect(snap.findings.length).toBe(3);
    expect(snap.findings.every(f => f.originConfirmed)).toBe(true);

    const translatedMc01 = snap.findings.find(
      f => f.findingRef?.origin.catalog === LEDGER_PRECHECK_CATALOG && f.ruleCode === 'MC-01',
    );
    expect(translatedMc01?.displayCode).toBe('MC-02');
    expect(translatedMc01?.objectRef).toBe('acc_41');

    const translatedMc12 = snap.findings.find(
      f => f.findingRef?.origin.catalog === LEDGER_PRECHECK_CATALOG && f.ruleCode === 'MC-12',
    );
    expect(translatedMc12?.displayCode).toBe('MC-01');
    expect(translatedMc12?.objectRef).toBe('2026-12');

    const standalone = snap.findings.find(f => f.findingRef?.source === 'COPILOT_PREDICATE');
    expect(standalone?.ruleCode).toBe('MC-01');
    expect(standalone?.displayCode).toBe('MC-01');
    expect(standalone?.objectRef).toBe('period_2026-12');

    expect(snap.unmappedLedgerBlockers.length).toBe(1);
    const mc21 = snap.unmappedLedgerBlockers[0];
    expect(mc21?.originConfirmed).toBe(true);
    expect(mc21?.ruleCode).toBe('MC-21');
    expect(mc21?.displayCode).toBe('MC-21');
    expect(mc21?.objectRef).toBe('finbridge_batch_7');
    expect(mc21?.unmappedLedgerBlocker).toBe(true);
  });

  it('rejects foreign/empty finding_ref.origin.orgId and keeps unmatched v1 ledger findings legacyV1=true (J09B-WIRE-01, J09B-MERGE-01)', async () => {
    const stubWithA1 = (a1Data: Record<string, unknown>, l1Findings: unknown[] = []) => {
      vi.stubGlobal(
        'fetch',
        vi.fn(async (input: RequestInfo | URL) => {
          const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
          if (url.includes('/preflight')) {
            return jsonResponse(
              {data: {postingPeriod: '2026-12', checksEvaluated: 36, passed: l1Findings.length === 0, findings: l1Findings}},
              200,
              {'x-aifina-org-id': 'org_01JTESTA'},
            );
          }
          return jsonResponse({data: a1Data}, 200, {'x-aifina-org-id': 'org_01JTESTA'});
        }),
      );
    };

    // Foreign orgId in snake_case finding_ref inside A1 rows -> 403.
    stubWithA1({
      postingPeriod: '2026-12',
      passed: false,
      rows: [
        {
          rule_code: 'MC-02',
          severity: 'BLOCKING',
          object_ref: 'acc_41',
          message: 'Foreign org row',
          finding_ref: makeL1Ref({
            orgId: 'org_01JOTHER',
            sourceCode: 'MC-01',
            displayCode: 'MC-02',
            objectKind: 'account',
            objectId: 'acc_41',
            actionRoute: 'ledger.account.entries',
          }),
        },
      ],
    });
    await expect(
      personaTransport.loadMonthCloseReadiness!({orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'}),
    ).rejects.toMatchObject({status: 403, code: 'aifina.auth.permission_denied'});

    // Foreign orgId in snake_case finding_ref inside unmappedLedgerBlockers -> 403.
    stubWithA1({
      postingPeriod: '2026-12',
      passed: false,
      rows: [],
      unmappedLedgerBlockers: [
        {
          rule_code: 'MC-21',
          severity: 'BLOCKING',
          object_ref: 'batch_99',
          message: 'Foreign org unmapped blocker',
          finding_ref: makeL1Ref({
            orgId: 'org_01JOTHER',
            sourceCode: 'MC-21',
            objectKind: 'subledger',
            objectId: 'batch_99',
            actionRoute: 'ledger.finbridge.quarantine',
            includeTranslation: false,
          }),
        },
      ],
    });
    await expect(
      personaTransport.loadMonthCloseReadiness!({orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'}),
    ).rejects.toMatchObject({status: 403, code: 'aifina.auth.permission_denied'});

    // Empty orgId in snake_case finding_ref -> fail-closed 403.
    stubWithA1({
      postingPeriod: '2026-12',
      passed: false,
      rows: [
        {
          rule_code: 'MC-02',
          severity: 'BLOCKING',
          object_ref: 'acc_41',
          message: 'Unscoped A1 row',
          finding_ref: makeL1Ref({
            orgId: '',
            sourceCode: 'MC-01',
            displayCode: 'MC-02',
            objectKind: 'account',
            objectId: 'acc_41',
            actionRoute: 'ledger.account.entries',
          }),
        },
      ],
    });
    await expect(
      personaTransport.loadMonthCloseReadiness!({orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'}),
    ).rejects.toMatchObject({status: 403, code: 'aifina.auth.permission_denied'});

    // Standalone COPILOT_PREDICATE with same rule_code/object_ref must NOT erase unconfirmed v1 L1 MC-01.
    stubWithA1(
      {
        postingPeriod: '2026-12',
        passed: true,
        rows: [
          {
            rule_code: 'MC-01',
            severity: 'WARNING',
            object_ref: 'acc_41',
            message: 'Standalone copilot warning',
            finding_ref: {
              schemaVersion: FINDING_REF_SCHEMA_V2,
              origin: {
                orgId: 'org_01JTESTA',
                bookCode: 'RSBU',
                postingPeriod: '2026-12',
                checkVersion: 'sched-wire-02',
                catalog: COPILOT_ANALYTICS_CATALOG,
                revision: COPILOT_ANALYTICS_REVISION,
                sourceCode: 'MC-01',
                objectKind: 'account',
                objectId: 'acc_41',
              },
              severity: 'WARNING',
              source: 'COPILOT_PREDICATE',
              actionRoute: 'analytics.check',
            },
          },
        ],
      },
      [{ruleCode: 'MC-01', severity: 'BLOCKING', objectRef: 'acc_41', message: 'Unconfirmed L1 blocker'}],
    );
    const snap = await personaTransport.loadMonthCloseReadiness!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
    });
    expect(snap.legacyV1).toBe(true);
    expect(snap.effectivePassed).toBe(false);
    expect(snap.findings.length).toBe(2);
    expect(snap.findings.some(f => !f.originConfirmed && f.ruleCode === 'MC-01')).toBe(true);
    expect(snap.findings.some(f => f.originConfirmed && f.findingRef?.source === 'COPILOT_PREDICATE')).toBe(true);

    // Mismatched postingPeriod in snake_case finding_ref -> 409.
    stubWithA1({
      postingPeriod: '2026-12',
      passed: false,
      rows: [
        {
          rule_code: 'MC-02',
          severity: 'BLOCKING',
          object_ref: 'acc_41',
          message: 'Wrong period row',
          finding_ref: makeL1Ref({
            postingPeriod: '2026-11',
            sourceCode: 'MC-01',
            displayCode: 'MC-02',
            objectKind: 'account',
            objectId: 'acc_41',
            actionRoute: 'ledger.account.entries',
          }),
        },
      ],
    });
    await expect(
      personaTransport.loadMonthCloseReadiness!({orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'}),
    ).rejects.toMatchObject({status: 409, code: 'aifina.ledger.finding_context_mismatch'});
  });

  it('preserves L1 blockers and surfaces sourceErrors separately when A1 fails with 422 or foreign org header', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        if (url.includes('/preflight')) {
          return jsonResponse({
            data: {
              orgId: 'org_01JTESTA',
              bookCode: 'RSBU',
              postingPeriod: '2026-12',
              checkVersion: 'l1-v2',
              passed: false,
              findings: [
                {
                  ruleCode: 'MC-12',
                  severity: 'BLOCKING',
                  objectRef: '2026-12',
                  message: 'Дисбаланс периода 230',
                  findingRef: makeL1Ref({
                    sourceCode: 'MC-12',
                    displayCode: 'MC-01',
                    objectKind: 'period',
                    objectId: '2026-12',
                    actionRoute: 'ledger.period.reconciliation',
                  }),
                },
              ],
            },
          });
        }
        return jsonResponse(
          {code: 'aifina.copilot.invalid_month_close_inputs', detail: 'missing tax inputs'},
          422,
          {'x-request-id': 'req_a1_422'},
        );
      }),
    );

    const snap = await personaTransport.loadMonthCloseReadiness!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
    });
    expect(snap.findings.length).toBe(1);
    expect(snap.sourceErrors.length).toBe(1);
    expect(snap.sourceErrors[0]?.sourceKey).toBe('analytics.month_close_findings');
    expect(snap.sourceErrors[0]?.blocksClose).toBe(true);
    expect(snap.effectivePassed).toBe(false);

    // Foreign org header in A1 must reject the entire readiness response with 403!
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        if (url.includes('/preflight')) {
          return jsonResponse({data: {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12', passed: true, findings: []}});
        }
        return jsonResponse(
          {data: {postingPeriod: '2026-12', passed: true, rows: []}},
          200,
          {'x-aifina-org-id': 'org_01JOTHER'},
        );
      }),
    );
    await expect(
      personaTransport.loadMonthCloseReadiness!({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        postingPeriod: '2026-12',
      }),
    ).rejects.toMatchObject({status: 403, code: 'aifina.auth.permission_denied'});
  });

  it('loads real OSV drilldown via /api/v1/reports/query, refuses silent substitution on missing account, and reads primary doc via /api/v1/docs/primary', async () => {
    const docId = 'doc_01JTESTDOC0000000000000001';
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        if (url.includes('/api/v1/reports/query')) {
          return jsonResponse(
            {
              data: {
                orgId: 'org_01JTESTA',
                bookCode: 'RSBU',
                pinnedWatermark: 'wm_81_161',
                totalRows: 161,
                rows: [
                  {
                    accountId: 'acc_41',
                    accountCode: '41',
                    closingDr: {minor: '49200', currency: 'RUB'},
                    closingCr: {minor: '0', currency: 'RUB'},
                    turnoverDr: {minor: '49200', currency: 'RUB'},
                    turnoverCr: {minor: '0', currency: 'RUB'},
                  },
                ],
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        if (url.includes(`/api/v1/docs/primary/${docId}`)) {
          return jsonResponse(
            {
              data: {
                id: docId,
                orgId: 'org_01JTESTA',
                header: {id: docId, totals: {gross: {minor: '49200', currency: 'RUB'}}},
                ext: {sellerTitle: {number: 'УПД-81'}},
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        return jsonResponse({detail: 'not found'}, 404);
      }),
    );

    const detail = await personaTransport.loadMonthCloseDrilldown!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
      findingKey: 'k1',
      actionRoute: 'ledger.account.entries',
      objectKind: 'account',
      objectId: 'acc_41',
      originConfirmed: true,
      sourceCode: 'MC-01',
      displayCode: 'MC-02',
    });
    expect(detail.title).toContain('41');
    expect(detail.value).toEqual({minor: '49200', currency: 'RUB'});
    expect(detail.listLength).toBe(161);
    expect(detail.readonlyOnly).toBe(false);

    // Missing account MUST fail with 404 (never silently substitute acc_41!).
    await expect(
      personaTransport.loadMonthCloseDrilldown!({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        postingPeriod: '2026-12',
        findingKey: 'k_miss',
        actionRoute: 'ledger.account.entries',
        objectKind: 'account',
        objectId: 'acc_99_missing',
        originConfirmed: true,
      }),
    ).rejects.toMatchObject({status: 404, code: 'aifina.ledger.object_not_found'});

    // Primary document drilldown for unconfirmed v1 stays readonlyOnly.
    const docDetail = await personaTransport.loadMonthCloseDrilldown!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
      findingKey: 'k_doc',
      actionRoute: 'ledger.document',
      objectKind: 'document',
      objectId: docId,
      originConfirmed: false,
    });
    expect(docDetail.primaryDocId).toBe(docId);
    expect(docDetail.readonlyOnly).toBe(true);
    expect(docDetail.value).toEqual({minor: '49200', currency: 'RUB'});
  });

  it('exports real PDF/XLSX via /api/v1/reports/export/{pdf,xlsx} and fails closed on 403 revocation or JSON error body', async () => {
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    let exportMode: 'ok' | '403' | 'json' | 'empty' = 'ok';
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        if (url.includes('/api/v1/reports/query')) {
          return jsonResponse(
            {
              data: {
                orgId: 'org_01JTESTA',
                bookCode: 'RSBU',
                pinnedWatermark: 'wm_export_161',
                totalRows: 161,
                rows: [],
              },
            },
            200,
            {'x-aifina-org-id': 'org_01JTESTA'},
          );
        }
        if (url.includes('/api/v1/reports/export/')) {
          if (exportMode === '403') {
            return jsonResponse({code: 'aifina.auth.permission_denied', detail: 'revoked'}, 403);
          }
          if (exportMode === 'json') {
            return jsonResponse({detail: 'unexpected json'}, 200);
          }
          if (exportMode === 'empty') {
            return new Response(new Uint8Array(0), {
              status: 200,
              headers: {'Content-Type': 'application/pdf', 'x-aifina-org-id': 'org_01JTESTA'},
            });
          }
          return new Response(new Uint8Array([0x25, 0x50, 0x44, 0x46]), {
            status: 200,
            headers: {'Content-Type': 'application/pdf', 'x-aifina-org-id': 'org_01JTESTA'},
          });
        }
        return jsonResponse({detail: 'not found'}, 404);
      }),
    );

    const art = await personaTransport.exportMonthClose!({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
      checkVersion: 'chk-alt',
      format: 'pdf',
    });
    expect(art.rowCount).toBe(161);
    expect(art.includesLastRow).toBe(true);
    expect(art.sliceVersion).toBe('wm_export_161');
    expect(clickSpy).toHaveBeenCalledTimes(1);

    exportMode = '403';
    await expect(
      personaTransport.exportMonthClose!({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        postingPeriod: '2026-12',
        checkVersion: 'chk-alt',
        format: 'xlsx',
      }),
    ).rejects.toBeInstanceOf(HttpProblem);

    exportMode = 'json';
    await expect(
      personaTransport.exportMonthClose!({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        postingPeriod: '2026-12',
        checkVersion: 'chk-alt',
        format: 'pdf',
      }),
    ).rejects.toBeInstanceOf(HttpProblem);

    exportMode = 'empty';
    await expect(
      personaTransport.exportMonthClose!({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        postingPeriod: '2026-12',
        checkVersion: 'chk-alt',
        format: 'pdf',
      }),
    ).rejects.toBeInstanceOf(HttpProblem);
  });

  it('replays Z156/Z158/Z159/Z165 with alternate second amounts through AfPersonaShell DOM', async () => {
    // Alternate money math checks (BigInt only, zero float/number).
    expect(formatMoneyDiffMinor({minor: '799', currency: 'RUB'}, {minor: '800', currency: 'RUB'})).toBe('-1 RUB');
    expect(formatMoneyDiffMinor({minor: '48350', currency: 'RUB'}, {minor: '49200', currency: 'RUB'})).toBe('-850 RUB');

    const findingD: McFindingItem = {
      ruleCode: 'MC-01',
      displayCode: 'MC-02',
      objectRef: 'acc_c_alt',
      message: 'Остаток −850 по документу Д-2',
      severity: 'BLOCKING',
      sourceLabel: `Книга (${LEDGER_PRECHECK_REVISION}) → Помощник (${COPILOT_ANALYTICS_REVISION})`,
      ownerRole: 'Главбух',
      itemCount: 1,
      findingRef: makeL1Ref({
        sourceCode: 'MC-01',
        displayCode: 'MC-02',
        objectKind: 'account',
        objectId: 'acc_c_alt',
        actionRoute: 'ledger.account.entries',
      }) as NonNullable<McFindingItem['findingRef']>,
      originConfirmed: true,
      autoFixAllowed: false,
      refreshRequired: false,
      unmappedLedgerBlocker: false,
      value: {minor: '-850', currency: 'RUB'},
      candidates: [{id: 'doc_d2', label: 'Документ Д-2', kind: 'document', docId: 'doc_d2'}],
    };
    const findingE: McFindingItem = {
      ruleCode: 'MC-12',
      displayCode: 'MC-01',
      objectRef: 'period_2026-12',
      message: 'Дисбаланс периода 230 по группе Е-2',
      severity: 'BLOCKING',
      sourceLabel: `Книга (${LEDGER_PRECHECK_REVISION}) → Помощник (${COPILOT_ANALYTICS_REVISION})`,
      ownerRole: 'Главбух',
      itemCount: 1,
      findingRef: makeL1Ref({
        sourceCode: 'MC-12',
        displayCode: 'MC-01',
        objectKind: 'period',
        objectId: 'period_2026-12',
        actionRoute: 'ledger.period.reconciliation',
      }) as NonNullable<McFindingItem['findingRef']>,
      originConfirmed: true,
      autoFixAllowed: false,
      refreshRequired: false,
      unmappedLedgerBlocker: false,
      value: {minor: '230', currency: 'RUB'},
      candidates: [{id: 'grp_e2', label: 'Группа Е-2', kind: 'posting_group'}],
    };
    const findingConflict: McFindingItem = {
      ruleCode: 'MC-01',
      displayCode: 'MC-02',
      objectRef: 'acc_conflict_alt',
      message: 'Конфликт версий 245001 и 245000',
      severity: 'BLOCKING',
      sourceLabel: `Книга (${LEDGER_PRECHECK_REVISION})`,
      ownerRole: 'Главбух',
      itemCount: 2,
      findingRef: makeL1Ref({
        sourceCode: 'MC-01',
        displayCode: 'MC-02',
        objectKind: 'account',
        objectId: 'acc_conflict_alt',
        actionRoute: 'ledger.account.entries',
      }) as NonNullable<McFindingItem['findingRef']>,
      originConfirmed: true,
      autoFixAllowed: false,
      refreshRequired: false,
      unmappedLedgerBlocker: false,
      value: {minor: '49200', currency: 'RUB'},
      listPosition: 81,
      listLength: 161,
      candidates: [
        {id: 'v_new', label: 'Версия 245001', kind: 'document', version: '245001', value: {minor: '245001', currency: 'RUB'}},
        {id: 'v_old', label: 'Версия 245000', kind: 'document', version: '245000', value: {minor: '245000', currency: 'RUB'}},
      ],
    };

    let fixedD = false;
    let revokeExport = false;
    const chiefDest: Destination = {
      role: 'chief_accountant',
      title: 'Главбух',
      screenKey: 'studio.chief_workbench',
      navSections: ['close', 'reports'],
    };
    const api: PersonaTransport = {
      shell: async () => ({
        active: chiefDest,
        destinations: [chiefDest],
        orgId: 'org_01JTESTA',
        orgTitle: 'ООО Бета (повтор)',
        period: '2026-12',
      }),
      activate: async () => {},
      screen: async () => makeChiefPage(),
      search: async () => [],
      post: async () => {
        throw new Error('read-only');
      },
      loadMonthCloseReadiness: async () => ({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        bookTitle: 'РСБУ (RSBU)',
        postingPeriod: '2026-12',
        checkVersion: fixedD ? 'chk-alt-2' : 'chk-alt-1',
        passed: false,
        effectivePassed: false,
        legacyV1: false,
        findings: fixedD ? [findingE, findingConflict] : [findingD, findingE, findingConflict],
        unmappedLedgerBlockers: [],
        sourceErrors: [],
      }),
      loadMonthCloseDrilldown: async req => ({
        findingKey: req.findingKey,
        originConfirmed: true,
        sourceCode: req.sourceCode ?? 'MC-01',
        displayCode: req.displayCode ?? 'MC-02',
        objectKind: req.objectKind,
        objectId: req.objectId,
        actionRoute: req.actionRoute,
        title: `Основание ${req.objectId}`,
        listPosition: req.position ?? 81,
        listLength: 161,
        candidates: findingD.candidates,
        readonlyOnly: false,
        value: {minor: fixedD ? '48350' : '49200', currency: 'RUB'},
      }),
      exportMonthClose: async req => {
        if (revokeExport) {
          throw await PersonaProblem.from(
            jsonResponse({code: 'aifina.auth.permission_denied', detail: 'revoked'}, 403),
          );
        }
        const art: McExportArtifact = {
          format: req.format,
          sliceVersion: fixedD ? 'chk-alt-2' : 'chk-alt-1',
          rowCount: 161,
          includesLastRow: true,
          fileName: `close_alt.${req.format}`,
          valueSummary: {minor: fixedD ? '48350' : '49200', currency: 'RUB'},
        };
        return art;
      },
    };

    const el = await mountShell(api);
    el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();

    // Filter ledger -> 3 items, open D-2, close, fix D-2 -> only E-2 and conflict remain.
    el.querySelector<HTMLButtonElement>('[data-af-mc-filter="ledger"]')?.click();
    await flush();
    expect(el.querySelectorAll('[data-af-mc-finding]').length).toBe(3);

    const keyD = findingRowKey(findingD);
    el.querySelector<HTMLButtonElement>(`[data-af-mc-finding="${keyD}"] button`)?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-drilldown="open"]')?.textContent).toContain('acc_c_alt');
    el.querySelector<HTMLButtonElement>('[data-af-mc-drilldown-back]')?.click();
    await flush();

    fixedD = true;
    el.querySelector<HTMLButtonElement>('[data-af-mc-check]')?.click();
    await flush();
    expect(el.querySelectorAll('[data-af-mc-finding]').length).toBe(2);
    expect(el.querySelector(`[data-af-mc-finding="${keyD}"]`)).toBeNull();
    expect(el.querySelector('[data-af-mc-filter="ledger"]')?.getAttribute('aria-pressed')).toBe('true');

    // PDF export OK (161 rows), XLSX export revoked (no partial file).
    el.querySelector<HTMLButtonElement>('[data-af-mc-export-pdf]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-export-complete]')?.textContent).toContain('161 строк, включая последнюю');
    revokeExport = true;
    el.querySelector<HTMLButtonElement>('[data-af-mc-export-xlsx]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-export-complete]')).toBeNull();
    expect(el.querySelector('[data-af-mc-export-revoked]')?.textContent).toContain(MONTH_CLOSE_EXPORT_REVOKED_MESSAGE);
  });
});
