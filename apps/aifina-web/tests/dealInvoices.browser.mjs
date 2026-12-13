// Run from apps/aifina-web after build:embed. Uses Chrome and the existing Vite preview server.
import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {promisify} from 'node:util';
import {brotliDecompressSync} from 'node:zlib';
import {preview} from 'vite';

const chrome = process.env.CHROME_BIN || 'google-chrome';
const run = promisify(execFile);
const esm = '/aifina-deal-invoices.js';
const br = await readFile('dist-embed' + esm + '.br');
assert.deepEqual(brotliDecompressSync(br), await readFile('dist-embed' + esm));
assert.ok(br.length <= 25600);

async function measure() {
  const start = performance.now();
  await import('/aifina-deal-invoices.js');
  const el = document.createElement('aifina-deal-invoices');
  el.dealUuid = 'deal';
  el.getSiblingToken = async () => 'browser-fixture';
  document.body.append(el);
  const root = el.shadowRoot;
  const [create,ledger] = root.querySelectorAll('button');
  const enabled = () => new Promise(resolve => {
    const observer = new MutationObserver(() => {
      if (!create.disabled) { observer.disconnect(); resolve(); }
    });
    observer.observe(create,{attributes:true});
  });
  await enabled();
  const ms = performance.now() - start;
  const require = (condition, message) => { if (!condition) throw Error(message); };
  require(root.textContent.includes('DRAFT'), 'missing scoped row');
  require(getComputedStyle(create).display !== 'none' && document.querySelectorAll('button').length === 0, 'CSS escaped');
  const routes = [];
  document.addEventListener('aifina:open-full-ledger', e => routes.push(e.detail.orgId + e.detail.route));
  create.click(); ledger.click();
  require(routes.join(',') === 'org/app/accounting/invoices/new?dealUuid=deal,org/app/accounting/invoices','navigation');
  let posted;
  document.addEventListener('aifina:invoice-created', e => { posted = e; });
  await el.refresh();
  require(posted?.composed && posted.bubbles && posted.detail.totalGrossMinor === 9007199254740993n,'event');
  require(posted.detail.vaulterPdfNodeUuid === null && !root.querySelector('a'),'vault');
  const stale = el.refresh();
  el.dealUuid = 'next';
  await enabled();
  await stale;
  require(root.textContent.includes('Счетов пока нет') && !root.querySelector('li'), 'stale response ' + root.textContent);
  ledger.click();
  require(routes.at(-1) === 'next-org/app/accounting/invoices', 'stale navigation');
  el.dealUuid = 'loop';
  await new Promise(resolve => {
    const observer = new MutationObserver(() => {
      if (root.textContent.includes('Repeated invoice cursor')) { observer.disconnect(); resolve(); }
    });
    observer.observe(root.querySelector('output'),{childList:true});
  });
  require(create.disabled && !root.querySelector('li'), 'cursor loop');
  el.setAttribute('seam-base-path','https://foreign.invalid');
  require(create.disabled && root.textContent.includes('local seam'), 'origin');
  parent.postMessage({ms, bytes:performance.getEntriesByType('resource').find(e=>e.name.endsWith('.js')).transferSize},location.origin);
}

// Hold window.load until both frames finish, so --dump-dom uses the real clock.
let pending, delayed, nextReady = false;
let moduleLoads = 0, reads = 0;
const server = await preview({configFile:false, build:{outDir:'dist-embed'},preview:{host:'127.0.0.1',port:0},
  plugins:[{name:'embed-measurement',configurePreviewServer(s) {
    s.middlewares.use((req,res,next)=>{
      res.setHeader('Cache-Control','no-store');
      if(req.url === '/wait') {pending = res; return;}
      if(req.url === '/done') {pending.end(); return res.end();}
      if(req.url === esm) {
        ++moduleLoads;
        res.writeHead(200,{'Content-Type':'text/javascript','Content-Encoding':'br','Cache-Control':'public,max-age=600'});
        return res.end(br);
      }
      const prefix = '/api/v1/seams/sibling/deals/';
      if(req.url.startsWith(prefix) && req.headers['x-sibling-token']==='browser-fixture'){
        const path = req.url.slice(prefix.length);
        if(path==='next/invoices'){
          res.end(JSON.stringify({data:{orgId:'next-org',dealUuid:'next',invoices:[]},meta:{nextCursor:null}}));
          if(delayed){ delayed(); delayed = undefined; }
          else nextReady = true;
          return;
        }
        if(path==='loop/invoices' || path==='loop/invoices?cursor=repeat')
          return res.end(JSON.stringify({data:{orgId:'next-org',dealUuid:'loop',invoices:[]},meta:{nextCursor:'repeat'}}));
        assert.equal(path,'deal/invoices');
        const money = {currency:'RUB',minor:'9007199254740993'};
        const status = ['DRAFT','POSTED','PAID'][reads++ % 3];
        if(status==='PAID' && !nextReady){
          delayed = () => res.end(JSON.stringify({data:{orgId:'org',dealUuid:'deal',invoices:[]},meta:{nextCursor:null}}));
          return;
        }
        nextReady = false;
        return res.end(JSON.stringify({data:{orgId:'org',dealUuid:'deal',invoices:[{invoiceId:'42',kind:'UPD_503',
          number:'42',status,totalGross:money,vat:money,paid:money,vaulterRef:'vault://sha256/bad'}]},meta:{nextCursor:null}}));
      }
      res.setHeader('Content-Type','text/html; charset=utf-8');
      if(req.url === '/frame') return res.end(`<style>button{display:none!important}</style><body><script type=module>
        (${measure})().catch(e=>parent.postMessage({error:e.message},location.origin))</script>`);
      if(req.url === '/') return res.end(`<body><img src="/wait"><main></main><script>
        const samples = [];
        function load(){const f=document.createElement('iframe'); f.src='/frame'; document.querySelector('main').replaceChildren(f);}
        onmessage=e=>{
          if(e.origin!==location.origin || e.source!==document.querySelector('iframe')?.contentWindow)return;
          samples.push(e.data);
          if(samples.length===2 || e.data.error) {document.querySelector('main').textContent=JSON.stringify(samples); fetch('/done');}
          else load();
        }; load();</script>`);
      next();
    });
  }}]});
try {
  const url = server.resolvedUrls.local[0];
  const cold = [], warm = [];
  for(let i=0;i<20;i++){
    const dir = await mkdtemp(join(tmpdir(), '.chrome-'));
    try {
      const {stdout} = await run(chrome,['--headless','--disable-background-networking','--no-first-run',
        '--user-data-dir='+dir,'--dump-dom',url],{timeout:15000});
      const match = stdout.match(/<main>(\[.*\])<\/main>/);
      assert.ok(match,stdout);
      const [a,b] = JSON.parse(match[1]);
      assert.ok(a.bytes>0 && b?.bytes===0,match[1]);
      cold.push(a.ms); warm.push(b.ms);
    } finally {await rm(dir,{recursive:true,force:true,maxRetries:3});}
  }
  assert.equal(moduleLoads,20);
  assert.equal(reads,120);
  function stats(samples){
    const s = samples.toSorted((a,b)=>a-b);
    return {samples,median:(s[9]+s[10])/2,p95:s[18]};
  }
  console.log(JSON.stringify({browser:(await run(chrome,['--version'])).stdout.trim(),brotli:br.length,
    cold:stats(cold),warm:stats(warm)}));
  assert.ok(Math.max(...cold)<=100);
} finally { await server.close(); }
