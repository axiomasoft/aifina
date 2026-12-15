import {setImmediate} from "node:timers";
import {nextTick, render, type VNode} from 'vue';
export function createRoot(host: Element) {
  return {render:(node:VNode) => render(node, host), unmount:() => render(null, host)};
}
export async function act(action: () => unknown) {
  await action();
  await new Promise<void>(resolve => setImmediate(resolve));
  await nextTick();
}
