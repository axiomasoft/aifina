import {test,expect} from '@playwright/test';
import {readFile} from 'node:fs/promises';
import fixture from '../../src/generated/schemas/dual_persona.json' with {type:'json'};
import {workspace,grid} from './workspace';

test('OIDC host exchange, invoice draft, posting receipt, pinned trial balance and downloads',async({page})=>{
  const id='doc_00000000000000000000000001',journal='jrn_00000000000000000000000002';
  const active={role:'chief_accountant',title:'Главный бухгалтер',screenKey:'studio.chief_workbench',
    rowHeightPx:28,navSections:['ledger','primary_docs','edo','taxes','assets_stock','close','reports']};
  const draft={id,orgId:'org_00000000000000000000000001',date:'2026-04-15',number:'Счёт № 37',
    revision:4,idempotencyKey:'invoice-post-key-37',resources:{},ocrBoxes:[],
    lines:[{id:'lin_00000000000000000000000002',amount:{minor:'9007199254740993',currency:'RUB'}}]};
  const errors=await workspace(page,active,{screen:fixture.chiefAccountant,drafts:[draft]});
  await expect(page.locator('#axf-doc_number')).toHaveValue('Счёт № 37');
  await expect(page.getByText(/90.071.992.547.409,93 RUB/)).toBeVisible();
  await expect(page.getByRole('navigation',{name:'Разделы'}).getByRole('button')).toHaveCount(7);
  await page.keyboard.press('Alt+i');
  await expect(page.getByRole('complementary',{name:'inspector'})).toBeVisible();
  await page.keyboard.press('Alt+a');
  await expect(page.getByRole('complementary',{name:'inspector'})).toHaveCount(0);
  await expect(page.getByRole('complementary',{name:'chat'})).toBeVisible();
  await page.keyboard.press('Escape');
  let posted=false;
  await page.route('**/ui/screens/studio.journal?*',route=>route.fulfill({json:{journalEntryId:journal}}));
  await page.route('**/docs/primary/*/post',async route=>{
    const req=route.request();
    expect(new URL(req.url()).pathname).toBe('/api/v1/docs/primary/'+id+'/post');
    expect(req.headers()['x-axioma-csrf']).toBe('browser-nonce');
    expect(req.headers()['idempotency-key']).toBe('invoice-post-key-37');
    expect(req.postData()).toBe('{"expectedDraftRevision":4,"resources":{}}');
    expect(posted).toBe(false);
    posted=true;
    await route.fulfill({json:{data:{aggregateId:id},meta:{cmdReceiptId:'cmd_00000000000000000000000009'}}});
  });
  await page.getByText('Post document').click();
  await expect(page.getByText(id+' POSTED '+journal)).toBeVisible();
  await page.keyboard.press('Shift+r');
  await expect(page.getByText('Было · запись '+journal)).toBeVisible();
  await page.getByText('Отмена').click();
  const filters={period:{start:'2026-04-01',end:'2026-04-30'},currency:'RUB',bookCode:'MGMT'};
  await page.route('**/reports/query',async route=>{
    expect(posted).toBe(true);
    expect(route.request().postDataJSON()).toEqual({viewKey:'reports.osv',limit:80,filters});
    await route.fulfill({json:{data:{pinnedWatermark:'81',rows:[{accountId:'acc_00000000000000000000000041',
      turnoverDr:{minor:'9007199254740993',currency:'RUB'},turnoverCr:{minor:'0',currency:'RUB'}}]}}});
  });
  await page.getByText('reports',{exact:true}).click();
  for(const [name,value] of [['Книга','MGMT'],['Валюта','RUB'],['С','2026-04-01'],['По','2026-04-30']] as const)
    await page.getByLabel(name,{exact:true}).fill(value);
  await page.getByText('Сформировать ОСВ').click();
  await expect(page.getByRole('table')).toContainText('90 071 992 547 409,93 RUB');
  for(const [format,magic] of [['pdf','%PDF-'],['xlsx','PK\x03\x04']] as const){
    await page.route('**/reports/export/'+format,async route=>{
      expect(route.request().headers()['x-axioma-csrf']).toBe('browser-nonce');
      expect(route.request().postDataJSON()).toEqual({viewKey:'reports.osv',limit:80,filters:{...filters,pinnedWatermark:'81'}});
      await route.fulfill({contentType:'application/octet-stream',body:magic+'artifact'});
    });
    const download=page.waitForEvent('download');
    await page.getByText(format.toUpperCase()).click();
    const file=await download;
    expect(file.suggestedFilename()).toBe('ОСВ.'+format);
    expect((await readFile(await file.path())).toString()).toBe(magic+'artifact');
  }
  expect(errors).toEqual([]);
});

test('150 ms delayed edit after Tab preserves price, applies derived cells, then accepts atomic TSV',async({page})=>{
  const id='row_00000000000000000000000001';
  const errors=await grid(page,40);
  const sent:string[]=[];
  let release!:()=>void; const gate=new Promise<void>(r=>{release=r;});
  let notify!:()=>void; const first=new Promise<void>(r=>{notify=r;});
  await page.route('**/ui/form-preview',async route=>{
    const body=route.request().postDataJSON();
    const ackClientOpId=body.clientOpId;
    const value=(field:string,minor:string)=>({op:'replace',path:'/rows/'+id+'/'+field,value:{minor,currency:'RUB'}});
    if(body.kind==='PasteTsvRange'){
      expect(body).toEqual({kind:'PasteTsvRange',clientOpId:'cmd_00000000000000000000000004',currency:'RUB',
        rows:[id],columns:['price','units'],tsv:'8500.45\t4'});
      await route.fulfill({json:{ackClientOpId,patch:[value('price','850045'),value('units','400')]}});
      return;
    }
    sent.push(body.field+'='+body.value.minor);
    if(sent.length===1){
      notify();
      await new Promise(resolve=>setTimeout(resolve,150));
      await route.fulfill({json:{ackClientOpId,patch:[
        value('price','1250000'),value('sum','750'),value('vat','145'),
        {op:'replace',path:'/pinnedFooterRows/0/sum',value:{minor:'800',currency:'RUB'}}]}});
    } else {
      await gate;
      await route.fulfill({json:{ackClientOpId,patch:[value(body.field,body.value.minor)]}});
    }
  });
  const price=page.getByLabel('Цена').first(),units=page.getByLabel('Объём').first();
  await price.fill('12500');
  await first;
  await price.fill('12500,50');
  await price.press('Tab');
  await expect(units).toBeFocused();
  await page.keyboard.type('3');
  await page.keyboard.press('Enter');
  await expect(page.getByText('7,50 RUB')).toBeVisible();
  await expect(page.getByText('1,45 RUB')).toBeVisible();
  await expect(page.getByRole('row',{name:'Итого'})).toContainText('8,00 RUB');
  await expect(price).toHaveValue('12500,50');
  expect(sent).toEqual(['price=1250000','price=1250050','units=300']);
  release();
  await expect(units).toHaveValue('3,00');
  await price.evaluate(el=>{
    const clipboardData=new DataTransfer();
    clipboardData.setData('text/plain','"8\u00a0500,45"\t4\r\n');
    el.dispatchEvent(new ClipboardEvent('paste',{clipboardData,bubbles:true,cancelable:true}));
  });
  await expect(price).toHaveValue('8500,45');
  await expect(units).toHaveValue('4,00');
  const view=page.locator('.viewport');
  await view.evaluate(el=>el.scrollTop=440);
  await page.getByRole('grid').press('Alt+d');
  await expect.poll(()=>view.evaluate(el=>el.scrollTop)).toBe(280);
  await expect(page.getByRole('button',{name:'Плотность · 28 px'})).toBeVisible();
  await page.getByRole('grid').press('Control+End');
  await expect(page.locator('[data-ui-element-id="row_00000000000000000000000040:vat"]')).toBeFocused();
  const close=page.waitForRequest('**/analytics/grid-session/close');
  await page.route('**/analytics/grid-session/close',route=>route.fulfill({status:204}));
  await page.evaluate(()=>window.dispatchEvent(new PageTransitionEvent('pagehide')));
  expect((await close).headers()['x-axioma-csrf']).toBe('browser-nonce');
  expect(errors).toEqual([]);
});

test('account filters address the real grid window transport and keep date pivot available',async({page})=>{
  const errors=await workspace(page,{role:'external_auditor',title:'Аудитор',screenKey:'external_auditor',
    navSections:['ledger','primary_docs','audit_trail','reports']},{screen:{bindings:{},document:{
      schemaJson:{schemaId:'external_auditor',schemaVersion:'aifina.ui/v2',root:{id:'page',component:'AfPage'}}}}});
  await page.route('**/analytics/grid-window',async route=>{
    expect(route.request().headers()['x-axioma-csrf']).toBe('browser-nonce');
    expect(route.request().postDataJSON()).toEqual({cursor:null,pinnedWatermark:null,limit:80,queryEpoch:1,
      filters:{accountId:'acc_00000000000000000000000041',bookCode:'MGMT',currency:'RUB',
        period:{start:'2026-04-01',end:'2026-04-30'}}});
    await route.fulfill({json:{cursor:null,queryEpoch:1,pinnedWatermark:'81',pinnedFooterRows:[],
      rows:[{key:{ulid:'jln_00000000000000000000000001',sortKey:'81/1'},
        cells:{date:{text:'2026-04-15'},debit:{minor:'1278',currency:'RUB'}}}]}});
  });
  await page.getByText('Account card').click();
  for(const [name,value] of Object.entries({accountId:'acc_00000000000000000000000041',bookCode:'MGMT',
    currency:'RUB',start:'2026-04-01',end:'2026-04-30'}))await page.getByLabel(name,{exact:true}).fill(value);
  await page.getByText('Apply filters').click();
  await expect(page.getByText('12,78 RUB')).toBeVisible();
  await page.getByText('Date pivot').click();
  await page.getByRole('button',{name:'2026',exact:true}).click();
  await expect(page.getByText('12,78 RUB')).toHaveCount(0);
  expect(errors).toEqual([]);
});
