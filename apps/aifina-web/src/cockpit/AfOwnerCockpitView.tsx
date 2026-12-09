import {formatMoneyDto,parseMoneyDto} from '../transport/apiClient';
import {nodes,type Screen} from '../shell/personaTransport';

export function AfOwnerCockpitView({screen}:{screen:Screen}){
  const money=(raw:unknown)=>formatMoneyDto(parseMoneyDto(raw));
  return <section><h2>{screen.document.schemaJson.title}</h2>
    {nodes(screen.document.schemaJson.root).map(n=>{
      const b=screen.bindings[n.id];
      if(b?.kind==='AxfNarrativeData')return <p key={n.id} data-intent={b.intent}>{b.text}</p>;
      if(b?.kind==='AxfSignalData')return <article key={n.id} data-intent={b.intent}>
        <h3>{n.label}</h3><strong>{money(b.value)}</strong>
        <p>Comparison {money(b.comparison)}</p>{b.scheduledDays?.join(' / ')}
      </article>;
      return null;
    })}
  </section>;
}
