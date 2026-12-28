import {describe, expect, it} from 'vitest';
import {parsePrefixedUlid} from '../../transport/apiClient';
import {canonicalBody} from '../../transport/canonicalBody';
import type {Contribution} from '../ContributionRegistry';
import {useSdkExtensions} from '../useSdkExtensions';

describe('SDK live WebSocket revocation', () => {
  it('immediately removes tabs and nav items on SECURITY_REVOKED WS event', async () => {
    const pair = (await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify'])) as CryptoKeyPair;
    const rawPk = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
    const pkB64 = btoa(String.fromCharCode(...rawPk));
    const entry: Contribution = {
      moduleId: 'vendor.live',
      generation: 1,
      extensionUlid: 'ext_01J9Z8Y7X6W5V4T3S2R1Q00003',
      extensionSlug: 'live_tab',
      trustTier: 'verified',
      priority: 1,
      targetSlot: 'doc.sales_invoice.tabs',
      schema: {
        schemaVersion: 'aifina.ui/v2',
        schemaId: 'vendor.live.tab',
        revisionId: parsePrefixedUlid('cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8'),
        entityRef: 'vendor.live',
        title: 'Live Tab',
        brandOklch: ['0.62', '0.18', '250'],
        root: {id: 'p', component: 'AfPage', children: []},
      },
    };
    const sig = btoa(
      String.fromCharCode(
        ...new Uint8Array(
          await crypto.subtle.sign('Ed25519', pair.privateKey, new TextEncoder().encode(canonicalBody(entry))),
        ),
      ),
    );

    const sdk = useSdkExtensions();
    await sdk.applyCatalogue(
      {
        epochs: [{moduleId: 'vendor.live', generation: 1, state: 'ACTIVE'}],
        contributions: [{entry, signature: sig}],
        conditions: [],
      },
      pkB64,
    );
    sdk.setNavItems([
      {
        moduleId: 'vendor.live',
        itemId: 'live.home',
        group: 'operations',
        label: 'Live Home',
        routePath: '/ext/vendor.live/items',
        priority: 1,
      },
    ]);
    expect(sdk.registry.resolve('doc.sales_invoice.tabs', new Set()).length).toBe(1);
    expect(sdk.visibleNavItems.value.length).toBe(1);

    const handled = sdk.handleWsEvent({
      eventType: 'sdk.module_epoch.changed',
      payload: {moduleId: 'vendor.live', generation: 2, state: 'SECURITY_REVOKED'},
    });
    expect(handled).toBe(true);
    expect(sdk.registry.resolve('doc.sales_invoice.tabs', new Set()).length).toBe(0);
    expect(sdk.visibleNavItems.value.length).toBe(0);
  });
});
