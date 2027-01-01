<script setup lang="ts">
import { computed } from 'vue'
import { useFileContext } from '../composables/useFileContext'
import { t } from '../i18n'
import { formatCount } from '../lib/format'
import Icon from './Icon.vue'

defineEmits<{ change: [] }>()
const { file, importing } = useFileContext()

const summary = computed(() => {
  const sheets = file.value?.sheets ?? []
  // File kết quả không kèm danh sách Sheet, nên chỉ hiện đường dẫn.
  if (sheets.length === 0) return ''
  const rows = sheets.reduce((sum, sheet) => sum + sheet.rowCount, 0)
  return `\n${t.file.summary(sheets.length, formatCount(rows))}`
})
</script>

<template>
  <div v-if="file || importing" class="flex px-3 pt-3 text-sm">
    <span v-if="importing" class="flex items-center gap-2 py-1.5 text-muted" role="status">
      <span class="size-3.5 animate-spin rounded-full border-2 border-line border-t-brand" />
      {{ t.file.reading }}
    </span>
    <button
      v-else-if="file"
      class="flex max-w-full min-w-0 items-center gap-2 rounded-lg border border-brand bg-brand-soft px-2.5 py-1.5 hover:opacity-80"
      :title="`${t.file.change}\n${file.path}${summary}`"
      :aria-label="`${file.name}. ${t.file.change}`"
      @click="$emit('change')"
    >
      <Icon name="sheet" class="text-brand" />
      <span class="max-w-80 truncate font-medium">{{ file.name }}</span>
      <Icon name="swap" class="text-muted" />
    </button>
  </div>
</template>
