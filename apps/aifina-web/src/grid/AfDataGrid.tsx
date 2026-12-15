import {defineComponent, shallowRef, watch, computed, useId} from 'vue';
import {state} from '../state';
import {cellSelectionFeature, cellSpanningFeature, useTable} from '@tanstack/vue-table';
import {useVirtualizer} from '@tanstack/vue-virtual';
import {HttpProblem} from '../transport/http';
import {cellText, GridWindowError, GridWindows, type GridRow, type Filters, type FormTransport, type WindowPage} from './gridTransport';

export type GridColumn = {key: string; title: string};
type Props = {columns: readonly GridColumn[]; transport: FormTransport; filters: Filters; epoch: number};
const features = {cellSelectionFeature, cellSpanningFeature};
type Heading = {label: string; depth: number};
type Entry = GridRow | Heading;

// Outline the server's ordered ISO date labels within this window. No local subtotals.
export function outline(rows: GridRow[], collapsed: Set<string>): Entry[] {
  const result: Entry[] = [];
  let previous = '';
  for (const row of rows) {
    const date = cellText(row.cells.date);
    let hidden = false;
    if (/^\d{4}-\d{2}-\d{2}$/.test(date)) {
      for (const [depth, length] of [4, 7, 10].entries()) {
        const label = date.slice(0, length);
        if (!previous.startsWith(label)) result.push({label, depth});
        if (collapsed.has(label)) {
          hidden = true;
          break;
        }
      }
    }
    if (!hidden) result.push(row);
    previous = date;
  }
  return result;
}

export function AfDataGrid(props: Props) {
  return <WindowGrid key={props.epoch} {...props}/>;
}

const WindowGrid = defineComponent(({columns, transport, filters, epoch}: Props) => {
  const source = new GridWindows(transport, filters, epoch);
  const [indexRef, setIndex] = state(0);
  const [pageRef, setPage] = state<WindowPage|undefined>(undefined);
  const [errorRef, setError] = state('');
  const [retryRef, setRetry] = state(0);
  const [heightRef, setHeight] = state(44);
  const [pivotRef, setPivot] = state(false);
  const [collapsedRef, setCollapsed] = state(new Set<string>());
  const [activeRef, select] = state({row: 0, col: 0});
  const grid = shallowRef<HTMLDivElement|null>(null);
  const viewport = shallowRef<HTMLDivElement|null>(null);
  const id = useId();

  watch([indexRef,retryRef], ([index],_,cleanup) => {
    const controller = new AbortController();
    setError('');
    setPage(undefined);
    void source.page(index, controller.signal).then(result => {
      if (!controller.signal.aborted) setPage(result);
    }).catch((e: unknown) => {
      if (controller.signal.aborted) return;
      setError(e instanceof HttpProblem || e instanceof GridWindowError ? e.message : 'Unable to load grid');
    });
    cleanup(() => controller.abort());
  }, {immediate:true});

  const entries = computed(() => {
    const rows = pageRef.value?.rows ?? [];
    return pivotRef.value ? outline(rows, collapsedRef.value) : rows;
  });
  const table = useTable<typeof features, Entry>({features, data:entries,
    columns: columns.map((c, i) => ({id: c.key, accessorFn: row =>
      'label' in row ? (i === 0 ? row.label : '') : cellText(row.cells[c.key])})),
    getRowId: row => 'label' in row ? row.label : row.key.ulid});
  const virtualizer = useVirtualizer(computed(() => ({
    count: entries.value.length, getScrollElement: () => viewport.value,
    estimateSize: () => heightRef.value, initialRect: {width: 720, height: 256}, overscan: 4})));
  watch(heightRef, () => virtualizer.value.measure());
  watch([activeRef,heightRef,pageRef], ([active,height]) => {
    const view = viewport.value;
    if (!view) return;
    const top = active.row * height;
    if (top < view.scrollTop) view.scrollTop = top;
    else if (top + height > view.scrollTop + 256) view.scrollTop = top + height - 256;
    const cell = document.getElementById(`${id}-${active.row}-${active.col}`);
    if (grid.value === document.activeElement) cell?.scrollIntoView?.({block: 'nearest', inline: 'nearest'});
  }, {flush:"post"});

  return () => {
    const index = indexRef.value;
    const page = pageRef.value;
    const error = errorRef.value;
    const retry = retryRef.value;
    const height = heightRef.value;
    const pivot = pivotRef.value;
    const collapsed = collapsedRef.value;
    const active = activeRef.value;
  const data=entries.value, rows=table.getRowsInDisplayOrder(), virtual=virtualizer.value;
  function move(next: number) {
    if (next < 0 || next > source.lastWindow || next === index) return;
    select({row: 0, col: active.col});
    setIndex(next);
  }
  function toggle(label: string) {
    const next = new Set(collapsed);
    if (!next.delete(label)) next.add(label);
    setCollapsed(next);
  }
  function navigate(e: KeyboardEvent) {
    if (e.isComposing || !rows.length || !columns.length) return;
    let {row, col} = active;
    const last = columns.length - 1;
    const entry = data[row];
    const command = e.ctrlKey || e.metaKey;
    switch (e.key) {
      case 'PageDown': if (page?.cursor) move(index + 1); break;
      case 'PageUp': move(index - 1); break;
      case 'ArrowDown': row++; break;
      case 'ArrowUp': row--; break;
      case 'ArrowLeft': col--; break;
      case 'ArrowRight': col++; break;
      case 'Home': col = 0; if (command) row = 0; break;
      case 'End': col = last; if (command) row = rows.length - 1; break;
      case 'Tab':
        if (e.shiftKey && col === 0) {
          if (!row) return;
          row--; col = last;
        } else if (!e.shiftKey && col === last) {
          if (row === rows.length - 1) return;
          row++; col = 0;
        } else col += e.shiftKey ? -1 : 1;
        break;
      case 'Enter':
        if (entry && 'label' in entry) toggle(entry.label);
        else row += e.shiftKey ? -1 : 1;
        break;
      case 'Escape': row = col = 0; break;
      case 'c':
        if (!command || !navigator.clipboard) return;
        void navigator.clipboard.writeText(rows[row]!.getValue<string>(columns[col]!.key));
        break;
      default: return;
    }
    e.preventDefault();
    if (!e.key.startsWith('Page')) select({
      row: Math.min(rows.length - 1, Math.max(0, row)), col: Math.min(last, Math.max(0, col)),
    });
  }

  const size = {display: 'inline-block', width: "180px", boxSizing: 'border-box'} as const;
  const line = {width: columns.length * 180+'px', whiteSpace: 'nowrap'} as const;
  return <section aria-label="Account entries">
    <button aria-pressed={height === 28} onClick={() => setHeight(height === 44 ? 28 : 44)}>Compact</button>
    <button aria-pressed={pivot} onClick={() => {
      setPivot(!pivot); select({row: 0, col: 0});
    }}>Date pivot</button>
    <div role="grid" ref={grid} tabindex={0} aria-rowcount={rows.length + 1 + (page?.pinnedFooterRows.length ?? 0)}
      aria-activedescendant={rows.length ? `${id}-${active.row}-${active.col}` : undefined}
      onKeydown={navigate} style={{overflowX: 'auto'}}>
      <div role="row" style={line}>{columns.map(c =>
        <span role="columnheader" style={size} key={c.key}>{c.title}</span>)}</div>
      <div ref={viewport} style={{height: "256px", overflowY: 'auto', width: columns.length * 180 + 20+"px"}}>
        <div style={{position: 'relative', height: virtual.getTotalSize()+"px"}}>
          {virtual.getVirtualItems().map(item => {
            const row = rows[item.index];
            const entry = data[item.index];
            if (!row || !entry) return null;
            const heading = 'label' in entry ? entry : null;
            return <div role="row" key={row.id} aria-rowindex={item.index + 2}
              style={{...line, position: 'absolute', top: item.start+"px", height:height+"px"}}>
              {columns.map((c, i) => {
                const selected = active.row === item.index && active.col === i;
                return <span role="gridcell" key={c.key} id={`${id}-${item.index}-${i}`}
                  aria-selected={selected} style={{...size, height:height+"px", outline: selected ? '2px solid currentColor' : ''}}
                  onClick={() => {
                    grid.value?.focus({preventScroll: true});
                    select({row: item.index, col: i});
                  }}>
                  {heading && i === 0 ?
                    <button tabindex={-1} aria-expanded={!collapsed.has(heading.label)}
                      style={{marginLeft: heading.depth * 14+"px"}} onClick={() => toggle(heading.label)}>
                      {collapsed.has(heading.label) ? '▸' : '▾'} {heading.label}
                    </button> : row.getValue<string>(c.key)}
                </span>;
              })}
            </div>;
          })}
        </div>
      </div>
      {page?.pinnedFooterRows.map((footer, i) => <div role="row" aria-label="Account totals" style={line} key={i}>
        {columns.map(c => <span role="gridcell" style={size} key={c.key}>{cellText(footer[c.key])}</span>)}
      </div>)}
    </div>
    <button disabled={index === 0} onClick={() => move(index - 1)}>Previous</button>
    <input type="range" aria-label="Visited windows" min={0} max={source.lastWindow} value={index}
      onInput={e => move((e.currentTarget as HTMLInputElement).valueAsNumber)}/>
    <button disabled={!page?.cursor} onClick={() => move(index + 1)}>Next</button>
    {error && <p role="alert">{error} <button onClick={() => setRetry(retry + 1)}>Retry</button></p>}
  </section>;
  };
}, {props:['columns','transport','filters','epoch']});
