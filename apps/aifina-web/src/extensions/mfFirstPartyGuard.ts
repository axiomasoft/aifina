const FIRST_PARTY_REMOTE_ALLOWLIST = new Set<string>([
  'configs/trade',
  'configs/marketplaces',
  'configs/payroll',
  'configs/construction',
  'configs/holding',
]);

export type ExtensionTier = 'first_party' | 'third_party';

export function assertFirstPartyModuleFederation(tier: ExtensionTier, moduleKey: string): void {
  if (tier !== 'first_party' || !FIRST_PARTY_REMOTE_ALLOWLIST.has(moduleKey)) {
    throw new Error(
      `ERR_MF_THIRD_PARTY_FORBIDDEN: Module Federation 2.0 is restricted to 1st-party configs/* (got ${tier}:${moduleKey})`,
    );
  }
}
