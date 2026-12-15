import {expect,it} from 'vitest';
import {ContractViolationError,formatMoneyMinor,parseWireJson} from '../money/wireMoney';
import {decimal,EditFence,pasteTsvRange} from './gridEditing';
import {useVirtualScaler} from './useVirtualScaler';

it('formats all significant digits and rejects numeric monetary fields before integer revival',()=>{
  expect(formatMoneyMinor({minor:'9007199254740993',currency:'RUB'})).toBe('90\u00a0071\u00a0992\u00a0547\u00a0409,93 RUB');
  expect(decimal('90 071 992 547 409,93','RUB')).toEqual({minor:'9007199254740993',currency:'RUB'});
  for(const raw of ['{"minor":9007199254740993,"currency":"RUB"}','{"amount":3}','{"rows":[{"price":0.1}]}'])
    expect(()=>parseWireJson(raw)).toThrow(ContractViolationError);
});
it('addresses the middle and last viewport of a million records in both densities',()=>{
  for(const [height,middle,last] of [[44,21999720,43999440],[28,13999720,27999440]] as const) {
    const scale=useVirtualScaler(1_000_000,height,560);
    expect(scale.pixels).toBe(10_000_000);
    expect(scale.logical(4_999_720)).toBe(middle);
    expect(scale.physical(999_999)).toBe(9_999_440);
    expect(scale.logical(9_999_440)).toBe(last);
    expect(scale.logical(-100)).toBe(0);
  }
  expect(useVirtualScaler(80,44,560).physical(10)).toBe(440);
});
it('rejects a whole invalid paste before sending a command',()=>{
  const send=(raw:string)=>pasteTsvRange(raw,['a','b'],[{key:'price',editable:true,title:'P'},
    {key:'sum',title:'S'}],'RUB');
  for(const raw of ['=SUM(A1)','+cmd','-1+2','@A','1\t2\n3','1\n2\n3','1\t2','1 00,01','3.456','1\n\n3'])
    expect(()=>send(raw)).toThrow();
  expect(send('\uFEFF-12\u202f500,50\r\n"99"\r\n')).toEqual({kind:'PasteTsvRange',currency:'RUB',
    tsv:'-12500.50\n99',rows:['a','b'],columns:['price']});
});
it('guards active edits and already-applied derived values independently of the focused row',()=>{
  const edits=new EditFence();
  const updates:Record<string,unknown>={};
  const apply=(k:string,v:unknown)=>{updates[k]=v;};
  edits.issue(['row_01J:price']);
  edits.issue(['row_01J:price']);
  expect(edits.pendingFieldSeq.get('row_01J:price')).toBe(2);
  edits.focusAnchor={rowId:'row_01J',field:'qty'};
  edits.accept(1,[{path:'/rows/row_01J/price',value:'stale'},{path:'/rows/row_01J/sum',value:'15'}],apply);
  expect(updates).toEqual({'row_01J:sum':'15'});
  edits.accept(2,[{path:'/rows/row_01J/price',value:'new'},{path:'/rows/row_01J/qty',value:'echo'}],apply);
  edits.accept(1,[{path:'/rows/row_01J/price',value:'old'}],apply);
  expect(updates).toEqual({'row_01J:sum':'15','row_01J:price':'new'});
});
