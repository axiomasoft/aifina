import {test,expect} from '@playwright/test';
import {grid} from './workspace';

test('reload restores write access, logout hides workspace and Back cannot reopen it',async({page})=>{
  const errors=await grid(page,2);
  await page.route('**/api/v1/auth/bff/session',async route=>{
    expect(route.request().headers()['x-aifina-restore']).toBe('1');
    await route.fulfill({json:{sessionId:'session-test',expiresAtEpochSeconds:4102444800,csrfToken:'restored'}});
  });
  await page.reload();
  await expect(page.getByRole('grid')).toBeVisible();
  await page.evaluate(()=>history.pushState({},'', '/app?tab=2'));
  let attempts=0;
  await page.route('**/api/v1/auth/bff/logout',async route=>{
    expect(route.request().headers()['x-axioma-csrf']).toBe('restored');
    attempts++;
    if(attempts===1){
      await route.fulfill({status:503,json:{code:'aifina.infra.upstream_unavailable'}});
    } else {
      await route.fulfill({headers:{'Set-Cookie':'__Host-af_sess=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0'},json:{loggedOut:true}});
    }
  });
  page.on('dialog',dialog=>dialog.accept());
  const logout=page.getByRole('button',{name:'Выйти',exact:true});
  await logout.click();
  await expect(page.getByRole('alert')).toContainText('Не удалось подтвердить выход');
  await expect(page.getByRole('grid')).toHaveCount(0);
  await page.getByText('Проверить сеанс снова').click();
  await expect(page.getByRole('grid')).toBeVisible();
  await logout.click();
  await expect(page.getByText('Вход в AiFina')).toBeVisible();
  await page.goBack();
  await expect(page.getByRole('grid')).toHaveCount(0);
  await page.reload();
  await expect(page.getByText('Вход в AiFina')).toBeVisible();
  expect(attempts).toBe(2);
  expect(errors).toEqual([]);
});

test('logout clears the open workspace in a second tab',async({page,context})=>{
  const peer=await context.newPage();
  await grid(page,2,async()=>{await grid(peer,2);});
  await page.route('**/api/v1/auth/bff/logout',route=>route.fulfill({json:{loggedOut:true}}));
  page.on('dialog',dialog=>dialog.accept());
  await page.getByRole('button',{name:'Выйти',exact:true}).click();
  await expect(peer.getByText('Вход в AiFina')).toBeVisible();
  await expect(peer.getByRole('grid')).toHaveCount(0);
});
