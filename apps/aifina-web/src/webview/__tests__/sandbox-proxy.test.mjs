import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {expect, it} from 'vitest';
import {sandboxProxy} from '../sandbox-proxy.mjs';

it('serves verified widget bytes under isolated CSP and rejects changed assets', async()=>{
  const directory=await mkdtemp(join(tmpdir(),'studio-widget-'));
  const bytes='<script>document.title="Verified"</script>';
  const hash='sha256-ncuOXXt3MLepktoTdBFJrSgklC/Q15GND2szGKJxW18=';
  const sha256='3e879ca395b9840a9ac598045a1c9aa8f1109513e1f00821694b706ec6267664';
  const ext='ext_01J00000000000000000000051';
  const uri='ui://widget/main';
  const file=join(directory,sha256+'.html');
  const server=sandboxProxy(directory,{[ext]:{
    [uri]:{sha256,scriptHashes:[hash]},
    [uri+'bad']:{sha256,scriptHashes:["'unsafe-inline'"]},
    ['ui://widget/../main']:{sha256,scriptHashes:[hash]},
  }},'https://app.example');
  try {
    await writeFile(file,bytes);
    await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
    const url='http://127.0.0.1:'+server.address().port+'/extensions/'+ext+'?resource='+encodeURIComponent(uri);
    expect((await fetch(url+'missing')).status).toBe(404);
    expect((await fetch(url+'&resource=other')).status).toBe(404);
    expect((await fetch(url+'bad')).status).toBe(404);
    expect((await fetch(url.replace('main','..%2Fmain'))).status).toBe(404);
    const ok=await fetch(url);
    expect(ok.status).toBe(200);
    expect(ok.headers.get('content-security-policy')).toBe(
      "default-src 'none'; script-src 'sha256-ncuOXXt3MLepktoTdBFJrSgklC/Q15GND2szGKJxW18='; style-src 'unsafe-inline'; connect-src 'none'; "+
      "frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts; frame-ancestors https://app.example");
    expect(ok.headers.has('access-control-allow-origin')).toBe(false);
    expect(await ok.text()).toBe(bytes);
    await writeFile(file,'changed');
    expect((await fetch(url)).status).toBe(409);
  } finally {server.closeAllConnections();await new Promise(resolve=>server.close(resolve));await rm(directory,{recursive:true});}
});
