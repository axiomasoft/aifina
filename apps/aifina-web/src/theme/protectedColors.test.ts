import {expect, it} from 'vitest';
import {applyBrandTokens} from './applyBrandTokens';

const expected = {
  light: [
    'oklch(0.5501599 0.2200468 27.030112)', 'oklch(0.5501599 0.2200468 27.030112)',
    'oklch(0.4587381 0.0863896 175.1417243)', 'oklch(0.4426217 0.1399606 260.3681071)',
    'oklch(0.5385721 0.193727 26.7248962)', 'oklch(0.4757732 0.1294162 48.0765665)',
  ],
  dark: [
    'oklch(0.5501599 0.2200468 27.030112)', 'oklch(0.7852329 0.1246106 23.8535465)',
    'oklch(0.8015509 0.1075707 176.3563727)', 'oklch(0.7942096 0.1036092 262.4460137)',
    'oklch(0.7852329 0.1246106 23.8535465)', 'oklch(0.8440722 0.1187544 68.1978052)',
  ],
};

it.each(['light','dark'] as const)('locks all six %s semantic colors', mode => {
  const values = new Map<string,string>();
  const token = {$value:{css:'oklch(1 0 0)'}};
  const color = {accounting:{red_storno:{$root:token,fg:token},debit:token,credit:token},
    status:{danger:token},tax:{urgent:token}};
  applyBrandTokens({mode,activePartnerFirmId:'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
    activeOrgId:'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',dtcgBrandTokensJcs:JSON.stringify({ax:{color}}),
    target:{setProperty:(name,value)=>values.set(name,value),removeProperty:name=>values.delete(name)}});
  expect(['accounting-red-storno','accounting-red-storno-fg','accounting-debit',
    'accounting-credit','status-danger','tax-urgent'].map(name=>values.get('--af-color-'+name)))
    .toEqual(expected[mode]);
});
