// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Navigation, Page, PersonaTransport } from '../shell/personaTransport';
import fixture from '../generated/schemas/dual_persona.json';
import {
  REGCONTENT_APPLY_PATH,
  RULE_IMPACT_MSG_APPLY_DISABLED,
  RULE_IMPACT_MSG_CHANNEL_EXPIRED,
  RULE_IMPACT_MSG_FORBIDDEN,
  RULE_IMPACT_MSG_GOLDEN_REFUSED,
  RULE_IMPACT_MSG_INSTALL_DENIED,
  RULE_IMPACT_MSG_MISSING_RATIONALE,
  RULE_IMPACT_MSG_ORG_MISMATCH,
  RULE_IMPACT_MSG_SIGNED_BUNDLE_REQUIRED,
  RULE_IMPACT_MSG_TARGET_DISAPPEARED,
  RULE_IMPACT_MSG_UNKNOWN_OUTCOME,
  RULE_IMPACT_MSG_WRONG_PARENT,
  RULE_IMPACT_MSG_WRONG_SCOPE,
} from './ruleUpdateImpact';
import {
  RULE_UPDATE_PREVIEW_VIEW_KEY,
  createHttpRuleUpdatePorts,
} from './ruleUpdateImpactHttp';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const PACK_CODE = 'ru.base';
const PACK_SHA = 'a'.repeat(64);
const ATTEMPT_KEY = 'Q-reg-shell-001';

const SIGNED_BUNDLE = {
  target: `${PACK_CODE}/2.0.0`,
  archive: 'AA==',
  metadata: { semver: '2.0.0', packCode: PACK_CODE },
};

function jsonResponse(body: unknown, status = 200, requestId = 'req-test-1'): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      'content-type': 'application/json',
      'x-request-id': requestId,
    },
  });
}

function problemResponse(status: number, code: string, detail: string): Response {
  return jsonResponse(
    {
      type: `https://aifina.local/problems/${code}`,
      title: code,
      status,
      code,
      detail,
      correlationId: 'req-err-1',
    },
    status,
    'req-err-1',
  );
}

/**
 * Matches `PackImpactPreview` from `crates/aifina-tax/src/domain/pack_impact.rs`
 * wrapped in `SuccessEnvelope { data, meta }`.
 */
function makeLivePreviewEnvelope(overrides: Record<string, unknown> = {}) {
  return {
    data: {
      orgId: ORG_A,
      mutatesData: false,
      extendsLicense: false,
      confirmsFiling: false,
      packCode: PACK_CODE,
      incomingSemver: '2.0.0',
      incomingSha256: PACK_SHA,
      jurisdiction: 'RU',
      channel: 'stable',
      parentChangedSinceExpected: false,
      applicability: { status: 'APPLICABLE' },
      updateEntitlement: { status: 'ENTITLED', updatesUntilMs: 1_893_456_000_000 },
      canInstallNew: true,
      reconciliationKey: 'atcp://ru/amendment-2027-01-05',
      ruleImpacts: [
        {
          existingRuleId: 'r1',
          ruleKey: 'ru.base/r2',
          existingInterval: { validFrom: '2026-12-01', validTo: '2027-01-01' },
          incomingInterval: { validFrom: '2026-12-29', validTo: '2026-12-31' },
          split: {
            retainedBefore: { validFrom: '2026-12-01', validTo: '2026-12-29' },
            replaced: { validFrom: '2026-12-29', validTo: '2026-12-31' },
            retainedAfter: { validFrom: '2026-12-31', validTo: '2027-01-01' },
          },
        },
      ],
      affectedDocuments: [
        {
          snapshotId: 'R2',
          filingUnitId: 'tax_01JUNIT0000000000000000001',
          reportingPeriod: '2026-12',
          formCode: '1151001',
          status: 'FILED_LOCKED',
          packSha256: '1'.repeat(64),
          ruleSnapshotHash: '2'.repeat(64),
          knowledgeCutoffAtMs: 1_798_934_400_000,
          filedLocked: true,
        },
        {
          snapshotId: 'R3',
          filingUnitId: 'tax_01JUNIT0000000000000000001',
          reportingPeriod: '2026-12',
          formCode: '1151001',
          status: 'DRAFT',
          packSha256: '1'.repeat(64),
          ruleSnapshotHash: '3'.repeat(64),
          knowledgeCutoffAtMs: 1_799_193_600_000,
          filedLocked: false,
        },
      ],
      ...overrides,
    },
    meta: {
      requestId: 'req-preview-1',
      policyEpoch: 7,
      idempotencyReplayed: false,
    },
  };
}

function makeApi(dest: Destination, orgId = ORG_A): PersonaTransport {
  const screenFixture =
    dest.role === 'chief_accountant' ? fixture.chiefAccountant : fixture.owner;
  return {
    shell: async (): Promise<Navigation> => ({
      active: { ...dest },
      destinations: [{ ...dest }],
      orgId,
      orgTitle: orgId === ORG_A ? 'Организация А' : 'Организация Б',
      actorId: `usr_${dest.role}`,
      period: '2026-12',
      freshness: '2027-01-06T10:00:00Z',
      permissionsVersion: 'p7',
    }),
    activate: async () => {},
    screen: async (): Promise<Page> => ({
      screen: structuredClone(screenFixture) as unknown as Page['screen'],
      orgId,
      orgTitle: orgId === ORG_A ? 'Организация А' : 'Организация Б',
      actorId: `usr_${dest.role}`,
      period: '2026-12',
      freshness: '2027-01-06T10:00:00Z',
    }),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected persona post');
    },
  };
}

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 10)).then(() => nextTick());
}

describe('AfPersonaShell rule update impact integration + HTTP adapter (J27b-B1, J27b-B2)', () => {
  let unmount: (() => void) | null = null;
  let host: HTMLDivElement | null = null;

  afterEach(() => {
    unmount?.();
    host?.remove();
    unmount = null;
    host = null;
    window.history.replaceState(null, '', '/');
  });

  it('wires chief_accountant reports -> Обновления правил → Влияние over real HTTP preview, enforces role separation, and returns to taxes calculation', async () => {
    window.history.replaceState(null, '', `/?packId=${PACK_CODE}&period=2026-12&knowledgeAt=2027-01-06`);
    const calls: Array<{ url: string; method: string; headers: Headers }> = [];
    const fetchMock = vi.fn<typeof fetch>(async (input, init) => {
      const url = typeof input === 'string' ? input : input.toString();
      const headers = new Headers(init?.headers);
      calls.push({ url, method: init?.method ?? 'GET', headers });
      if (url.includes(`/api/v1/metadata/views/${RULE_UPDATE_PREVIEW_VIEW_KEY}`)) {
        return jsonResponse(makeLivePreviewEnvelope());
      }
      return problemResponse(404, 'aifina.not_found', 'unexpected endpoint');
    });

    const chiefDest: Destination = {
      role: 'chief_accountant',
      title: 'Главный бухгалтер',
      screenKey: 'studio.chief_accountant_workspace',
      navSections: ['primary_docs', 'taxes', 'reports', 'close'],
      permissionsVersion: 'p7',
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeApi(chiefDest, ORG_A),
      orgId: ORG_A,
      orgTitle: 'Организация А',
      ruleUpdatePorts: createHttpRuleUpdatePorts({ fetchImpl: fetchMock }),
      ruleUpdateAttemptKey: ATTEMPT_KEY,
      ruleUpdateSignedBundle: SIGNED_BUNDLE,
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();

    // Zero extra rail items added.
    expect(host.querySelectorAll('#af-shell-rail button[data-af-section]').length).toBe(4);

    // Real HTTP GET to tax.preview_pack_impact with org header.
    const previewCall = calls.find((c) => c.url.includes(RULE_UPDATE_PREVIEW_VIEW_KEY));
    expect(previewCall).toBeDefined();
    expect(previewCall!.method).toBe('GET');
    expect(previewCall!.headers.get('X-Aifina-Org-Id')).toBe(ORG_A);
    expect(decodeURIComponent(previewCall!.url)).toContain(`"packCode":"${PACK_CODE}"`);

    // Panel renders boundary split on both sides and marks base return as sent/immutable.
    expect(host.querySelector('[data-af-rule-updates-panel]')).not.toBeNull();
    expect(host.querySelector('[data-testid="rule-impact-doc-count"]')?.textContent).toBe('2');
    expect(host.querySelector('[data-testid="rule-base-sent-badge"]')?.textContent).toContain('не заменяется');
    expect(host.querySelector('[data-testid="boundary-row-2026-12-01"]')?.textContent).toContain('r1');
    expect(host.querySelector('[data-testid="boundary-row-2026-12-29"]')?.textContent).toContain('ru.base/r2');
    expect(host.querySelector('[data-testid="boundary-row-2026-12-31"]')?.textContent).toContain('r1');

    // Chief accountant has tax.register.read ONLY: install button disabled with clear reason.
    const installBtn = host.querySelector<HTMLButtonElement>('[data-testid="btn-install-rule-pack"]')!;
    expect(installBtn.disabled).toBe(true);
    expect(host.querySelector('[data-testid="install-disabled-reason"]')?.textContent).toBe(
      RULE_IMPACT_MSG_INSTALL_DENIED,
    );
    expect(calls.some((c) => c.url.includes(REGCONTENT_APPLY_PATH))).toBe(false);

    // Return to calculation switches chief_accountant back to taxes view.
    host.querySelector<HTMLButtonElement>('[data-testid="btn-return-calc"]')!.click();
    await flush();
    expect(host.querySelector('[data-af-chief-taxes-view]')).not.toBeNull();
    expect(new URLSearchParams(window.location.search).get('section')).toBe('taxes');
  });

  it('handles org_admin apply, network drop -> unknown_outcome surviving tab switch -> 503-safe journal reconciliation by Idempotency-Key -> org switch wipe', async () => {
    let applyMode: 'drop' | 'disabled_503' | 'golden_422' = 'drop';
    let postCount = 0;
    let lastIdemKey = '';
    const fetchMock = vi.fn<typeof fetch>(async (input, init) => {
      const url = typeof input === 'string' ? input : input.toString();
      const headers = new Headers(init?.headers);
      if (url.includes(`/api/v1/metadata/views/${RULE_UPDATE_PREVIEW_VIEW_KEY}`)) {
        return jsonResponse(makeLivePreviewEnvelope());
      }
      if (url.endsWith(REGCONTENT_APPLY_PATH) && init?.method === 'POST') {
        postCount += 1;
        lastIdemKey = headers.get('Idempotency-Key') ?? '';
        expect(headers.get('X-Aifina-Org-Id')).toBe(ORG_A);
        if (applyMode === 'drop') {
          throw new TypeError('network dropped after commit');
        }
        if (applyMode === 'disabled_503') {
          return problemResponse(
            503,
            'aifina.tax.regcontent_apply_disabled',
            'regulatory content bundle application is closed; installer journal reads remain available',
          );
        }
        return problemResponse(
          422,
          'aifina.tax.atcp_golden_dry_run_failed',
          'refusal recorded in the tax audit log',
        );
      }
      if (url.includes(`/api/v1/actions/${encodeURIComponent(ATTEMPT_KEY)}/result`)) {
        return jsonResponse({
          data: {
            attemptKey: ATTEMPT_KEY,
            orgId: ORG_A,
            receiptId: 'rec_reg_001',
            result: 'accepted',
            effects: 1,
            idempotencyReplayed: true,
            packCode: PACK_CODE,
            semver: '2.0.0',
            recordedAt: '2027-01-06T10:05:00Z',
            sourceRef: 'atcp://ru/amendment-2027-01-05',
          },
          meta: { requestId: 'req-jrn-1', policyEpoch: 7, idempotencyReplayed: true },
        });
      }
      return problemResponse(404, 'aifina.action.not_found', 'not found');
    });

    const adminDest: Destination = {
      role: 'org_admin',
      title: 'Администратор организации',
      screenKey: 'studio.org_admin_workspace',
      navSections: ['plugins', 'studio', 'org_settings', 'roles'],
      permissionsVersion: 'p7',
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeApi(adminDest, ORG_A),
      orgId: ORG_A,
      orgTitle: 'Организация А',
      ruleUpdatePorts: createHttpRuleUpdatePorts({
        fetchImpl: fetchMock,
        previewFilters: { packCode: PACK_CODE },
        signedBundlePayload: SIGNED_BUNDLE,
      }),
      ruleUpdateAttemptKey: ATTEMPT_KEY,
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();

    // Navigate org_admin to plugins section, then open rule updates from its header.
    const pluginsRailBtn = host.querySelector<HTMLButtonElement>('#af-shell-rail button[data-af-section="plugins"]');
    expect(pluginsRailBtn).not.toBeNull();
    pluginsRailBtn!.click();
    await flush();
    await flush();
    const openBtn = host.querySelector<HTMLButtonElement>('[data-af-rule-updates-open]');
    expect(openBtn).not.toBeNull();
    openBtn!.click();
    await flush();
    await flush();

    // Missing rationale keeps button disabled with explicit explanation.
    const installBtn = host.querySelector<HTMLButtonElement>('[data-testid="btn-install-rule-pack"]')!;
    expect(installBtn.disabled).toBe(true);
    expect(host.querySelector('[data-testid="install-disabled-reason"]')?.textContent).toBe(
      RULE_IMPACT_MSG_MISSING_RATIONALE,
    );

    // Provide rationale and submit -> response drops -> unknown_outcome blocks retry.
    const textarea = host.querySelector<HTMLTextAreaElement>('[data-testid="rule-rationale-input"]')!;
    textarea.value = 'Явный выбор поправки r2 на 29-30 декабря';
    textarea.dispatchEvent(new Event('input'));
    await flush();
    expect(installBtn.disabled).toBe(false);

    installBtn.click();
    await flush();
    await flush();
    expect(postCount).toBe(1);
    expect(lastIdemKey).toBe(ATTEMPT_KEY);
    expect(host.querySelector('[data-testid="rule-impact-alert"]')?.textContent).toBe(
      RULE_IMPACT_MSG_UNKNOWN_OUTCOME,
    );
    expect(installBtn.disabled).toBe(true);

    // Leave panel (destroying AfRuleUpdateImpactPanel) and re-enter -> unknown_outcome persists.
    host.querySelector<HTMLButtonElement>('[data-af-org-admin-rules-back]')!.click();
    await flush();
    expect(host.querySelector('[data-af-rule-updates-panel]')).toBeNull();

    host.querySelector<HTMLButtonElement>('[data-af-rule-updates-open]')!.click();
    await flush();
    await flush();
    expect(host.querySelector('[data-testid="rule-impact-alert"]')?.textContent).toBe(
      RULE_IMPACT_MSG_UNKNOWN_OUTCOME,
    );

    // Switch apply route to 503 disabled; journal reconciliation via GET /api/v1/actions/{key}/result STILL succeeds.
    applyMode = 'disabled_503';
    host.querySelector<HTMLButtonElement>('[data-testid="tab-journal"]')!.click();
    await flush();
    await flush();
    expect(postCount).toBe(1);
    const jRow = host.querySelector(`[data-testid="journal-row-${ATTEMPT_KEY}"]`)?.textContent ?? '';
    expect(jRow).toContain(`${PACK_CODE}@2.0.0`);
    expect(jRow).toContain('Лицензия не продлена');
    expect(jRow).toContain('Сдача не подтверждена');

    // Return to impact tab: 503 apply_disabled is shown cleanly without unknown_outcome.
    host.querySelector<HTMLButtonElement>('[data-testid="tab-impact"]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-testid="btn-install-rule-pack"]')!.click();
    await flush();
    expect(host.querySelector('[data-testid="rule-impact-alert"]')?.textContent).toBe(
      RULE_IMPACT_MSG_APPLY_DISABLED,
    );
    expect(host.querySelector('[data-testid="rule-impact-alert"]')?.getAttribute('data-refusal-kind')).toBe(
      'apply_disabled',
    );

    // Golden dry-run refusal (422) is distinct from 503 and unknown_outcome.
    applyMode = 'golden_422';
    host.querySelector<HTMLButtonElement>('[data-testid="btn-install-rule-pack"]')!.click();
    await flush();
    expect(host.querySelector('[data-testid="rule-impact-alert"]')?.textContent).toBe(
      RULE_IMPACT_MSG_GOLDEN_REFUSED,
    );

    // Cross-org scope change wipes snapshot & journal cleanly.
    window.dispatchEvent(new CustomEvent('aifina:scope-changed', { detail: { orgId: ORG_B } }));
    await flush();
    expect(host.querySelector('[data-af-rule-updates-panel]')).toBeNull();
  });

  it('distinguishes HTTP 403/503/Z170 applicability refusals, missing signed bundle, and prevents auto-substitution', async () => {
    const cases: Array<{ name: string; resp: Response; expectedMsg: string }> = [
      {
        name: 'expired channel entitlement',
        resp: jsonResponse(
          makeLivePreviewEnvelope({
            canInstallNew: false,
            updateEntitlement: { status: 'EXPIRED', updatesUntilMs: 1_700_000_000_000 },
          }),
        ),
        expectedMsg: RULE_IMPACT_MSG_CHANNEL_EXPIRED,
      },
      {
        name: 'wrong scope',
        resp: jsonResponse(
          makeLivePreviewEnvelope({
            canInstallNew: false,
            applicability: {
              status: 'SCOPE_MISMATCH',
              expectedJurisdiction: 'RU',
              actualJurisdiction: 'KZ',
            },
          }),
        ),
        expectedMsg: RULE_IMPACT_MSG_WRONG_SCOPE,
      },
      {
        name: 'wrong parent',
        resp: jsonResponse(
          makeLivePreviewEnvelope({
            canInstallNew: false,
            applicability: { status: 'PARENT_MISSING', parentPackId: 'ru.base' },
          }),
        ),
        expectedMsg: RULE_IMPACT_MSG_WRONG_PARENT,
      },
      {
        name: '403 forbidden',
        resp: problemResponse(403, 'aifina.auth.permission_denied', 'Missing tax.regcontent.manage'),
        expectedMsg: RULE_IMPACT_MSG_FORBIDDEN,
      },
      {
        name: '503 disabled',
        resp: problemResponse(503, 'aifina.tax.regcontent_apply_disabled', 'closed'),
        expectedMsg: RULE_IMPACT_MSG_APPLY_DISABLED,
      },
      {
        name: 'foreign org response rejected',
        resp: jsonResponse(makeLivePreviewEnvelope({ orgId: ORG_B })),
        expectedMsg: RULE_IMPACT_MSG_ORG_MISMATCH,
      },
    ];

    for (const c of cases) {
      const ports = createHttpRuleUpdatePorts({
        fetchImpl: vi.fn<typeof fetch>(async () => c.resp.clone()),
      });
      // Verify full HTTP -> controller -> refusal classification path.
      const { RuleUpdateImpactController } = await import('./ruleUpdateImpact');
      const ctrl = new RuleUpdateImpactController(
        { orgId: ORG_A, roleId: 'org_admin', abilities: ['tax.regcontent.manage'] },
        ports,
      );
      await ctrl.refreshImpact({ packId: PACK_CODE, period: '2026-12', knowledgeAt: '2027-01-06' });
      expect(ctrl.getState().refusalMessage, c.name).toBe(c.expectedMsg);
    }

    // Disappeared packId is never substituted with another package.
    const noSubPorts = createHttpRuleUpdatePorts({
      fetchImpl: vi.fn<typeof fetch>(async () => jsonResponse(makeLivePreviewEnvelope({ packCode: 'other.pack' }))),
    });
    const { RuleUpdateImpactController } = await import('./ruleUpdateImpact');
    const noSubCtrl = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'org_admin', abilities: ['tax.regcontent.manage'] },
      noSubPorts,
    );
    await noSubCtrl.refreshImpact({ packId: PACK_CODE, period: '2026-12', knowledgeAt: '2027-01-06' });
    expect(noSubCtrl.getState().snapshot).toBeNull();
    expect(noSubCtrl.getState().refusalMessage).toBe(RULE_IMPACT_MSG_TARGET_DISAPPEARED);

    // Missing signed bundle fails explicitly with 422 before issuing POST.
    const fetchNever = vi.fn<typeof fetch>();
    const unsignedPorts = createHttpRuleUpdatePorts({ fetchImpl: fetchNever });
    await expect(
      unsignedPorts.applyBundle({
        orgId: ORG_A,
        packId: PACK_CODE,
        idempotencyKey: 'Q-unsigned',
        rationale: 'test',
      }),
    ).rejects.toMatchObject({ status: 422, message: RULE_IMPACT_MSG_SIGNED_BUNDLE_REQUIRED });
    expect(fetchNever).not.toHaveBeenCalled();
  });

  it('restores direct link to journal in sibling tab and denies unauthorized role without issuing POST', async () => {
    window.history.replaceState(
      null,
      '',
      `/?ruleUpdates=1&tab=journal&packId=${PACK_CODE}&period=2026-12&knowledgeAt=2027-01-06`,
    );
    const fetchMock = vi.fn<typeof fetch>(async (input) => {
      const url = typeof input === 'string' ? input : input.toString();
      if (url.includes('/api/v1/actions/')) {
        return jsonResponse({ data: { attemptKey: 'Q-url', orgId: ORG_A, receiptId: 'r1', result: 'accepted' } });
      }
      return problemResponse(404, 'aifina.not_found', 'not found');
    });
    const chiefDest: Destination = {
      role: 'chief_accountant',
      title: 'Главный бухгалтер',
      screenKey: 'studio.chief_accountant_workspace',
      navSections: ['primary_docs', 'taxes', 'reports'],
      permissionsVersion: 'p7',
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeApi(chiefDest, ORG_A),
      orgId: ORG_A,
      orgTitle: 'Организация А',
      ruleUpdatePorts: createHttpRuleUpdatePorts({ fetchImpl: fetchMock }),
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();
    expect(host.querySelector('[data-testid="rule-install-journal"]')).not.toBeNull();
    expect(host.querySelector('[data-testid="journal-empty"]')).not.toBeNull();

    // Unauthorized role receives 403 refusal without hitting apply endpoint.
    const { RuleUpdateImpactController } = await import('./ruleUpdateImpact');
    const deniedCtrl = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'warehouse_marketplace', abilities: [] },
      createHttpRuleUpdatePorts({ fetchImpl: fetchMock }),
    );
    await deniedCtrl.refreshImpact({ packId: PACK_CODE });
    expect(deniedCtrl.getState().refusalMessage).toBe(RULE_IMPACT_MSG_FORBIDDEN);
    expect(fetchMock).not.toHaveBeenCalled();
  });
});
