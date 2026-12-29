// @vitest-environment happy-dom
import {createApp, h, nextTick} from 'vue';
import {describe, expect, it} from 'vitest';
import {ContributionRegistry} from '../ContributionRegistry';
import SdkExtensionHost from '../SdkExtensionHost.vue';
import {
  extractSdkImportSources,
  filterAuthorizedSdkPaletteItems,
  parseSdkExtensionRoute,
  sdkHitlToHandoff,
  sdkNavToPaletteItems,
} from '../sdkIntegrations';
import {useSdkExtensions} from '../useSdkExtensions';

describe('SDK nav and route access guard (fail-closed)', () => {
  it('hides restricted nav items and denies routes when ability is missing or module revoked', () => {
    const sdk = useSdkExtensions();
    sdk.registry.applyModuleEpoch('acme.restricted', {generation: 1, state: 'ACTIVE'});
    sdk.setGrantedAbilities(['other.read']);
    sdk.setNavItems([
      {
        moduleId: 'acme.restricted',
        itemId: 'secret.panel',
        group: 'restricted',
        label: 'Secret Panel',
        routePath: '/ext/acme.restricted/secret',
        priority: 1,
      },
      {
        moduleId: 'acme.restricted',
        itemId: 'public.panel',
        group: 'operations',
        label: 'Public Panel',
        routePath: '/ext/acme.restricted/public',
        priority: 2,
      },
    ]);

    expect(sdk.visibleNavItems.value.map((i) => i.itemId)).toEqual(['public.panel']);
    expect(sdk.canAccessRoute('acme.restricted', 'acme.restricted.write')).toBe(false);

    sdk.setGrantedAbilities(['acme.restricted.read', 'acme.restricted.write']);
    expect(sdk.visibleNavItems.value.map((i) => i.itemId)).toEqual(['secret.panel', 'public.panel']);
    expect(sdk.canAccessRoute('acme.restricted', 'acme.restricted.write')).toBe(true);

    sdk.registry.applyModuleEpoch('acme.restricted', {generation: 2, state: 'SECURITY_REVOKED'});
    expect(sdk.visibleNavItems.value).toEqual([]);
    expect(sdk.canAccessRoute('acme.restricted', 'acme.restricted.write')).toBe(false);
  });

  it('parses valid /ext routes and rejects malformed paths', () => {
    expect(parseSdkExtensionRoute('/ext/acme.sales/orders')).toEqual({
      kind: 'list',
      moduleId: 'acme.sales',
      objectKey: 'orders',
    });
    expect(parseSdkExtensionRoute('/ext/acme.sales/orders/ord_123')).toEqual({
      kind: 'record',
      moduleId: 'acme.sales',
      objectKey: 'orders',
      id: 'ord_123',
    });
    expect(parseSdkExtensionRoute('/ext/acme.sales/reports/margin_summary?period=2026')).toEqual({
      kind: 'report',
      moduleId: 'acme.sales',
      reportKey: 'margin_summary',
    });
    expect(parseSdkExtensionRoute('/other/acme.sales/orders')).toBeNull();
    expect(parseSdkExtensionRoute('/ext/acme/../orders')).toBeNull();
    expect(parseSdkExtensionRoute('/ext/acme.sales')).toBeNull();
    expect(parseSdkExtensionRoute('/ext/acme.sales/orders/id/extra')).toBeNull();
  });

  it('denies SdkExtensionHost fail-closed when assignment validToSecs has expired', async () => {
    const registry = new ContributionRegistry();
    registry.applyModuleEpoch('acme.ext', {generation: 1, state: 'ACTIVE'});
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp({
      render: () =>
        h(
          SdkExtensionHost,
          {
            moduleId: 'acme.ext',
            objectKey: 'claims',
            registry,
            validToSecs: 1000,
            nowSecs: 1000,
          },
          {default: () => h('span', 'SECRET')},
        ),
    });
    app.mount(el);
    await nextTick();
    expect(el.querySelector('.af-sdk-denied')).not.toBeNull();
    expect(el.textContent).not.toContain('SECRET');
    app.unmount();
    el.remove();
  });

  it('filters palette items on active vs revoked module and converts import sources & HITL handoffs', () => {
    const registry = new ContributionRegistry();
    registry.applyModuleEpoch('acme.active', {generation: 1, state: 'ACTIVE'});
    registry.applyModuleEpoch('acme.revoked', {generation: 1, state: 'SECURITY_REVOKED'});

    const paletteItems = sdkNavToPaletteItems(
      [
        {
          moduleId: 'acme.active',
          itemId: 'open_claims',
          group: 'operations',
          label: 'Open Claims',
          routePath: 'primary_docs',
          priority: 1,
        },
        {
          moduleId: 'acme.revoked',
          itemId: 'old_panel',
          group: 'operations',
          label: 'Old Panel',
          routePath: 'primary_docs',
          priority: 2,
        },
      ],
      'owner',
      'org_1',
    );
    const filtered = filterAuthorizedSdkPaletteItems(paletteItems, registry, {
      activeOrg: 'org_1',
      activeRole: 'owner',
      allowedRoles: ['owner'],
      allowedSections: ['primary_docs'],
    });
    expect(filtered.map((i) => i.key)).toEqual(['acme.active:open_claims']);

    const sources = extractSdkImportSources({
      digestSha256: 'abc',
      bundle: {},
      importSources: [{sourceId: 'csv_opening', title: 'CSV Opening Balances', format: 'csv'}],
    });
    expect(sources).toEqual([
      {sourceId: 'csv_opening', title: 'CSV Opening Balances', format: 'csv'},
    ]);

    const handoff = sdkHitlToHandoff({
      bucket: 'review',
      requestState: 'rs_1',
      costAccount: '60.01',
      targetId: 'doc_1',
      before: {minor: '10000', currency: 'RUB'},
      after: {minor: '15000', currency: 'RUB'},
    });
    expect(handoff.proposal.preview.after).toEqual({minor: '15000', currency: 'RUB'});
    expect(() =>
      sdkHitlToHandoff({
        bucket: 'urgent',
        requestState: 'rs_2',
        costAccount: '60.01',
        targetId: 'doc_2',
        before: {minor: '10.50', currency: 'RUB'},
        after: {minor: '15000', currency: 'RUB'},
      }),
    ).toThrow();
  });
});
