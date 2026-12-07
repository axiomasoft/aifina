import { describe, expect, it } from 'vitest';
import {
  applyBrandTokens,
  DEFAULT_BRAND_ACCENT_LIGHT,
  IMMUTABLE_RED_STORNO_OKLCH,
  IMMUTABLE_STATUS_DANGER_OKLCH,
  resetBrandTokens,
  type StyleTarget,
} from './applyBrandTokens';

const SAMPLE_DTCG_JCS = JSON.stringify({
  meta: {
    partnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
  },
  ax: {
    color: {
      accounting: {
        red_storno: {
          $value: { css: 'oklch(0.9000 0.0100 120.00)' },
        },
      },
      status: {
        danger: {
          $value: { css: 'oklch(0.9000 0.0100 200.00)' },
        },
      },
      brand: {
        light: {
          accent: { $value: { css: 'oklch(0.4500 0.1400 58.00)' } },
          on_accent: { $value: { css: 'oklch(0.9900 0.0000 0.00)' } },
          surface: { $value: { css: 'oklch(0.9850 0.0050 58.00)' } },
        },
        dark: {
          accent: { $value: { css: 'oklch(0.7600 0.1400 58.00)' } },
          on_accent: { $value: { css: 'oklch(0.1200 0.0000 0.00)' } },
          surface: { $value: { css: 'oklch(0.1600 0.0120 58.00)' } },
        },
      },
    },
  },
});

function makeMockTarget(): { target: StyleTarget; vars: Record<string, string> } {
  const vars: Record<string, string> = {};
  return {
    vars,
    target: {
      setProperty(name: string, value: string) {
        vars[name] = value;
      },
      removeProperty(name: string) {
        delete vars[name];
      },
    },
  };
}

describe('applyBrandTokens', () => {
  it('applies light/dark brand tokens and protects red_storno and status.danger', () => {
    const { target, vars } = makeMockTarget();
    const res = applyBrandTokens({
      dtcgBrandTokensJcs: SAMPLE_DTCG_JCS,
      activePartnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      activeOrgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      mode: 'light',
      target,
    });

    expect(res.accent).toBe('oklch(0.4500 0.1400 58.00)');
    expect(res.redStorno).toBe(IMMUTABLE_RED_STORNO_OKLCH);
    expect(res.statusDanger).toBe(IMMUTABLE_STATUS_DANGER_OKLCH);
    expect(vars['--af-brand-accent']).toBe('oklch(0.4500 0.1400 58.00)');
    expect(vars['--af-color-accounting-red-storno']).toBe(IMMUTABLE_RED_STORNO_OKLCH);
    expect(vars['--af-color-status-danger']).toBe(IMMUTABLE_STATUS_DANGER_OKLCH);

    const darkRes = applyBrandTokens({
      dtcgBrandTokensJcs: SAMPLE_DTCG_JCS,
      activePartnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      activeOrgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      mode: 'dark',
      target,
    });
    expect(darkRes.accent).toBe('oklch(0.7600 0.1400 58.00)');
    expect(darkRes.redStorno).toBe(IMMUTABLE_RED_STORNO_OKLCH);
  });

  it('ignores mismatched partner firm and resets cleanly on logout', () => {
    const { target, vars } = makeMockTarget();
    const mismatched = applyBrandTokens({
      dtcgBrandTokensJcs: SAMPLE_DTCG_JCS,
      activePartnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W9',
      activeOrgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      mode: 'light',
      target,
    });
    expect(mismatched.accent).toBe(DEFAULT_BRAND_ACCENT_LIGHT);
    expect(mismatched.partnerFirmId).toBeNull();

    const reset = resetBrandTokens('light', target);
    expect(reset.accent).toBe(DEFAULT_BRAND_ACCENT_LIGHT);
    expect(vars['--af-color-accounting-red-storno']).toBe(IMMUTABLE_RED_STORNO_OKLCH);
  });
});
