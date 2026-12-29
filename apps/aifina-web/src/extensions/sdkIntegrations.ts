import type {Handoff} from '../renderers/AfHitlApprovalDrawer.vue';
import {isSearchTargetAllowed, type GlobalPaletteItem} from '../shell/globalPaletteSearch';
import {parseMoneyDto} from '../transport/apiClient';
import type {ContributionRegistry} from './ContributionRegistry';
import type {SdkMetadataSnapshot, SdkNavItem} from './useSdkExtensions';

const SAFE_SEGMENT_RE = /^[A-Za-z0-9._-]{1,96}$/;

export type SdkExtensionRoute =
  | {
      readonly kind: 'list';
      readonly moduleId: string;
      readonly objectKey: string;
    }
  | {
      readonly kind: 'record';
      readonly moduleId: string;
      readonly objectKey: string;
      readonly id: string;
    }
  | {
      readonly kind: 'report';
      readonly moduleId: string;
      readonly reportKey: string;
    };

function isSafeSegment(seg: string | undefined): seg is string {
  return (
    typeof seg === 'string' &&
    seg !== '.' &&
    seg !== '..' &&
    !seg.includes('..') &&
    SAFE_SEGMENT_RE.test(seg)
  );
}

/**
 * Parses `/ext/:moduleId/:objectKey`, `/ext/:moduleId/:objectKey/:id`,
 * and `/ext/:moduleId/reports/:reportKey`. Rejects malformed or unsafe paths.
 */
export function parseSdkExtensionRoute(pathname: string): SdkExtensionRoute | null {
  const clean = pathname.split(/[?#]/, 1)[0] ?? '';
  const parts = clean.split('/').filter((p) => p.length > 0);
  if (parts[0] !== 'ext') return null;
  if (parts.length !== 3 && parts.length !== 4) return null;
  const moduleId = parts[1];
  const segment2 = parts[2];
  const segment3 = parts[3];
  if (!isSafeSegment(moduleId) || !isSafeSegment(segment2)) return null;
  if (parts.length === 3) {
    return {kind: 'list', moduleId, objectKey: segment2};
  }
  if (!isSafeSegment(segment3)) return null;
  if (segment2 === 'reports') {
    return {kind: 'report', moduleId, reportKey: segment3};
  }
  return {kind: 'record', moduleId, objectKey: segment2, id: segment3};
}

/**
 * Converts authorized SDK navigation items into `GlobalPaletteItem` entries for the command palette.
 */
export function sdkNavToPaletteItems(
  items: readonly SdkNavItem[],
  role: string,
  orgId?: string,
): GlobalPaletteItem[] {
  return items.map((item) => ({
    kind: 'command',
    key: `${item.moduleId}:${item.itemId}`,
    label: item.label,
    version: 1,
    role,
    routeKey: item.routePath,
    screenId: item.routePath,
    actionId: item.itemId,
    moduleId: item.moduleId,
    ...(orgId ? {orgId} : {}),
  }));
}

/**
 * Filters SDK palette entries using both `ContributionRegistry.isModuleActive`
 * and `isSearchTargetAllowed` from `globalPaletteSearch`.
 */
export function filterAuthorizedSdkPaletteItems(
  items: readonly GlobalPaletteItem[],
  registry: ContributionRegistry,
  ctx: {
    activeOrg: string;
    activeRole: string;
    allowedRoles: readonly string[];
    allowedSections: readonly string[];
    activeDirectionScope?: string;
  },
): GlobalPaletteItem[] {
  return items.filter((item) =>
    isSearchTargetAllowed(item, {
      ...ctx,
      isModuleActive: (moduleId, expectedVersion) =>
        registry.isModuleActive(moduleId, expectedVersion),
    }),
  );
}

export interface SdkImportSourceDescriptor {
  readonly sourceId: string;
  readonly title: string;
  readonly format: string;
  readonly moduleId?: string | undefined;
}

/**
 * Extracts registered `DataImportSourcePort` descriptors for `MigrationWizardSlot.tsx`.
 */
export function extractSdkImportSources(
  metadata: SdkMetadataSnapshot | null,
): SdkImportSourceDescriptor[] {
  if (!metadata?.importSources) return [];
  return metadata.importSources
    .filter((src) => Boolean(src.sourceId) && Boolean(src.title))
    .map((src) => ({
      sourceId: src.sourceId,
      title: src.title,
      format: src.format ?? 'json',
      ...(src.moduleId ? {moduleId: src.moduleId} : {}),
    }));
}

export interface SdkHitlRequestDto {
  readonly bucket: 'review' | 'correction' | 'urgent';
  readonly requestState: string;
  readonly costAccount: string;
  readonly targetId: string;
  readonly before: {readonly minor: string; readonly currency: string};
  readonly after: {readonly minor: string; readonly currency: string};
}

/**
 * Maps an SDK `HitlApprovalPort` request DTO into `AfHitlApprovalDrawer.vue` `Handoff`.
 * Strictly validates integer-string money via `parseMoneyDto` (no floats).
 */
export function sdkHitlToHandoff(req: SdkHitlRequestDto): Handoff {
  return {
    bucket: req.bucket,
    requestState: req.requestState,
    arguments: {cost_account: req.costAccount},
    proposal: {
      targetId: req.targetId,
      preview: {
        before: parseMoneyDto(req.before),
        after: parseMoneyDto(req.after),
      },
    },
  };
}
