// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';
import { createApp, h, nextTick } from 'vue';
import { parseMoneyDto } from '../transport/apiClient';
import { AfRuleUpdateImpactPanel } from './AfRuleUpdateImpactPanel';
import {
  RULE_IMPACT_MSG_APPLY_DISABLED,
  RULE_IMPACT_MSG_CHANNEL_EXPIRED,
  RULE_IMPACT_MSG_EXPIRED_RULE,
  RULE_IMPACT_MSG_FORBIDDEN,
  RULE_IMPACT_MSG_INSTALL_DENIED,
  RULE_IMPACT_MSG_ORG_MISMATCH,
  RULE_IMPACT_MSG_TARGET_DISAPPEARED,
  RULE_IMPACT_MSG_UNKNOWN_OUTCOME,
  RULE_IMPACT_MSG_WRONG_PARENT,
  RULE_IMPACT_MSG_WRONG_SCOPE,
  RuleUpdateImpactController,
  readRuleUpdateRoute,
  type RuleImpactSnapshot,
  type RuleInstallJournalEntry,
} from './ruleUpdateImpact';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';

function makeZ169Snapshot(overrides: Partial<RuleImpactSnapshot> = {}): RuleImpactSnapshot {
  return {
    orgId: ORG_A,
    packId: 'pkg_r2_2027',
    packVersion: '2.0.0',
    baseRuleId: 'r1',
    proposedRuleId: 'r2',
    reportingPeriod: '2026-12',
    knowledgeBefore: '2027-01-04',
    knowledgeAfter: '2027-01-06',
    affectedDocumentCount: 2,
    intervalFrom: '2026-12-29',
    intervalToExclusive: '2026-12-31',
    sourceRef: 'atcp://ru/amendment-2027-01-05',
    baseReturnId: 'R2',
    baseReturnSent: true,
    baseTaxAmount: parseMoneyDto({ minor: '102400', currency: 'RUB' }),
    proposedReturnId: 'R3',
    proposedTaxAmount: parseMoneyDto({ minor: '105500', currency: 'RUB' }),
    deltaTaxAmount: parseMoneyDto({ minor: '3100', currency: 'RUB' }),
    rows: [
      {
        date: '2026-12-28',
        ruleId: 'r1',
        rateLabel: '1/10',
        sourceRef: 'atcp://ru/base-2026',
        effectiveFrom: '2026-12-01',
        effectiveToExclusive: '2026-12-29',
        knowledgeCutoff: '2027-01-04',
        side: 'before',
      },
      {
        date: '2026-12-29',
        ruleId: 'r2',
        rateLabel: '1/8',
        sourceRef: 'atcp://ru/amendment-2027-01-05',
        effectiveFrom: '2026-12-29',
        effectiveToExclusive: '2026-12-31',
        knowledgeCutoff: '2027-01-06',
        side: 'inside',
      },
      {
        date: '2026-12-30',
        ruleId: 'r2',
        rateLabel: '1/8',
        sourceRef: 'atcp://ru/amendment-2027-01-05',
        effectiveFrom: '2026-12-29',
        effectiveToExclusive: '2026-12-31',
        knowledgeCutoff: '2027-01-06',
        side: 'inside',
      },
      {
        date: '2026-12-31',
        ruleId: 'r1',
        rateLabel: '1/10',
        sourceRef: 'atcp://ru/base-2026',
        effectiveFrom: '2026-12-31',
        effectiveToExclusive: '2027-01-01',
        knowledgeCutoff: '2027-01-06',
        side: 'after',
      },
    ],
    applicable: true,
    licenseActive: true,
    channelExpired: false,
    offline: false,
    refusalKind: '',
    refusalDetail: '',
    ...overrides,
  };
}

function mountPanel(controller: RuleUpdateImpactController, attemptKey = 'Q-reg-001') {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const returned: unknown[] = [];
  const app = createApp({
    render: () =>
      h(AfRuleUpdateImpactPanel, {
        controller,
        attemptKey,
        onReturnToCalc: (payload: unknown) => returned.push(payload),
      }),
  });
  app.mount(host);
  return {
    host,
    returned,
    unmount: () => {
      app.unmount();
      host.remove();
    },
  };
}

describe('AfRuleUpdateImpactPanel (J27b: Z169/Z170)', () => {
  it('shows boundary source/date on both sides and separates chief view from org_admin install', async () => {
    const applyBundle = vi.fn<() => Promise<RuleInstallJournalEntry>>();
    const controller = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'chief_accountant', abilities: ['tax.register.read'] },
      {
        loadImpact: vi.fn(async () => makeZ169Snapshot()),
        loadJournal: vi.fn(async () => []),
        applyBundle,
      },
    );
    await controller.refreshImpact({
      packId: 'pkg_r2_2027',
      period: '2026-12',
      knowledgeAt: '2027-01-06',
    });

    const view = mountPanel(controller);
    await nextTick();

    expect(view.host.querySelector('[data-testid="rule-impact-doc-count"]')?.textContent).toBe('2');
    expect(view.host.querySelector('[data-testid="boundary-row-2026-12-28"]')?.textContent).toContain('r1');
    expect(view.host.querySelector('[data-testid="boundary-row-2026-12-28"]')?.textContent).toContain('atcp://ru/base-2026');
    expect(view.host.querySelector('[data-testid="boundary-row-2026-12-29"]')?.textContent).toContain('r2');
    expect(view.host.querySelector('[data-testid="boundary-row-2026-12-29"]')?.textContent).toContain('atcp://ru/amendment-2027-01-05');
    expect(view.host.querySelector('[data-testid="boundary-row-2026-12-30"]')?.textContent).toContain('r2');
    expect(view.host.querySelector('[data-testid="boundary-row-2026-12-31"]')?.textContent).toContain('r1');
    expect(view.host.querySelector('[data-testid="rule-base-sent-badge"]')?.textContent).toContain('не заменяется');
    expect(view.host.querySelector('[data-testid="rule-impact-delta"]')?.textContent).toContain('31,00');

    const btn = view.host.querySelector('[data-testid="btn-install-rule-pack"]') as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
    expect(view.host.querySelector('[data-testid="install-disabled-reason"]')?.textContent).toBe(
      RULE_IMPACT_MSG_INSTALL_DENIED,
    );
    expect(applyBundle).not.toHaveBeenCalled();

    // Direct return emits current period & packId for chief_accountant calculation view.
    (view.host.querySelector('[data-testid="btn-return-calc"]') as HTMLButtonElement).click();
    expect(view.returned).toEqual([{ period: '2026-12', packId: 'pkg_r2_2027' }]);
    view.unmount();
  });

  it('distinguishes Z170 refusal reasons, blocks apply on 503/403, and prevents auto-substitution', async () => {
    const cases = [
      { kind: 'expired_rule' as const, msg: RULE_IMPACT_MSG_EXPIRED_RULE },
      { kind: 'update_channel_expired' as const, msg: RULE_IMPACT_MSG_CHANNEL_EXPIRED },
      { kind: 'wrong_scope' as const, msg: RULE_IMPACT_MSG_WRONG_SCOPE },
      { kind: 'wrong_parent' as const, msg: RULE_IMPACT_MSG_WRONG_PARENT },
    ];
    for (const c of cases) {
      const ctrl = new RuleUpdateImpactController(
        { orgId: ORG_A, roleId: 'org_admin', abilities: ['tax.regcontent.manage'] },
        {
          loadImpact: vi.fn(async () =>
            makeZ169Snapshot({
              applicable: false,
              channelExpired: c.kind === 'update_channel_expired',
              refusalKind: c.kind,
            }),
          ),
          loadJournal: vi.fn(async () => []),
          applyBundle: vi.fn(),
        },
      );
      await ctrl.refreshImpact({ packId: 'pkg_r2_2027', period: '2026-12', knowledgeAt: '2027-01-06' });
      expect(ctrl.getState().refusalMessage).toBe(c.msg);
      expect(ctrl.installDisabledReason()).toBe(c.msg);
    }

    // Disappeared packId never auto-substitutes another package version.
    const noSub = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'org_admin', abilities: ['tax.regcontent.manage'] },
      {
        loadImpact: vi.fn(async () => makeZ169Snapshot({ packId: 'pkg_other' })),
        loadJournal: vi.fn(async () => []),
        applyBundle: vi.fn(),
      },
    );
    await noSub.refreshImpact({ packId: 'pkg_r2_2027', period: '2026-12', knowledgeAt: '2027-01-06' });
    expect(noSub.getState().snapshot).toBeNull();
    expect(noSub.getState().refusalMessage).toBe(RULE_IMPACT_MSG_TARGET_DISAPPEARED);

    // 403 / 503 refusals on loadImpact / applyBundle.
    const forbiddenCtrl = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'external_auditor', abilities: [] },
      {
        loadImpact: vi.fn(async () => makeZ169Snapshot()),
        loadJournal: vi.fn(async () => []),
        applyBundle: vi.fn(),
      },
    );
    await forbiddenCtrl.refreshImpact({ packId: 'pkg_r2_2027' });
    expect(forbiddenCtrl.getState().refusalMessage).toBe(RULE_IMPACT_MSG_FORBIDDEN);

    const disabledCtrl = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'org_admin', abilities: ['tax.regcontent.manage'] },
      {
        loadImpact: vi.fn(async () => makeZ169Snapshot()),
        loadJournal: vi.fn(async () => []),
        applyBundle: vi.fn(async () => {
          throw { status: 503, code: 'aifina.tax.regcontent_apply_disabled' };
        }),
      },
    );
    await disabledCtrl.refreshImpact({ packId: 'pkg_r2_2027' });
    disabledCtrl.setRationale('Явный выбор поправки r2');
    await disabledCtrl.applySelected('Q-503');
    expect(disabledCtrl.getState().refusalMessage).toBe(RULE_IMPACT_MSG_APPLY_DISABLED);
  });

  it('keeps unknown_outcome outside destroyed panel, reconciles via journal, and isolates org switch', async () => {
    const journalEntry: RuleInstallJournalEntry = {
      idempotencyKey: 'Q-lost-001',
      packId: 'pkg_r2_2027',
      packVersion: '2.0.0',
      orgId: ORG_A,
      outcome: 'Activated',
      recordedAt: '2027-01-06T10:00:00Z',
      sourceRef: 'atcp://ru/amendment-2027-01-05',
      rationale: 'Учёт поправки на 29-30 декабря',
      extendsLicense: false,
      confirmsFiling: false,
      detail: 'Установлено',
    };
    const loadJournal = vi.fn(async () => [journalEntry]);
    const ctrl = new RuleUpdateImpactController(
      { orgId: ORG_A, roleId: 'org_admin', abilities: ['tax.regcontent.manage', 'tax.register.read'] },
      {
        loadImpact: vi.fn(async () => makeZ169Snapshot()),
        loadJournal,
        applyBundle: vi.fn(async () => {
          throw new Error('network dropped after commit');
        }),
      },
    );
    await ctrl.refreshImpact({ packId: 'pkg_r2_2027', period: '2026-12', knowledgeAt: '2027-01-06' });
    ctrl.setRationale('Учёт поправки на 29-30 декабря');

    const first = mountPanel(ctrl, 'Q-lost-001');
    await nextTick();
    (first.host.querySelector('[data-testid="btn-install-rule-pack"]') as HTMLButtonElement).click();
    await new Promise((r) => setTimeout(r, 10));
    await nextTick();
    expect(ctrl.getState().unknownOutcome).toBe(true);
    expect(first.host.querySelector('[data-testid="rule-impact-alert"]')?.textContent).toBe(
      RULE_IMPACT_MSG_UNKNOWN_OUTCOME,
    );
    // Destroy panel and remount (simulating resize/navigation/new tab reload).
    first.unmount();

    const route = readRuleUpdateRoute('?tab=journal&packId=pkg_r2_2027&period=2026-12&knowledgeAt=2027-01-06');
    expect(route).toEqual({
      tab: 'journal',
      packId: 'pkg_r2_2027',
      period: '2026-12',
      knowledgeAt: '2027-01-06',
    });

    const remounted = mountPanel(ctrl, 'Q-lost-001');
    await nextTick();
    (remounted.host.querySelector('[data-testid="tab-journal"]') as HTMLButtonElement).click();
    await new Promise((r) => setTimeout(r, 10));
    await nextTick();
    expect(loadJournal).toHaveBeenCalledWith({ orgId: ORG_A, idempotencyKey: 'Q-lost-001' });
    expect(remounted.host.querySelector('[data-testid="journal-row-Q-lost-001"]')?.textContent).toContain(
      'Лицензия не продлена',
    );
    expect(ctrl.getState().unknownOutcome).toBe(false);

    // Org switch wipes snapshot & journal and shows explicit org mismatch refusal.
    ctrl.setActor({ orgId: ORG_B, roleId: 'org_admin', abilities: ['tax.regcontent.manage'] });
    expect(ctrl.getState().snapshot).toBeNull();
    expect(ctrl.getState().journal).toEqual([]);
    expect(ctrl.getState().refusalMessage).toBe(RULE_IMPACT_MSG_ORG_MISMATCH);
    remounted.unmount();
  });
});
