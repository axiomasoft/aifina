import {describe, expect, it} from 'vitest';
import {parsePrefixedUlid} from '../../transport/apiClient';
import {canonicalBody} from '../../transport/canonicalBody';
import {ContributionRegistry, type Contribution} from '../ContributionRegistry';

async function makeSigned(entry: Contribution) {
  const pair = (await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify'])) as CryptoKeyPair;
  const sig = new Uint8Array(
    await crypto.subtle.sign('Ed25519', pair.privateKey, new TextEncoder().encode(canonicalBody(entry))),
  );
  return {sig, pub: pair.publicKey};
}

function makeContribution(targetSlot: string, trustTier: Contribution['trustTier']): Contribution {
  return {
    moduleId: 'vendor.slot_mod',
    generation: 1,
    extensionUlid: 'ext_01J9Z8Y7X6W5V4T3S2R1Q00002',
    extensionSlug: 'slot_mod',
    trustTier,
    priority: 5,
    targetSlot,
    schema: {
      schemaVersion: 'aifina.ui/v2',
      schemaId: 'vendor.slot_mod.card',
      revisionId: parsePrefixedUlid('cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8'),
      entityRef: 'vendor.slot_mod',
      title: 'Slot Mod',
      brandOklch: ['0.62', '0.18', '250'],
      root: {
        id: 'p1',
        component: 'AfPage',
        children: [{id: 's1', component: 'AfSection', title: 'Details', children: []}],
      },
    },
  };
}

describe('SDK UI slots fallback and first_party guard', () => {
  it('falls back unknown doc.* slots to doc.common.extra_attributes', async () => {
    const reg = new ContributionRegistry();
    reg.applyModuleEpoch('vendor.slot_mod', {generation: 1, state: 'ACTIVE'});
    const entry = makeContribution('doc.custom_unknown.panel', 'verified');
    const {sig, pub} = await makeSigned(entry);
    const placement = await reg.register(entry, sig, pub);
    expect(placement.fallbackUsed).toBe(true);
    expect(placement.resolvedSlot).toBe('doc.common.extra_attributes');
  });

  it('rejects nav.sidebar.after for non-first_party modules', async () => {
    const reg = new ContributionRegistry();
    reg.applyModuleEpoch('vendor.slot_mod', {generation: 1, state: 'ACTIVE'});
    const entry = makeContribution('nav.sidebar.after', 'community');
    const {sig, pub} = await makeSigned(entry);
    await expect(reg.register(entry, sig, pub)).rejects.toThrow('aifina.ui_plugin.slot_forbidden');
  });
});
