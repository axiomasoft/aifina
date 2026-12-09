import {createHash} from 'node:crypto';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {expect, it} from 'vitest';
import {sandboxProxy} from '../sandbox-proxy.mjs';

it('serves verified widget bytes under isolated CSP and rejects changed assets', async()=>{
  const directory=await mkdtemp(join(tmpdir(),'studio-widget-'));
  const bytes='<p>Widget</p>';
  const sha256=createHash('sha256').update(bytes).digest('hex');
  const ext='ext_01J00000000000000000000051';
  const uri='ui://widget/main';
  const file=join(directory,sha256+'.html');
  const server=sandboxProxy(directory,{[ext]:{[uri]:{sha256,scriptHashes:[]}}},'https://app.example');
  try {
    await writeFile(file,bytes);
    await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
    const url='http://127.0.0.1:'+server.address().port+'/extensions/'+ext+'?resource='+encodeURIComponent(uri);
    const ok=await fetch(url);
    expect(ok.status).toBe(200);
    expect(ok.headers.get('content-security-policy')).toContain("connect-src 'none'");
    expect(ok.headers.get('content-security-policy')).toContain('sandbox allow-scripts');
    expect(ok.headers.has('access-control-allow-origin')).toBe(false);
    expect(await ok.text()).toBe(bytes);
    await writeFile(file,'changed');
    expect((await fetch(url)).status).toBe(409);
  } finally {server.closeAllConnections();await new Promise(resolve=>server.close(resolve));await rm(directory,{recursive:true});}
});
