<script setup lang="ts">
import {computed, ref, shallowRef} from 'vue';
import {useTable} from '@tanstack/vue-table';
import {useVirtualizer} from '@tanstack/vue-virtual';

export interface SdkListColumn {
  readonly key: string;
  readonly title: string;
}

export interface SdkListRow {
  readonly id: string;
  readonly code: string;
  readonly title: string;
  readonly parentId?: string | null;
  readonly fields?: Record<string, unknown>;
}

interface DisplayListItem {
  readonly row: SdkListRow;
  readonly depth: number;
}

const props = defineProps<{
  objectKey: string;
  title: string;
  columns: readonly SdkListColumn[];
  rows: readonly SdkListRow[];
  treeMode?: boolean | undefined;
  sortField?: string | undefined;
  sortDir?: 'asc' | 'desc' | undefined;
  nextCursor?: string | null | undefined;
}>();

const emit = defineEmits<{
  select: [id: string];
  search: [query: string];
  sort: [field: string, dir: 'asc' | 'desc'];
  loadMore: [cursor: string];
}>();

const searchQuery = ref('');
const collapsedIds = ref<Set<string>>(new Set());
const viewport = shallowRef<HTMLElement | null>(null);

function toggleNode(id: string): void {
  const next = new Set(collapsedIds.value);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  collapsedIds.value = next;
}

const filteredRows = computed<DisplayListItem[]>(() => {
  const q = searchQuery.value.trim().toLowerCase();
  const base = q
    ? props.rows.filter(
        (r) => r.code.toLowerCase().includes(q) || r.title.toLowerCase().includes(q),
      )
    : props.rows;
  if (!props.treeMode) return base.map((row) => ({row, depth: 0}));
  return base
    .filter((r) => !r.parentId || !collapsedIds.value.has(r.parentId))
    .map((row) => ({row, depth: row.parentId ? 1 : 0}));
});

const virtualizer = useVirtualizer<HTMLElement, HTMLElement>(
  computed(() => ({
    count: filteredRows.value.length,
    estimateSize: () => 36,
    getScrollElement: () => viewport.value,
    initialRect: {width: 720, height: 360},
    overscan: 4,
  })),
);

const virtualItems = computed(() => virtualizer.value.getVirtualItems());
const visibleItems = computed<DisplayListItem[]>(() => {
  const items = virtualItems.value;
  if (items.length === 0) return filteredRows.value;
  return items
    .map((v) => filteredRows.value[v.index])
    .filter((item): item is DisplayListItem => item !== undefined);
});

const tableColumns = computed(() => [
  {id: 'code', accessorFn: (item: DisplayListItem) => item.row.code},
  {id: 'title', accessorFn: (item: DisplayListItem) => item.row.title},
  ...props.columns.map((c) => ({
    id: c.key,
    accessorFn: (item: DisplayListItem) => item.row.fields?.[c.key] ?? '',
  })),
]);

const table = useTable<Record<string, never>, DisplayListItem>({
  features: {},
  data: visibleItems,
  columns: tableColumns.value,
  getRowId: (item) => item.row.id,
});

const displayedRows = computed(() => table.getRowsInDisplayOrder());

function onSearchInput(val: string): void {
  searchQuery.value = val;
  emit('search', val);
}

function onSortClick(field: string): void {
  const nextDir: 'asc' | 'desc' =
    props.sortField === field && props.sortDir === 'asc' ? 'desc' : 'asc';
  emit('sort', field, nextDir);
}

function onLoadMore(): void {
  if (props.nextCursor) {
    emit('loadMore', props.nextCursor);
  }
}
</script>

<template>
  <section class="af-sdk-list" :data-entity="objectKey" :data-tree="String(Boolean(treeMode))">
    <header>
      <h2>{{ title }}</h2>
      <input
        type="search"
        data-role="list-search"
        :value="searchQuery"
        placeholder="Search..."
        @input="onSearchInput(($event.target as HTMLInputElement).value)"
      >
    </header>
    <div ref="viewport" class="af-sdk-list__viewport" style="max-height: 480px; overflow: auto">
      <table>
        <thead>
          <tr>
            <th>
              <button
                type="button"
                data-sort-col="code"
                @click="onSortClick('code')"
              >
                Code
              </button>
            </th>
            <th>
              <button
                type="button"
                data-sort-col="title"
                @click="onSortClick('title')"
              >
                Title
              </button>
            </th>
            <th v-for="col in columns" :key="col.key">
              <button
                type="button"
                :data-sort-col="col.key"
                @click="onSortClick(col.key)"
              >
                {{ col.title }}
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="trow in displayedRows"
            :key="trow.id"
            :data-row-id="trow.original.row.id"
            :data-depth="trow.original.depth"
            @click="emit('select', trow.original.row.id)"
          >
            <td>
              <button
                v-if="treeMode && !trow.original.row.parentId"
                type="button"
                data-role="tree-toggle"
                @click.stop="toggleNode(trow.original.row.id)"
              >
                {{ collapsedIds.has(trow.original.row.id) ? '+' : '-' }}
              </button>
              {{ trow.original.row.code }}
            </td>
            <td>{{ trow.original.row.title }}</td>
            <td v-for="col in columns" :key="col.key">
              {{ String(trow.original.row.fields?.[col.key] ?? '') }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <footer v-if="nextCursor">
      <button type="button" data-role="load-more" @click="onLoadMore">
        Load more
      </button>
    </footer>
  </section>
</template>
