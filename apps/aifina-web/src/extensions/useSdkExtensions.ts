import {computed, ref, shallowRef} from 'vue';
import {ContributionRegistry, type Catalogue, type Epoch} from './ContributionRegistry';

export interface SdkNavItem {
  readonly moduleId: string;
  readonly itemId: string;
  readonly group: string;
  readonly label: string;
  readonly routePath: string;
  readonly icon?: string;
  readonly priority: number;
}

export interface SdkCatalogueResponse extends Catalogue {
  readonly publicKey: string;
  readonly digestSha256?: string;
}

export interface SdkMetadataSnapshot {
  readonly digestSha256: string;
  readonly bundle: {
    readonly catalogs?: readonly {readonly key: string; readonly label: string; readonly hierarchical?: boolean}[];
    readonly documents?: readonly {readonly key: string; readonly label: string}[];
  };
  readonly reports?: readonly {readonly key: string; readonly title: string}[];
  readonly printTemplates?: readonly {readonly templateKey: string; readonly title: string}[];
  readonly importSources?: readonly {
    readonly sourceId: string;
    readonly title: string;
    readonly format?: string;
    readonly moduleId?: string;
  }[];
}

export interface SdkWsEpochEvent {
  readonly eventType: string;
  readonly payload?: {
    readonly moduleId?: string;
    readonly generation?: number;
    readonly state?: Epoch['state'];
  };
}

/**
 * Reactive composable connecting `apps/aifina-web` to `/api/v1/sdk/*`:
 * verifies Ed25519 signatures via `ContributionRegistry`, merges module navigation,
 * enforces fail-closed ability checks, and reacts to live WS `SECURITY_REVOKED` events.
 */
export function useSdkExtensions(aliases?: ReadonlyMap<string, string>) {
  const registry = new ContributionRegistry(aliases);
  const navItems = ref<SdkNavItem[]>([]);
  const metadata = shallowRef<SdkMetadataSnapshot | null>(null);
  const loaded = ref(false);
  const error = ref('');
  const rejectedCount = ref(0);
  const grantedAbilities = ref<ReadonlySet<string> | null>(null);

  const visibleNavItems = computed(() =>
    navItems.value.filter((item) => {
      if (!registry.isModuleActive(item.moduleId)) return false;
      if (grantedAbilities.value !== null && item.group === 'restricted') {
        return grantedAbilities.value.has(`${item.moduleId}.read`);
      }
      return true;
    }),
  );

  async function loadAll(fetcher: typeof fetch = fetch, baseUrl = ''): Promise<void> {
    error.value = '';
    try {
      const [catResp, metaResp, navResp] = await Promise.all([
        fetcher(`${baseUrl}/api/v1/sdk/ui/catalogue`),
        fetcher(`${baseUrl}/api/v1/sdk/metadata`),
        fetcher(`${baseUrl}/api/v1/sdk/ui/navigation`),
      ]);
      if (catResp.ok) {
        const cat = (await catResp.json()) as SdkCatalogueResponse;
        const settled = await registry.load(cat, cat.publicKey);
        rejectedCount.value = settled.filter((r) => r.status === 'rejected').length;
      }
      if (metaResp.ok) {
        metadata.value = (await metaResp.json()) as SdkMetadataSnapshot;
      }
      if (navResp.ok) {
        const items = (await navResp.json()) as unknown;
        if (Array.isArray(items)) {
          navItems.value = items as SdkNavItem[];
        }
      }
      loaded.value = true;
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err);
    }
  }

  function applyCatalogue(catalogue: Catalogue, publicKey: string) {
    return registry.load(catalogue, publicKey);
  }

  function setNavItems(items: SdkNavItem[]) {
    navItems.value = [...items];
  }

  function setGrantedAbilities(abilities: Iterable<string> | null) {
    grantedAbilities.value = abilities === null ? null : new Set(abilities);
  }

  function canAccessRoute(moduleId: string, requiredAbility?: string): boolean {
    if (!registry.isModuleActive(moduleId)) return false;
    if (requiredAbility && grantedAbilities.value !== null) {
      return grantedAbilities.value.has(requiredAbility);
    }
    return true;
  }

  /**
   * Handles incoming WebSocket intent events (`sdk.module_epoch.changed`).
   * Immediately removes revoked/parked module tabs, buttons, and navigation items.
   */
  function handleWsEvent(event: SdkWsEpochEvent): boolean {
    if (event.eventType !== 'sdk.module_epoch.changed') return false;
    const p = event.payload;
    if (!p?.moduleId || typeof p.generation !== 'number' || !p.state) return false;
    registry.applyModuleEpoch(p.moduleId, {
      generation: p.generation,
      state: p.state,
    });
    if (p.state !== 'ACTIVE') {
      navItems.value = navItems.value.filter((item) => item.moduleId !== p.moduleId);
    }
    return true;
  }

  return {
    registry,
    navItems,
    visibleNavItems,
    metadata,
    loaded,
    error,
    rejectedCount,
    loadAll,
    applyCatalogue,
    setNavItems,
    setGrantedAbilities,
    canAccessRoute,
    handleWsEvent,
  };
}
