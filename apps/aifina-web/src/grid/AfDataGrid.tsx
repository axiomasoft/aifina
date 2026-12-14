import {useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent} from 'react';
import {cellSelectionFeature, cellSpanningFeature, useTable} from '@tanstack/react-table';
import {useVirtualizer} from '@tanstack/react-virtual';
import {HttpProblem} from '../transport/http';
import {cellText, GridWindowError, GridWindows, type GridRow, type Filters, type FormTransport, type WindowPage} from './gridTransport';

export type GridColumn = {key: string; title: string};
type Props = {columns: readonly GridColumn[]; transport: FormTransport; filters: Filters; epoch: number};
const features = {cellSelectionFeature, cellSpanningFeature};
type Heading = {label: string; depth: number};
type Entry = GridRow | Heading;

// Outline the server's ordered ISO date labels within this window. No local subtotals.
function outline(rows: GridRow[], collapsed: Set<string>): Entry[] {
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

function WindowGrid({columns, transport, filters, epoch}: Props) {
  const source = useMemo(() => new GridWindows(transport, filters, epoch), [transport, filters, epoch]);
  const [index, setIndex] = useState(0);
  const [page, setPage] = useState<WindowPage>();
  const [error, setError] = useState('');
  const [retry, setRetry] = useState(0);
  const [height, setHeight] = useState(44);
  const [pivot, setPivot] = useState(false);
  const [collapsed, setCollapsed] = useState(new Set<string>());
  const [active, select] = useState({row: 0, col: 0});
  const grid = useRef<HTMLDivElement>(null);
  const viewport = useRef<HTMLDivElement>(null);
  const id = useId();

  useEffect(() => {
    const controller = new AbortController();
    setError('');
    setPage(undefined);
    void source.page(index, controller.signal).then(result => {
      if (!controller.signal.aborted) setPage(result);
    }).catch((e: unknown) => {
      if (controller.signal.aborted) return;
      setError(e instanceof HttpProblem || e instanceof GridWindowError ? e.message : 'Unable to load grid');
    });
    return () => controller.abort();
  }, [source, index, retry]);

  const data = useMemo(() => {
    const rows = page?.rows ?? [];
    return pivot ? outline(rows, collapsed) : rows;
  }, [page, pivot, collapsed]);
  const table = useTable<typeof features, Entry>({features, data,
    columns: columns.map((c, i) => ({id: c.key, accessorFn: row =>
      'label' in row ? (i === 0 ? row.label : '') : cellText(row.cells[c.key])})),
    getRowId: row => 'label' in row ? row.label : row.key.ulid});
  const rows = table.getRowsInDisplayOrder();
  const virtual = useVirtualizer({count: rows.length, getScrollElement: () => viewport.current,
    estimateSize: () => height, initialRect: {width: 720, height: 256}, overscan: 4});
  useLayoutEffect(() => { virtual.measure(); }, [height, virtual]);
  useLayoutEffect(() => {
    const view = viewport.current;
    if (!view) return;
    const top = active.row * height;
    if (top < view.scrollTop) view.scrollTop = top;
    else if (top + height > view.scrollTop + 256) view.scrollTop = top + height - 256;
    const cell = document.getElementById(`${id}-${active.row}-${active.col}`);
    if (grid.current === document.activeElement) cell?.scrollIntoView?.({block: 'nearest', inline: 'nearest'});
  }, [active, height, id, page]);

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
  function navigate(e: KeyboardEvent<HTMLDivElement>) {
    if (e.nativeEvent.isComposing || !rows.length || !columns.length) return;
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

  const size = {display: 'inline-block', width: 180, boxSizing: 'border-box'} as const;
  const line = {width: columns.length * 180, whiteSpace: 'nowrap'} as const;
  return <section aria-label="Account entries">
    <button aria-pressed={height === 28} onClick={() => setHeight(height === 44 ? 28 : 44)}>Compact</button>
    <button aria-pressed={pivot} onClick={() => {
      setPivot(!pivot); select({row: 0, col: 0});
    }}>Date pivot</button>
    <div role="grid" ref={grid} tabIndex={0} aria-rowcount={rows.length + 1 + (page?.pinnedFooterRows.length ?? 0)}
      aria-activedescendant={rows.length ? `${id}-${active.row}-${active.col}` : undefined}
      onKeyDown={navigate} style={{overflowX: 'auto'}}>
      <div role="row" style={line}>{columns.map(c =>
        <span role="columnheader" style={size} key={c.key}>{c.title}</span>)}</div>
      <div ref={viewport} style={{height: 256, overflowY: 'auto', width: line.width + 20}}>
        <div style={{position: 'relative', height: virtual.getTotalSize()}}>
          {virtual.getVirtualItems().map(item => {
            const row = rows[item.index];
            const entry = data[item.index];
            if (!row || !entry) return null;
            const heading = 'label' in entry ? entry : null;
            return <div role="row" key={row.id} aria-rowindex={item.index + 2}
              style={{...line, position: 'absolute', top: item.start, height}}>
              {columns.map((c, i) => {
                const selected = active.row === item.index && active.col === i;
                return <span role="gridcell" key={c.key} id={`${id}-${item.index}-${i}`}
                  aria-selected={selected} style={{...size, height, outline: selected ? '2px solid currentColor' : ''}}
                  onClick={() => {
                    grid.current?.focus({preventScroll: true});
                    select({row: item.index, col: i});
                  }}>
                  {heading && i === 0 ?
                    <button tabIndex={-1} aria-expanded={!collapsed.has(heading.label)}
                      style={{marginLeft: heading.depth * 14}} onClick={() => toggle(heading.label)}>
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
      onChange={e => move(e.currentTarget.valueAsNumber)}/>
    <button disabled={!page?.cursor} onClick={() => move(index + 1)}>Next</button>
    {error && <p role="alert">{error} <button onClick={() => setRetry(retry + 1)}>Retry</button></p>}
  </section>;
}
