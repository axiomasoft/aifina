/**
 * Offline contextual help resolver bound to `packs/ru/screen_help_offline.json` (`L80` / `L81b` / `Z246`).
 *
 * - Zero network requests, zero AI model calls, zero data interpolation.
 * - Preserves legacy `workspace` shortcut array alongside `aifina.help/v1` entries.
 * - Enforces `confirmedFailureOnly`: never claims a field failure prevented posting
 *   when the outcome is unknown (`unknown_outcome` → «Узнать результат»).
 */
import rawPack from '../../../../packs/ru/screen_help_offline.json';

export const HELP_SCHEMA_V1 = 'aifina.help/v1';

export type OfflineHelpState =
  | 'pre_menu'
  | 'empty'
  | 'field_error'
  | 'ready'
  | 'unknown_outcome'
  | 'forbidden'
  | 'generic';

export type OfflineHelpCommand = {
  readonly screenId: string;
  readonly actionId: string;
  readonly label: string;
  readonly readOnly: boolean;
  readonly requiresConfirmation: boolean;
  readonly availability: string;
};

export type OfflineHelpReturnTarget = {
  readonly screenId: string;
  readonly routeKey: string | null;
  readonly targetField: string | null;
  readonly restoreFocus: boolean;
};

export type OfflineHelpContact = {
  readonly channel: string;
  readonly label: string;
  readonly approvedBySupportOwner: boolean;
  readonly autoSend: boolean;
};

export type OfflineHelpEntry = {
  readonly id: string;
  readonly locale: string;
  readonly screenId: string;
  readonly role: string;
  readonly state: string;
  readonly field: string | null;
  readonly confirmedFailureOnly: boolean;
  readonly title: string;
  readonly purpose: string;
  readonly consequence: string;
  readonly requiredRight: string | null;
  readonly text: string;
  readonly command: OfflineHelpCommand | null;
  readonly missingRouteReason: string | null;
  readonly contactRef?: string;
  readonly statusLabel?: string;
  readonly returnTo: OfflineHelpReturnTarget;
};

export type OfflineHelpResolution = {
  readonly entryId: string;
  readonly title: string;
  readonly purpose: string;
  readonly consequence: string;
  readonly requiredRight: string | null;
  readonly text: string;
  readonly command: OfflineHelpCommand | null;
  readonly missingRouteReason: string | null;
  readonly contact: OfflineHelpContact | null;
  readonly statusLabel: string | null;
  readonly returnTo: OfflineHelpReturnTarget;
  readonly isFallback: boolean;
  readonly requiresNetwork: false;
  readonly requiresModel: false;
  readonly dataInterpolation: false;
};

type RawHelpPack = {
  readonly workspace: readonly string[];
  readonly schemaVersion: string;
  readonly helpVersion: number;
  readonly locale: string;
  readonly requiresNetwork: boolean;
  readonly requiresModel: boolean;
  readonly dataInterpolation: boolean;
  readonly fallback: {
    readonly id: string;
    readonly title: string;
    readonly purpose: string;
    readonly consequence: string;
    readonly requiredRight: string | null;
    readonly text: string;
    readonly lines: readonly string[];
    readonly contact: OfflineHelpContact;
    readonly command: OfflineHelpCommand | null;
    readonly missingRouteReason: string | null;
    readonly returnTo: OfflineHelpReturnTarget;
  };
  readonly supportRequest: {
    readonly previewBeforeCopy: boolean;
    readonly autoSend: boolean;
    readonly supportOwnerApprovalRequired: boolean;
    readonly allowedFields: readonly string[];
    readonly forbiddenFields: readonly string[];
  };
  readonly entries: readonly OfflineHelpEntry[];
};

const PACK = rawPack as unknown as RawHelpPack;

export const OFFLINE_HELP_WORKSPACE_SHORTCUTS: readonly string[] = PACK.workspace;
export const OFFLINE_HELP_CONTACT: OfflineHelpContact = PACK.fallback.contact;
export const OFFLINE_HELP_SUPPORT_CONTRACT = PACK.supportRequest;
export const OFFLINE_HELP_VERSION = PACK.helpVersion;

export function buildFallbackHelpResolution(): OfflineHelpResolution {
  const fb = PACK.fallback;
  return {
    entryId: fb.id,
    title: fb.title,
    purpose: fb.purpose,
    consequence: fb.consequence,
    requiredRight: fb.requiredRight,
    text: fb.text,
    command: fb.command,
    missingRouteReason: fb.missingRouteReason,
    contact: fb.contact,
    statusLabel: null,
    returnTo: fb.returnTo,
    isFallback: true,
    requiresNetwork: false,
    requiresModel: false,
    dataInterpolation: false,
  };
}

export type OfflineHelpQuery = {
  readonly schemaVersion?: string;
  readonly locale?: string;
  readonly screenId: string;
  readonly role: string;
  readonly state: OfflineHelpState;
  readonly field?: string | null;
  readonly confirmedFailure?: boolean;
};

/**
 * Resolves the exact contextual help card from the offline `aifina.help/v1` pack.
 * Never performs network or AI calls, and never interpolates business data.
 */
export function resolveOfflineHelp(query: OfflineHelpQuery): OfflineHelpResolution {
  const schemaVersion = query.schemaVersion ?? PACK.schemaVersion;
  const locale = query.locale ?? PACK.locale;
  if (schemaVersion !== HELP_SCHEMA_V1 || locale !== PACK.locale) {
    return buildFallbackHelpResolution();
  }

  const field = query.field ?? null;
  const confirmedFailure = query.confirmedFailure === true;

  const eligible = PACK.entries.filter((entry) => {
    if (entry.locale !== locale) return false;
    if (entry.state !== query.state) return false;
    if (entry.confirmedFailureOnly && !confirmedFailure) return false;
    return true;
  });

  const score = (entry: OfflineHelpEntry): number => {
    let s = 0;
    if (entry.screenId === query.screenId) s += 8;
    else if (entry.screenId !== '*') return -1;
    if (entry.role === query.role) s += 4;
    else if (entry.role !== '*') return -1;
    if (field && entry.field === field) s += 2;
    else if (entry.field !== null && entry.field !== field) return -1;
    return s;
  };

  let best: OfflineHelpEntry | null = null;
  let bestScore = -1;
  for (const entry of eligible) {
    const s = score(entry);
    if (s > bestScore) {
      best = entry;
      bestScore = s;
    }
  }

  if (!best) {
    return buildFallbackHelpResolution();
  }

  const contact = best.contactRef ? PACK.fallback.contact : null;
  return {
    entryId: best.id,
    title: best.title,
    purpose: best.purpose,
    consequence: best.consequence,
    requiredRight: best.requiredRight,
    text: best.text,
    command: best.command,
    missingRouteReason: best.missingRouteReason,
    contact,
    statusLabel: best.statusLabel ?? null,
    returnTo: best.returnTo,
    isFallback: false,
    requiresNetwork: false,
    requiresModel: false,
    dataInterpolation: false,
  };
}
