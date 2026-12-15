// @vitest-environment happy-dom
import {createApp,nextTick} from 'vue';
import {expect,it,vi} from 'vitest';
import AfFormRenderer from './AfFormRenderer.vue';
import {parsePrefixedUlid,type UiSchemaV2} from '../transport/apiClient';

it('binds the full catalog, focuses a registered field and cancels pending acknowledgements',async()=>{
  const schema:UiSchemaV2={schemaId:'document',schemaVersion:'aifina.ui/v2',entityRef:'doc',
    revisionId:parsePrefixedUlid('cst_00000000000000000000000001'),title:'Новый документ',brandOklch:['0','0','0'],
    root:{component:'AfPage',id:'page',children:[
      {component:'AfToolbar',id:'tools'},{component:'AfFilterBar',id:'filter'},
      {component:'AfTabs',id:'tabs',children:[{component:'AfSection',id:'section',children:[
        {component:'AfForm',id:'form',children:[{component:'AfField',id:'name',label:'Имя'}]}]}]},
      {component:'AfCard',id:'card',children:[{component:'AfKpi',id:'kpi'}]},
      {component:'AfDataGrid',id:'grid',columns:[{key:'item',title:'Наименование'}]},
      {component:'AfReportSkd',id:'report',title:'Ведомость'},{component:'AfWebViewSlot',id:'extension'},
    ]}};
  const host=document.createElement('div');
  document.body.append(host);
  const height=vi.spyOn(HTMLElement.prototype,'clientHeight','get').mockReturnValue(560);
  const app=createApp(AfFormRenderer,{schema,formSession:'current',
    bindings:{kpi:{value:{currency:'RUB',minor:'524'}},grid:{rows:[{key:{ulid:'row_01J'},cells:{item:'Paper'}}]}}});
  const form=app.mount(host) as InstanceType<typeof AfFormRenderer>;
  const fetch=vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(Response.json({ackClientOpId:'cmd_00000000000000000000000001'}));
  vi.stubGlobal('fetch',fetch);
  const d={id:'cmd_00000000000000000000000022',kind:'focus' as const,target:'name',formSession:'current'};
  try {
    await nextTick();
    expect([...host.querySelectorAll('[data-af-component]')].map(n=>n.getAttribute('data-ui-element-id')))
      .toEqual(['page','tools','filter','tabs','section','form','name','card','kpi','grid','report','extension']);
    expect(host.querySelector('article strong')?.textContent).toBe('5,24 RUB');
    expect(host.querySelector('fieldset input')).toBeTruthy();
    expect(await form.deliver({...d,formSession:'previous'})).toBe(false);
    const cancelled=form.deliver(d);
    form.cancel(d.id);
    expect(await cancelled).toBe(false);
    expect(fetch).not.toHaveBeenCalled();
    expect(await form.deliver(d)).toBe(true);
    expect(document.activeElement).toBe(host.querySelector('fieldset input'));
    expect(fetch.mock.calls[0]?.[0]).toBe('/api/v1/ui/form-preview');
    expect(fetch.mock.calls[0]?.[1]?.body).toBe('{"clientOpId":"cmd_00000000000000000000000001","directiveId":"cmd_00000000000000000000000022","kind":"AckDirective"}');
    fetch.mockResolvedValueOnce(Response.json({ackClientOpId:'cmd_00000000000000000000000002'}));
    expect(await form.deliver({...d,id:'cmd_00000000000000000000000023',target:'row_01J:item'})).toBe(true);
    expect(document.activeElement?.getAttribute('role')).toBe('gridcell');
  } finally {app.unmount();height.mockRestore();host.remove();vi.unstubAllGlobals();}
});
