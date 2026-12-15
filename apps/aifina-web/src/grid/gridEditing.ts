import {iso4217MinorDigits,parseMoneyDto} from '../transport/apiClient';
import type {WireMoney} from '../money/wireMoney';

export type Column = {key:string; title:string; editable?:boolean};
export type FocusAnchor = {rowId:string; field:string};
export type Patch = {path:string; value:unknown};
export type Delta = {ackClientOpId:string; patch:Patch[]};

export function decimal(text:string,currency:string):WireMoney {
  if(text.length>64)throw Error('Слишком длинная сумма');
  const scale = iso4217MinorDigits(parseMoneyDto({minor:'0',currency}).currency);
  const match = /^([+-]?)(\d{1,3}(?:[ \u00a0\u2009\u202f]\d{3})+|\d+)(?:[,.](\d+))?$/.exec(text);
  if(!match || (match[3]?.length ?? 0)>scale) throw Error('Некорректная сумма');
  const raw = match[2]!.replace(/\s/g,'') + (match[3] ?? '').padEnd(scale,'0');
  return parseMoneyDto({currency,minor:String(BigInt((match[1]==='-'?'-':'')+raw))});
}

export function pasteTsvRange(raw:string, available:string[], fields:readonly Column[], currency:string) {
  // Bound bytes, normalize clipboard lines, verify rectangle, check targets, validate every value.
  if(new TextEncoder().encode(raw).length>1_048_576) throw Error('Слишком большой диапазон');
  const lines=raw.replace(/^\uFEFF/,'').replace(/\r\n?/g,'\n').replace(/\n$/,'').split('\n');
  const cells=lines.map(line=>line.split('\t'));
  const width=cells[0]!.length;
  if(lines.length>80 || width>128 || cells.some(row=>row.length!==width))
    throw Error('Ожидается прямоугольник до 80 × 128');
  if(lines.length>available.length || width>fields.length || fields.slice(0,width).some(c=>!c.editable))
    throw Error('Диапазон вне редактируемой области');
  const tsv=cells.map(row=>row.map(cell=>{
    const value=cell.trim().replace(/^"([^"]*)"$/,'$1');
    decimal(value,currency);
    return value.replace(/\s/g,'').replace(',','.');
  }).join('\t')).join('\n');
  return {kind:'PasteTsvRange',currency,tsv,rows:available.slice(0,lines.length),
    columns:fields.slice(0,width).map(c=>c.key)};
}

export class EditFence {
  private sequence=0;
  readonly pendingFieldSeq=new Map<string,number>();
  private applied=new Map<string,number>();
  focusAnchor?:FocusAnchor | undefined;

  issue(keys:string[]) {
    const seq=++this.sequence;
    for(const key of keys) this.pendingFieldSeq.set(key,seq);
    return seq;
  }
  accept(seq:number,patch:Patch[],apply:(key:string,value:unknown)=>void) {
    for(const {path,value} of patch) {
      const match=/^\/rows\/([^/]+)\/(?:cells\/)?([^/]+)$/.exec(path);
      const key=match ? match[1]+':'+match[2] : path;
      if((this.pendingFieldSeq.get(key)??0)>seq || (this.applied.get(key)??0)>seq) continue;
      this.applied.set(key,seq);
      this.pendingFieldSeq.delete(key);
      const focus=this.focusAnchor;
      if(focus && key===focus.rowId+':'+focus.field) continue;
      apply(key,value);
    }
  }
}
