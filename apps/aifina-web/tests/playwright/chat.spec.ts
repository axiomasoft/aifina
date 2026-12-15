import {test,expect} from '@playwright/test';
import fixture from '../../src/generated/schemas/dual_persona.json' with {type:'json'};
import {workspace} from './workspace';

const docId='doc_00000000000000000000000001',org='org_00000000000000000000000001';
const active={role:'chief_accountant',title:'Главный бухгалтер',screenKey:'studio.chief_workbench'};
const draft={docId,status:'DRAFT',draftRevision:2,total:{minor:'15000000',currency:'RUB'}};
const screen={screen:fixture.chiefAccountant,drafts:[{id:docId,orgId:org,date:'2026-04-15',
  number:'Private invoice',revision:2,resources:{},ocrBoxes:[],lines:[]}]};

test('public help, report and human-only document posting in the workspace',async({page})=>{
  const errors=await workspace(page,active,screen);
  const calls:string[]=[];
  await page.route('**/knowledge/mcp/v1',async route=>{
    const req=route.request();
    expect(await req.headerValue('cookie')).toBeNull();
    expect(await req.headerValue('authorization')).toBeNull();
    expect(await req.headerValue('referer')).toBeNull();
    expect(req.postDataJSON()).toEqual({id:'search',jsonrpc:'2.0',method:'tools/call',
      params:{name:'knowledge.search',arguments:{query:'учёт',as_of:expect.stringMatching(/^\d{4}-\d\d-\d\d$/),known_at:expect.any(String)}}});
    await route.fulfill({json:{id:'search',jsonrpc:'2.0',result:{content:[{type:'text',text:'Учёт возврата'}]}}});
  });
  await page.route('**/ui/form-preview',async route=>{
    const {clientOpId,kind,directiveId}=route.request().postDataJSON() as Record<string,string>;
    expect(kind).toBe('AckDirective');
    expect(directiveId).toMatch(/^uid_/);
    await route.fulfill({json:{ackClientOpId:clientOpId}});
  });
  await page.route('**/ai/mcp',async route=>{
    const req=route.request();
    const {id,method,params}=req.postDataJSON() as {id:string;method:string;params:{name?:string;arguments?:Record<string,string>}};
    expect(req.headers()['x-axioma-csrf']).toBe('browser-nonce');
    expect(req.headers()['mcp-method']).toBe(method);
    expect(req.headers()['mcp-name']).toBe(params.name??'-');
    calls.push(params.name??method);
    const reply=(result:object)=>route.fulfill({json:{jsonrpc:'2.0',id,result}});
    if(method==='app/approve'){
      expect(params).toEqual({draft,proofToken:'signed-factor'});
      return reply({_meta:{approval_token:'one-use'}});
    }
    if(params.name==='app__commit_approved'){
      expect(params.arguments).toEqual({draft,approval_token:'one-use'});
      return reply({structuredContent:{receiptId:'cmd_00000000000000000000000003'}});
    }
    if(params.name==='doc__propose_commit'){
      expect(params.arguments).toEqual({docId});
      return reply({_meta:{hitl:{source:'ServerResolved',challenge:'verify-document',afterStatus:'POSTED',draft}}});
    }
    expect(params).toMatchObject({_meta:{catalog:'aifina.chat.widgets.v1',surfaceId:expect.stringMatching(/^thr_/),functionCallId:id}});
    const kind=params.name?.replace('__','.');
    if(kind==='ui.render_inline_table')expect(params.arguments).toMatchObject({
      viewKey:'doc.header',filters:{docId},narrative:'Итого {{metric_ref:total}}'});
    const payload=kind==='ui.render_inline_table'?{...draft,narrative:'Итого {{metric_ref:total}}'}:{target:params.arguments?.target};
    return reply({_meta:{uiDirective:{version:'1',kind,expectedOrgId:org,expectedPersonaEpoch:1,
      expectedScreenEpoch:Number(params.arguments?.screenEpoch),applyIfBackground:false,payload}}});
  });
  await page.keyboard.press('Alt+a');
  const chat=page.getByRole('complementary',{name:'chat'});
  const click=(name:string)=>chat.getByRole('button',{name,exact:true}).click();
  await chat.getByLabel('Номер документа').fill('Private invoice');
  await click('Справка');
  await expect(chat).toContainText('Учёт возврата');
  await click('Перейти к разделу');
  await expect(page.getByRole('button',{name:'Главный бухгалтер'})).toBeFocused();
  await click('Сумма документа');
  await expect(chat.getByRole('table')).toContainText('150 000,00 RUB');
  await expect(chat).toContainText('Итого 150 000,00 RUB');
  await click('Открыть отчёт');
  await expect(page.getByText('Оборотно-сальдовая ведомость')).toBeVisible();
  await click('Перейти к разделу');
  await click('Показать кнопку');
  await expect(page.getByText('Post document')).toBeFocused();
  await click('+ Новый чат');
  await expect(chat.getByRole('table')).toHaveCount(0);
  await click('Проверить документ');
  await chat.getByLabel('HumanActorProof').fill('signed-factor');
  const button=chat.getByRole('button',{name:'Подтвердить проведение'});
  await button.evaluate(el=>(el as HTMLButtonElement).click());
  await expect(chat).toContainText('verify-document');
  expect(calls).toEqual(['ui__navigate','ui__render_inline_table','ui__open_report','ui__navigate',
    'ui__highlight_control','doc__propose_commit']);
  await button.click();
  await expect(chat).toContainText('Проведено · cmd_00000000000000000000000003');
  expect(calls.slice(6)).toEqual(['app/approve','app__commit_approved']);
  expect(errors).toEqual([]);
});

test('cancel and Alt+P fence late results and all previous conversations',async({page})=>{
  const owner={role:'owner',title:'Owner',screenKey:'studio.owner_cockpit'};
  await workspace(page,active,screen,async()=>{
    await page.route('**/api/v1/ui/shell',route=>route.fulfill({json:{active,destinations:[active,owner]}}));
    await page.route('**/api/v1/ui/screens/studio.owner_cockpit*',route=>route.fulfill({json:{screen:fixture.owner}}));
    await page.route('**/api/v1/personas/activate',route=>route.fulfill({json:{}}));
  });
  const held=new Map<string,()=>void>();
  const cancelled:string[]=[];
  await page.route('**/ai/mcp',async route=>{
    const {id}=route.request().postDataJSON() as {id:string};
    await new Promise<void>(resolve=>held.set(id,resolve));
    await route.fulfill({json:{id,jsonrpc:'2.0',result:{_meta:{uiDirective:{version:'1',
      kind:'ui.render_inline_table',expectedOrgId:org,expectedPersonaEpoch:1,expectedScreenEpoch:2,
      applyIfBackground:false,payload:draft}}}}});
  });
  await page.route('**/ai/runs/*/cancel',async route=>{
    expect(route.request().headers()['x-axioma-csrf']).toBe('browser-nonce');
    const id=route.request().url().split('/').at(-2)!;
    expect(held.has(id)).toBe(true);
    cancelled.push(id);
    await route.fulfill({json:{cancelled:true}});
  });
  await page.keyboard.press('Alt+a');
  const chat=page.getByRole('complementary',{name:'chat'});
  for(const n of [1,2]){
    await chat.getByRole('button',{name:'Сумма документа'}).click();
    await expect.poll(()=>held.size).toBe(n);
    if(n===1){
      await chat.getByText('Отменить запрос').click();
      await chat.getByText('+ Новый чат').click();
    }else await page.keyboard.press('Alt+p');
    await expect.poll(()=>cancelled.length).toBe(n);
  }
  for(const release of held.values())release();
  await expect(page.getByRole('button',{name:'Owner'})).toHaveAttribute('aria-pressed','true');
  await page.keyboard.press('Alt+a');
  await expect(chat).toBeVisible();
  await expect(chat).not.toContainText('Сумма документа');
  await expect(chat).not.toContainText('Чат 2');
  await expect(chat.getByRole('table')).toHaveCount(0);
});

test('rejects crossed calls and foreign directives, retains the server denial, and updates usage',async({page})=>{
  const errors=await workspace(page,active,screen);
  let count=0;
  await page.route('**/ai/mcp',async route=>{
    const {id,params}=route.request().postDataJSON() as {id:string;params:{
      _meta:{surfaceId:string;functionCallId:string;catalog:string};arguments:{screenEpoch:string}}};
    count++;
    if(count===3)return route.fulfill({status:403,contentType:'application/problem+json',
      json:{status:403,code:'aifina.auth.ai_execution_forbidden'}});
    const uiDirective={kind:'ui.render_inline_table',version:'1',applyIfBackground:false,
      expectedOrgId:count===1?'org_00000000000000000000000002':org,
      expectedPersonaEpoch:1,expectedScreenEpoch:Number(params.arguments.screenEpoch),payload:draft};
    const events=[
      {...params._meta,kind:'usage_update',mode:'ai_subscription',tokens:'70'},
      {...params._meta,kind:'usage_update',mode:'ai_metered',tokens:'99',cap:{minor:'5000',currency:'RUB'}},
    ];
    await route.fulfill({json:{id,jsonrpc:'2.0',result:{_meta:{...params._meta,
      functionCallId:count===2?'tcl_00000000000000000000000000':id,uiDirective,events}}}});
  });
  await page.keyboard.press('Alt+a');
  const chat=page.getByRole('complementary',{name:'chat'});
  const request=()=>chat.getByRole('button',{name:'Сумма документа'}).click();
  for(const n of [1,2]){
    await request();
    await expect(chat.getByText(/Запрос не выполнен/)).toHaveCount(n);
    await expect(chat.getByRole('table')).toHaveCount(0);
  }
  await request();
  await expect(chat).toContainText('Действие запрещено · aifina.auth.ai_execution_forbidden');
  await request();
  await expect(chat).toContainText('ai_subscription · 70 токенов');
  await expect(chat).toContainText('ai_metered · 99 токенов · Лимит 50,00 RUB');
  expect(errors).toEqual([]);
});
