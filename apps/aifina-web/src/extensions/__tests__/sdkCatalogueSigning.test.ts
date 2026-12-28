import {describe, expect, it} from 'vitest';
import {parsePrefixedUlid} from '../../transport/apiClient';
import {canonicalBody} from '../../transport/canonicalBody';
import type {Contribution} from '../ContributionRegistry';
import {useSdkExtensions} from '../useSdkExtensions';

async function makeKeyPair() {
  const pair = (await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify'])) as CryptoKeyPair;
  const rawPk = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  const pkB64 = btoa(String.fromCharCode(...rawPk));
  return {pair, pkB64};
}

async function signEntry(entry: Contribution, privateKey: CryptoKey): Promise<string> {
  const bytes = new TextEncoder().encode(canonicalBody(entry));
  const sig = new Uint8Array(await crypto.subtle.sign('Ed25519', privateKey, bytes));
  return btoa(String.fromCharCode(...sig));
}

function sampleEntry(slug: string, trustTier: Contribution['trustTier'] = 'first_party'): Contribution {
  return {
    moduleId: 'acme.ext',
    generation: 1,
    extensionUlid: 'ext_01J9Z8Y7X6W5V4T3S2R1Q00001',
    extensionSlug: slug,
    trustTier,
    priority: 10,
    targetSlot: 'nav.extensions.hub',
    schema: {
      schemaVersion: 'aifina.ui/v2',
      schemaId: `acme.${slug}`,
      revisionId: parsePrefixedUlid('cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8'),
      entityRef: 'acme.ext',
      title: 'Acme Extension',
      brandOklch: ['0.62', '0.18', '250'],
      root: {
        id: 'page_1',
        component: 'AfPage',
        children: [{id: 'sec_1', component: 'AfSection', title: 'Main', children: []}],
      },
    },
  };
}

describe('SDK UI catalogue Ed25519 signing', () => {
  it('accepts valid Ed25519 signed contributions and rejects tampered signatures', async () => {
    const {pair, pkB64} = await makeKeyPair();
    const valid = sampleEntry('valid');
    const tampered = sampleEntry('tampered');
    const validSig = await signEntry(valid, pair.privateKey);
    const badSig = await signEntry(valid, pair.privateKey); // signed over different payload

    const sdk = useSdkExtensions();
    const settled = await sdk.applyCatalogue(
      {
        epochs: [{moduleId: 'acme.ext', generation: 1, state: 'ACTIVE'}],
        contributions: [
          {entry: valid, signature: validSig},
          {entry: tampered, signature: badSig},
        ],
        conditions: [],
      },
      pkB64,
    );
    expect(settled[0]?.status).toBe('fulfilled');
    expect(settled[1]?.status).toBe('rejected');
    expect(sdk.registry.resolve('nav.extensions.hub', new Set()).length).toBe(1);
  });
});
