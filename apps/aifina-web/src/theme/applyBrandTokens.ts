/**
 * Thin React 19 / TS White-Label Theme Consumer (`apps/aifina-web/src/theme/applyBrandTokens.ts`).
 *
 * Consumes pre-compiled `DTCG 2025.10 oklch` JSON (`dtcg_brand_tokens_jcs`) from
 * `GET /api/v1/partner/whitelabel/theme` with 0% color math or business logic.
 * Strictly protects `ax.color.accounting.red_storno` and `ax.color.status.danger`
 * (never overridden by partner JSON; zero `#RRGGBB` hex literals).
 */

export const IMMUTABLE_RED_STORNO_OKLCH = 'oklch(0.5500 0.2200 27.00)';
export const IMMUTABLE_STATUS_DANGER_OKLCH = 'oklch(0.5500 0.2200 27.00)';

export const DEFAULT_BRAND_ACCENT_LIGHT = 'oklch(0.4900 0.2000 262.00)';
export const DEFAULT_BRAND_ON_ACCENT_LIGHT = 'oklch(0.9900 0.0000 0.00)';
export const DEFAULT_BRAND_SURFACE_LIGHT = 'oklch(0.9850 0.0050 262.00)';

export const DEFAULT_BRAND_ACCENT_DARK = 'oklch(0.7300 0.1400 255.00)';
export const DEFAULT_BRAND_ON_ACCENT_DARK = 'oklch(0.1500 0.0100 255.00)';
export const DEFAULT_BRAND_SURFACE_DARK = 'oklch(0.1600 0.0120 255.00)';

export interface StyleTarget {
  setProperty(name: string, value: string): void;
  removeProperty(name: string): void;
}

export interface AppliedBrandTokens {
  readonly partnerFirmId: string | null;
  readonly orgId: string | null;
  readonly mode: 'light' | 'dark';
  readonly accent: string;
  readonly onAccent: string;
  readonly surface: string;
  readonly redStorno: string;
  readonly statusDanger: string;
}

interface DtcgColorTokenNode {
  readonly $value?: {
    readonly css?: unknown;
  };
}

interface DtcgThemeDocument {
  readonly meta?: {
    readonly partnerFirmId?: unknown;
  };
  readonly ax?: {
    readonly color?: {
      readonly brand?: {
        readonly light?: {
          readonly accent?: DtcgColorTokenNode;
          readonly on_accent?: DtcgColorTokenNode;
          readonly surface?: DtcgColorTokenNode;
        };
        readonly dark?: {
          readonly accent?: DtcgColorTokenNode;
          readonly on_accent?: DtcgColorTokenNode;
          readonly surface?: DtcgColorTokenNode;
        };
      };
    };
  };
}

// Custom properties accept any token stream, so a prefix check is not enough: a partner value
// such as `oklch(0 0 0), url(https://x/p)` would reach `var(--af-brand-accent)` in a
// `background` declaration and fetch a remote URL. Accept only a plain numeric oklch() colour.
const NUM = String.raw`-?\d{1,3}(?:\.\d{1,6})?`;
const OKLCH_RE = new RegExp(
  String.raw`^oklch\(\s*${NUM}%?\s+${NUM}%?\s+${NUM}(?:deg)?(?:\s*/\s*${NUM}%?)?\s*\)$`,
);

function readCssOklch(node: DtcgColorTokenNode | undefined, fallback: string): string {
  const css = node?.$value?.css;
  if (typeof css === 'string' && OKLCH_RE.test(css)) {
    return css;
  }
  return fallback;
}

function defaultTokens(mode: 'light' | 'dark'): AppliedBrandTokens {
  return {
    partnerFirmId: null,
    orgId: null,
    mode,
    accent: mode === 'dark' ? DEFAULT_BRAND_ACCENT_DARK : DEFAULT_BRAND_ACCENT_LIGHT,
    onAccent: mode === 'dark' ? DEFAULT_BRAND_ON_ACCENT_DARK : DEFAULT_BRAND_ON_ACCENT_LIGHT,
    surface: mode === 'dark' ? DEFAULT_BRAND_SURFACE_DARK : DEFAULT_BRAND_SURFACE_LIGHT,
    redStorno: IMMUTABLE_RED_STORNO_OKLCH,
    statusDanger: IMMUTABLE_STATUS_DANGER_OKLCH,
  };
}

export function applyBrandTokens(params: {
  dtcgBrandTokensJcs: string;
  activePartnerFirmId: string | null;
  activeOrgId: string | null;
  mode: 'light' | 'dark';
  target?: StyleTarget;
}): AppliedBrandTokens {
  const { dtcgBrandTokensJcs, activePartnerFirmId, activeOrgId, mode, target } = params;
  const fallback = defaultTokens(mode);

  let resolved = fallback;
  if (
    activePartnerFirmId !== null &&
    activePartnerFirmId.length > 0 &&
    activeOrgId !== null &&
    activeOrgId.length > 0 &&
    dtcgBrandTokensJcs.trim().length > 0
  ) {
    try {
      const parsed = JSON.parse(dtcgBrandTokensJcs) as DtcgThemeDocument;
      const metaFirm = parsed.meta?.partnerFirmId;
      if (typeof metaFirm !== 'string' || metaFirm === activePartnerFirmId) {
        const modeTokens =
          mode === 'dark'
            ? parsed.ax?.color?.brand?.dark
            : parsed.ax?.color?.brand?.light;
        resolved = {
          partnerFirmId: activePartnerFirmId,
          orgId: activeOrgId,
          mode,
          accent: readCssOklch(modeTokens?.accent, fallback.accent),
          onAccent: readCssOklch(modeTokens?.on_accent, fallback.onAccent),
          surface: readCssOklch(modeTokens?.surface, fallback.surface),
          // Immutable semantic tokens are NEVER read from partner JSON.
          redStorno: IMMUTABLE_RED_STORNO_OKLCH,
          statusDanger: IMMUTABLE_STATUS_DANGER_OKLCH,
        };
      }
    } catch {
      resolved = fallback;
    }
  }

  if (target !== undefined) {
    target.setProperty('--af-brand-accent', resolved.accent);
    target.setProperty('--af-brand-on-accent', resolved.onAccent);
    target.setProperty('--af-brand-surface', resolved.surface);
    target.setProperty('--af-color-accounting-red-storno', IMMUTABLE_RED_STORNO_OKLCH);
    target.setProperty('--af-color-status-danger', IMMUTABLE_STATUS_DANGER_OKLCH);
  }

  return resolved;
}

export function resetBrandTokens(
  mode: 'light' | 'dark',
  target?: StyleTarget,
): AppliedBrandTokens {
  const defaults = defaultTokens(mode);
  if (target !== undefined) {
    target.setProperty('--af-brand-accent', defaults.accent);
    target.setProperty('--af-brand-on-accent', defaults.onAccent);
    target.setProperty('--af-brand-surface', defaults.surface);
    target.setProperty('--af-color-accounting-red-storno', IMMUTABLE_RED_STORNO_OKLCH);
    target.setProperty('--af-color-status-danger', IMMUTABLE_STATUS_DANGER_OKLCH);
  }
  return defaults;
}
