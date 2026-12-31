<script setup lang="ts">
import type { TablePreview } from '../lib/api'
import { formatCell } from '../lib/format'

const props = defineProps<{ table: TablePreview }>()
const isNumber = (value: unknown) => typeof value === 'number'
/** Ô đầu có thể trống nên phải xét cả cột. */
const isNumeric = (c: number) => props.table.rows.some((row) => isNumber(row[c]))
</script>

<template>
  <div class="max-h-80 overflow-auto rounded-lg border border-line" tabindex="0">
    <table class="w-full border-collapse text-sm select-text">
      <thead>
        <tr>
          <th
            v-for="(column, c) in table.columns"
            :key="c"
            class="sticky top-0 bg-brand-soft px-3 py-2 font-semibold whitespace-nowrap"
            :class="isNumeric(c) ? 'text-right' : 'text-left'"
          >
            {{ column.name }}
          </th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="(row, r) in table.rows" :key="r" class="border-t border-line">
          <td
            v-for="(value, c) in row"
            :key="c"
            class="max-w-80 truncate px-3 py-1.5"
            :class="isNumber(value) ? 'text-right tabular-nums' : 'text-left'"
            :title="typeof value === 'string' ? value : undefined"
          >
            {{ formatCell(value, table.columns[c]!.format) }}
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>
