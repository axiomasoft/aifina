<script setup lang="ts">
import {computed, reactive, ref, watch} from 'vue';

export interface DynamicFormField {
  readonly id: string;
  readonly component?: string;
  readonly bind?: string;
  readonly fieldKind?: string;
  readonly label?: string;
  readonly required?: boolean;
  readonly readonly?: boolean;
  readonly referenceCatalog?: string;
  readonly title?: string;
  readonly columns?: readonly {readonly key: string; readonly title: string; readonly kind?: string}[];
  readonly children?: readonly DynamicFormField[];
}

export interface DynamicFormSchema {
  readonly schemaId: string;
  readonly entityRef: string;
  readonly title: string;
  readonly root: DynamicFormField;
}

export interface LookupOption {
  readonly id: string;
  readonly code: string;
  readonly title: string;
}

export interface FieldErrorViolation {
  readonly field?: string;
  readonly message: string;
}

const props = defineProps<{
  objectKey: string;
  recordId?: string | undefined;
  schema: DynamicFormSchema;
  initialFields?: Record<string, unknown> | undefined;
  initialLines?: Record<string, unknown>[] | undefined;
  fieldErrors?: readonly FieldErrorViolation[] | undefined;
  lookupFn?: ((targetCatalog: string, query: string) => Promise<LookupOption[]>) | undefined;
  extraSlotNodes?: readonly DynamicFormField[] | undefined;
}>();

const emit = defineEmits<{
  save: [payload: {fields: Record<string, unknown>; lines: Record<string, unknown>[]}];
  post: [];
  unpost: [];
  print: [];
  derive: [];
}>();

const formValues = reactive<Record<string, unknown>>({...(props.initialFields ?? {})});
const lineRows = ref<Record<string, unknown>[]>(
  props.initialLines ? props.initialLines.map((r) => ({...r})) : [],
);
const lookupOptions = reactive<Record<string, LookupOption[]>>({});

watch(
  () => props.initialFields,
  (next) => {
    if (!next) return;
    for (const [k, v] of Object.entries(next)) {
      formValues[k] = v;
    }
  },
);

function flattenFields(node: DynamicFormField, out: DynamicFormField[] = []): DynamicFormField[] {
  if (node.bind && node.component !== 'AfTabularPart') {
    out.push(node);
  }
  for (const child of node.children ?? []) {
    flattenFields(child, out);
  }
  return out;
}

function findTabularParts(node: DynamicFormField, out: DynamicFormField[] = []): DynamicFormField[] {
  if (node.component === 'AfTabularPart') {
    out.push(node);
  }
  for (const child of node.children ?? []) {
    findTabularParts(child, out);
  }
  return out;
}

const scalarFields = computed(() => flattenFields(props.schema.root));
const tabularParts = computed(() => findTabularParts(props.schema.root));

function fieldKey(f: DynamicFormField): string {
  return (f.bind ?? f.id).replace(/^\/+/, '');
}

function errorFor(f: DynamicFormField): string | null {
  const key = fieldKey(f);
  const hit = props.fieldErrors?.find((v) => v.field === key);
  return hit ? hit.message : null;
}

async function runLookup(f: DynamicFormField, query: string): Promise<void> {
  if (!f.referenceCatalog || !props.lookupFn) return;
  const rows = await props.lookupFn(f.referenceCatalog, query);
  lookupOptions[fieldKey(f)] = rows;
}

function addLineRow(): void {
  lineRows.value = [...lineRows.value, {}];
}

function removeLineRow(idx: number): void {
  lineRows.value = lineRows.value.filter((_, i) => i !== idx);
}

function onSave(): void {
  emit('save', {fields: {...formValues}, lines: lineRows.value.map((r) => ({...r}))});
}
</script>

<template>
  <section class="af-sdk-form" :data-entity="objectKey">
    <header class="af-sdk-form__toolbar">
      <h2>{{ schema.title }}</h2>
      <div class="af-sdk-form__actions">
        <button type="button" data-action="save" @click="onSave">Save</button>
        <button type="button" data-action="post" @click="emit('post')">Post</button>
        <button type="button" data-action="unpost" @click="emit('unpost')">Unpost</button>
        <button type="button" data-action="derive" @click="emit('derive')">Derive</button>
        <button type="button" data-action="print" @click="emit('print')">Print</button>
      </div>
    </header>

    <div class="af-sdk-form__fields">
      <label
        v-for="field in scalarFields"
        :key="field.id"
        class="af-sdk-field"
        :data-field="fieldKey(field)"
      >
        <span>{{ field.label ?? fieldKey(field) }}<span v-if="field.required"> *</span></span>
        <input
          v-if="field.fieldKind === 'bool'"
          type="checkbox"
          :checked="Boolean(formValues[fieldKey(field)])"
          :disabled="Boolean(field.readonly)"
          @change="formValues[fieldKey(field)] = ($event.target as HTMLInputElement).checked"
        >
        <template v-else-if="field.referenceCatalog">
          <input
            type="text"
            :value="String(formValues[fieldKey(field)] ?? '')"
            :disabled="Boolean(field.readonly)"
            :data-lookup-catalog="field.referenceCatalog"
            @input="
              formValues[fieldKey(field)] = ($event.target as HTMLInputElement).value;
              void runLookup(field, ($event.target as HTMLInputElement).value);
            "
          >
          <ul v-if="(lookupOptions[fieldKey(field)] ?? []).length" class="af-sdk-lookup-list">
            <li
              v-for="opt in lookupOptions[fieldKey(field)]"
              :key="opt.id"
              :data-lookup-id="opt.id"
              @click="formValues[fieldKey(field)] = opt.id"
            >
              {{ opt.code }} — {{ opt.title }}
            </li>
          </ul>
        </template>
        <input
          v-else
          :type="field.fieldKind === 'date' ? 'date' : 'text'"
          :value="String(formValues[fieldKey(field)] ?? '')"
          :disabled="Boolean(field.readonly)"
          @input="formValues[fieldKey(field)] = ($event.target as HTMLInputElement).value"
        >
        <span v-if="errorFor(field)" class="af-sdk-field__error" role="alert">
          {{ errorFor(field) }}
        </span>
      </label>
    </div>

    <section
      v-if="extraSlotNodes && extraSlotNodes.length"
      class="af-sdk-extra-slot"
      data-slot="doc.common.extra_attributes"
    >
      <h3>Extra Attributes</h3>
      <div v-for="extra in extraSlotNodes" :key="extra.id" :data-extra-field="fieldKey(extra)">
        <label>
          <span>{{ extra.label ?? fieldKey(extra) }}</span>
          <input
            type="text"
            :value="String(formValues[fieldKey(extra)] ?? '')"
            @input="formValues[fieldKey(extra)] = ($event.target as HTMLInputElement).value"
          >
        </label>
      </div>
    </section>

    <section
      v-for="tp in tabularParts"
      :key="tp.id"
      class="af-sdk-tabular"
      :data-tabular="tp.id"
    >
      <div class="af-sdk-tabular__header">
        <h3>{{ tp.title ?? tp.id }}</h3>
        <button type="button" data-action="add-row" @click="addLineRow">Add Row</button>
      </div>
      <table>
        <thead>
          <tr>
            <th v-for="col in tp.columns ?? []" :key="col.key">{{ col.title }}</th>
            <th />
          </tr>
        </thead>
        <tbody>
          <tr v-for="(row, idx) in lineRows" :key="idx">
            <td v-for="col in tp.columns ?? []" :key="col.key">
              <input
                type="text"
                :value="String(row[col.key] ?? '')"
                @input="row[col.key] = ($event.target as HTMLInputElement).value"
              >
            </td>
            <td>
              <button type="button" data-action="remove-row" @click="removeLineRow(idx)">Remove</button>
            </td>
          </tr>
        </tbody>
      </table>
    </section>
  </section>
</template>
