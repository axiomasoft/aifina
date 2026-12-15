import light from './light.json';
import dark from './dark.json';

function css(token: {$value: {components: number[]}}) {
  return 'oklch(' + token.$value.components.join(' ') + ')';
}
const day = light.ax.color;
const night = dark.ax.color;
export const IMMUTABLE_RED_STORNO_OKLCH = css(day.accounting.red_storno.$root);
export const IMMUTABLE_STATUS_DANGER_OKLCH = css(day.status.danger);
export const DEFAULT_BRAND_ACCENT_LIGHT = css(day.accent);
export const DEFAULT_BRAND_ON_ACCENT_LIGHT = css(day.surface);
export const DEFAULT_BRAND_SURFACE_LIGHT = css(day.surface);
export const DEFAULT_BRAND_ACCENT_DARK = css(night.accent);
export const DEFAULT_BRAND_ON_ACCENT_DARK = css(night.canvas);
export const DEFAULT_BRAND_SURFACE_DARK = css(night.surface);

function protect(target: StyleTarget, mode: 'light'|'dark') {
  const {accounting, status, tax, canvas, ink, focus} = mode === 'dark' ? night : day;
  target.setProperty('--af-canvas', css(canvas));
  target.setProperty('--af-ink', css(ink));
  target.setProperty('--af-focus', css(focus));
  target.setProperty('--af-color-accounting-red-storno', css(accounting.red_storno.$root));
  target.setProperty('--af-color-accounting-red-storno-fg', css(accounting.red_storno.fg));
  target.setProperty('--af-color-accounting-debit', css(accounting.debit));
  target.setProperty('--af-color-accounting-credit', css(accounting.credit));
  target.setProperty('--af-color-status-danger', css(status.danger));
  target.setProperty('--af-color-tax-urgent', css(tax.urgent));
}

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
    statusDanger: mode === 'dark' ? css(night.status.danger) : IMMUTABLE_STATUS_DANGER_OKLCH,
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
          statusDanger: mode === 'dark' ? css(night.status.danger) : IMMUTABLE_STATUS_DANGER_OKLCH,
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
    protect(target, mode);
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
    protect(target, mode);
  }
  return defaults;
}
