<script setup lang="ts">
import { computed } from 'vue'
import type { Source } from '../composables/useChats'
import { useFileContext } from '../composables/useFileContext'
import { t } from '../i18n'
import { formatCount } from '../lib/format'
import type { FileInfo } from '../lib/api'
import Icon from './Icon.vue'

const { original, latest, pinned, importing, togglePin, fileOf } = useFileContext()

const labels = computed<Record<Source, string>>(() => ({ original: t.file.original, latest: t.file.latest }))
const summary = (file: FileInfo) => {
  const rows = file.sheets.reduce((sum, sheet) => sum + sheet.rowCount, 0)
  return `${file.path}\n${t.file.summary(file.sheets.length, formatCount(rows))}`
}
</script>

<template>
  <div v-if="original || importing" class="flex flex-wrap gap-2 px-3 pt-3 text-sm">
    <span v-if="importing" class="flex items-center gap-2 py-1.5 text-muted" role="status">
      <span class="size-3.5 animate-spin rounded-full border-2 border-line border-t-brand" />
      {{ t.file.reading }}
    </span>
    <template v-for="source in ['original', 'latest'] as const" v-else :key="source">
      <component
        :is="latest ? 'button' : 'span'"
        v-if="fileOf(source)"
        class="flex max-w-full items-center gap-2 rounded-lg border px-2.5 py-1.5"
        :class="pinned === source || !latest ? 'border-brand bg-brand-soft' : 'border-line hover:bg-sunken'"
        :aria-pressed="latest ? pinned === source : undefined"
        :title="latest ? `${pinned === source ? t.file.unpin : t.file.pin}\n${summary(fileOf(source)!)}` : summary(fileOf(source)!)"
        @click="latest && togglePin(source)"
      >
        <Icon :name="pinned === source ? 'pin' : 'sheet'" class="text-brand" />
        <span class="shrink-0 text-muted">{{ labels[source] }}</span>
        <span class="max-w-56 truncate font-medium">{{ fileOf(source)!.name }}</span>
      </component>
    </template>
  </div>
</template>
