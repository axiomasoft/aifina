import {readFileSync, readdirSync} from 'node:fs';
import {strict as assert} from 'node:assert';
const root = new URL('../', import.meta.url);
const inventory = JSON.parse(readFileSync(new URL('node_modules/.bundle.json', root)));
const scripts = readdirSync(new URL('dist/', root), {recursive:true}).filter(f => f.endsWith('.js'));
assert(scripts.length);
assert.deepEqual(scripts.sort(), Object.keys(inventory).sort());
const modules = Object.values(inventory).flat();
assert(modules.some(id => /vue-table@9\./.test(id)), 'Missing v9 module evidence');
for (const id of modules) {
  assert(!/(?:vue-table|table-core)@8\./.test(id), id);
}
console.log('0 B TanStack Vue Table / table-core v8');
