import {expect,it} from 'vitest';
import {formatMoneyMinor,parseWireJson} from './wireMoney';

it('keeps canonical money strings distinct from unquoted integers',()=>{
  expect(formatMoneyMinor({currency:'RUB',minor:'-9223372036854775808'}))
    .toBe('−92\u00a0233\u00a0720\u00a0368\u00a0547\u00a0758,08 RUB');
  expect(parseWireJson('{"id":9007199254740993,"amount":{"minor":"5","currency":"KWD"}}'))
    .toEqual({id:9007199254740993n,amount:{minor:'5',currency:'KWD'}});
  expect(()=>parseWireJson('{"currency":"RUB","minor":9007199254740993}'))
    .toThrow('aifina.core.money_minor_must_be_canonical_string');
});
