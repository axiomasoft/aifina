<script setup lang="ts">
export interface ReportRowData {
  readonly cells: Record<string, unknown>;
  readonly drilldownUri?: string | undefined;
}

defineProps<{
  reportKey: string;
  title: string;
  columns: readonly string[];
  rows: readonly ReportRowData[];
  totals?: Record<string, unknown> | undefined;
}>();

const emit = defineEmits<{
  drilldown: [uri: string];
  exportFormat: [format: 'xlsx' | 'pdf_a2u'];
}>();
</script>

<template>
  <section class="af-sdk-report" :data-report="reportKey">
    <header>
      <h2>{{ title }}</h2>
      <div>
        <button type="button" data-export="xlsx" @click="emit('exportFormat', 'xlsx')">XLSX</button>
        <button type="button" data-export="pdf_a2u" @click="emit('exportFormat', 'pdf_a2u')">PDF/A</button>
      </div>
    </header>
    <table>
      <thead>
        <tr>
          <th v-for="col in columns" :key="col">{{ col }}</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="(row, idx) in rows" :key="idx">
          <td v-for="col in columns" :key="col">
            <a
              v-if="row.drilldownUri && col === columns[0]"
              href="#"
              :data-drilldown="row.drilldownUri"
              @click.prevent="emit('drilldown', row.drilldownUri)"
            >
              {{ String(row.cells[col] ?? '') }}
            </a>
            <span v-else>{{ String(row.cells[col] ?? '') }}</span>
          </td>
        </tr>
      </tbody>
      <tfoot v-if="totals && Object.keys(totals).length">
        <tr>
          <td v-for="col in columns" :key="col">{{ String(totals[col] ?? '') }}</td>
        </tr>
      </tfoot>
    </table>
  </section>
</template>
