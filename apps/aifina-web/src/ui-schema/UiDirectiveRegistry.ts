import {nextTick, type InjectionKey, type ObjectDirective} from 'vue';
import {request} from '../shell/personaTransport';
import {parsePrefixedUlid} from '../transport/apiClient';

export type Directive = {id:string; kind:'focus'; target:string; formSession:string};
export const registryKey: InjectionKey<UiDirectiveRegistry> = Symbol('ui-directives');

// Share the monotonic HTTP draft sequence with the embedded account card.
export function operationId() {
  const key = 'aifina.preview.sequence';
  const seq = BigInt(sessionStorage.getItem(key) ?? '0') + 1n;
  sessionStorage.setItem(key, String(seq));
  return 'cmd_' + String(seq).padStart(26,'0');
}

export class UiDirectiveRegistry {
  private elements = new Map<string,HTMLElement>();
  private pending = new Map<string,AbortController>();
  private seen = new Set<string>();
  constructor(readonly session:string) {}
  readonly bind: ObjectDirective<HTMLElement,string> = {
    mounted: (el,{value}) => { this.elements.set(value,el); },
    unmounted: (el,{value}) => { if(this.elements.get(value)===el) this.elements.delete(value); },
  };
  cancel(id:string) { this.pending.get(id)?.abort(); }
  dispose() {
    this.pending.forEach(c=>c.abort());
    this.elements.clear();
    this.seen.clear();
  }
  async deliver(d:Directive) {
    parsePrefixedUlid(d.id);
    if(d.formSession!==this.session || d.kind!=='focus' || this.pending.has(d.id)) return false;
    const controller = new AbortController();
    this.pending.set(d.id,controller);
    const {signal} = controller;
    try {
      await nextTick();
      const el = this.elements.get(d.target);
      if(!el?.isConnected || signal.aborted) return false;
      if(!this.seen.has(d.id)) {
        const control = el.querySelector<HTMLElement>('input,select,textarea,button,iframe') ?? el;
        control.focus();
        if(document.activeElement!==control || signal.aborted) return false;
        this.seen.add(d.id);
        if(this.seen.size>256) this.seen.delete(this.seen.values().next().value!);
      }
      const clientOpId = operationId();
      const ack = await request<{ackClientOpId:string}>('ui/form-preview',
        {kind:'AckDirective',directiveId:d.id,clientOpId},undefined,signal);
      return !signal.aborted && ack.ackClientOpId===clientOpId;
    } catch(e) {
      if(signal.aborted) return false;
      throw e;
    } finally { this.pending.delete(d.id); }
  }
}
