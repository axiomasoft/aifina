import {shallowRef, type ShallowRef} from 'vue';

// Replace immutable snapshots without wrapping server DTOs in deep reactive proxies.
export function state<T>(initial: T) {
  const snapshot: ShallowRef<T> = shallowRef(initial);
  function update(value: T | ((previous:T) => T)) {
    snapshot.value = typeof value === 'function'
      ? (value as (previous:T) => T)(snapshot.value) : value;
  }
  return [snapshot, update] as const;
}
