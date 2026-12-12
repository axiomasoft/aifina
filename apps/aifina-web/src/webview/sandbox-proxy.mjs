// Run behind TLS on the dedicated VITE_STUDIO_SANDBOX_ORIGIN. The installer writes
// an operator-owned index of verified package resources and content-addressed HTML.
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';

export function sandboxProxy(directory, index, parentOrigin) {
  const parent = new URL(parentOrigin);
  if (parent.protocol !== 'https:' || parent.origin !== parentOrigin) throw Error('HTTPS parent origin required');
  return createServer(async (req, res) => {
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('Referrer-Policy', 'no-referrer');
    res.setHeader('Cache-Control', 'no-store');
    try {
      const url = new URL(req.url, 'https://sandbox.invalid');
      const match = /^\/extensions\/(ext_[0-7][0-9A-HJKMNP-TV-Z]{25})$/.exec(url.pathname);
      const uri = url.searchParams.get('resource');
      const entry = match && Object.hasOwn(index,match[1]) && Object.hasOwn(index[match[1]],uri) && index[match[1]][uri];
      if (req.method !== 'GET' || !uri || url.searchParams.size !== 1 ||
          !/^(ui|axioma-ext|aifina-ext):\/\/[a-z0-9._/-]+$/.test(uri) ||
          uri.split('/').slice(2).some(s=>!s || s==='.' || s==='..') || !entry || !/^[0-9a-f]{64}$/.test(entry.sha256) ||
          !Array.isArray(entry.scriptHashes) || !entry.scriptHashes.every(h=>typeof h==='string' && /^sha256-[A-Za-z0-9+/]{43}=$/.test(h))) {
        res.writeHead(404).end();return;
      }
      const bytes = await readFile(join(directory,entry.sha256+'.html'));
      if (createHash('sha256').update(bytes).digest('hex') !== entry.sha256) {
        res.writeHead(409).end();return;
      }
      const scripts = entry.scriptHashes.map(h=>"'"+h+"'").join(' ') || "'none'";
      res.writeHead(200, {
        'Content-Type':'text/html; charset=utf-8',
        'Content-Security-Policy':"default-src 'none'; script-src "+scripts+"; style-src 'unsafe-inline'; connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts; frame-ancestors "+parent.origin
      }).end(bytes);
    } catch {res.writeHead(404).end();}
  });
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const directory = process.env.AIFINA_STUDIO_WIDGET_DIR;
  const index = JSON.parse(await readFile(join(directory,'index.json'),'utf8'));
  sandboxProxy(directory,index,process.env.AIFINA_STUDIO_PARENT_ORIGIN).listen(Number(process.env.PORT ?? 8081),'127.0.0.1');
}
