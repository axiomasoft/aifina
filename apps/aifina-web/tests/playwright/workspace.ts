import {expect,type Page} from '@playwright/test';

export async function workspace(page:Page,active:object,screen:object,beforeLogin?:()=>Promise<void>) {
  const errors:string[]=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.route('**/api/v1/auth/bff/session',async route=>{
    expect(route.request().method()).toBe('POST');
    expect(route.request().headers().authorization).toBe('Bearer oidc-test-exchange');
    await route.fulfill({status:201,headers:{'Set-Cookie':'__Host-af_sess=browser; Secure; HttpOnly; SameSite=Strict; Path=/'},
      json:{sessionId:'session-test',expiresAtEpochSeconds:4102444800,csrfToken:'browser-nonce'}});
  });
  await page.route('**/api/v1/ui/shell',async route=>{
    const cookie=await route.request().headerValue('cookie');
    if(cookie!=='__Host-af_sess=browser') {
      await route.fulfill({status:401,contentType:'application/problem+json',
        json:{status:401,code:'aifina.auth.unauthenticated'}});
      return;
    }
    await route.fulfill({json:{active,destinations:[active]}});
  });
  await page.route('**/api/v1/ui/screens/**',route=>route.fulfill({json:screen}));
  await page.goto('/app');
  await expect(page.getByText('aifina.auth.unauthenticated')).toBeVisible();
  await beforeLogin?.();
  await page.evaluate(async path=>{
    const session=await import(path);
    await session.startSession('oidc-test-exchange');
  },'/session.js');
  await expect(page.getByRole('navigation',{name:'Разделы'})).toBeVisible();
  return errors;
}

export async function grid(page:Page,count:number,beforeLogin?:()=>Promise<void>) {
  const active={role:'primary_accountant',screenKey:'primary_accountant',title:'Первичные документы',
    navSections:['primary_docs','reports','parties','recon'],rowHeightPx:44};
  const columns=[{key:'price',title:'Цена',editable:true},{key:'units',title:'Объём',editable:true},
    {key:'sum',title:'Сумма'},{key:'vat',title:'Налог'}];
  const rows=Array.from({length:count},(_,i)=>({key:{ulid:'row_'+String(i+1).padStart(26,'0'),sortKey:String(i)},cells:{}}));
  const schemaJson={schemaVersion:'aifina.ui/v2',schemaId:'primary_accountant',title:'Позиции',
    root:{component:'AfPage',id:'page',children:[{component:'AfDataGrid',id:'lines',columns}]}};
  const errors=await workspace(page,active,{screen:{document:{schemaJson},bindings:{
    lines:{currency:'RUB',rows,pinnedFooterRows:[{}],gridSessionId:'grid_00000000000000000000000001'}}}},beforeLogin);
  await expect(page.getByRole('grid')).toHaveAttribute('aria-rowcount',String(count+1));
  await expect(page.getByLabel('Цена').first()).toBeVisible();
  return errors;
}
