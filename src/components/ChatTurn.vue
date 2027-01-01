<script setup lang="ts">
import { useChat } from '../composables/useChat'
import type { Turn } from '../composables/useChats'
import { useFileContext } from '../composables/useFileContext'
import { useToast } from '../composables/useToast'
import { errorText, t } from '../i18n'
import { api, toAppError } from '../lib/api'
import { formatCount } from '../lib/format'
import Icon from './Icon.vue'
import ProgressSteps from './ProgressSteps.vue'
import ResultTable from './ResultTable.vue'
import TechnicalDetail from './TechnicalDetail.vue'

defineProps<{ turn: Turn }>()
const { show } = useToast()
const { busy, choose, exportFile } = useChat()
const { fileOf } = useFileContext()

const sources = [
  { source: 'original', label: t.picker.original },
  { source: 'latest', label: t.picker.latest },
] as const

async function run(action: (path: string) => Promise<void>, path: string) {
  try {
    await action(path)
  } catch (error) {
    show('error', errorText(toAppError(error)))
  }
}
</script>

<template>
  <article class="scroll-mt-6 space-y-4">
    <div class="ml-auto w-fit max-w-[85%]">
      <p class="rounded-2xl rounded-br-md bg-brand-soft px-4 py-2.5 break-words whitespace-pre-wrap select-text">
        {{ turn.question }}
      </p>
      <p v-if="turn.file" class="mt-1 truncate text-right text-xs text-muted" :title="turn.file.path">
        {{ t.result.onFile(turn.file.name) }}
      </p>
    </div>

    <div v-if="turn.status === 'choosing'" class="space-y-3">
      <p>{{ t.picker.title }}</p>
      <div class="flex flex-wrap gap-2">
        <button
          v-for="option in sources"
          :key="option.source"
          class="flex max-w-full min-w-0 flex-1 basis-64 items-center gap-3 rounded-xl border border-line bg-surface p-3 text-left hover:border-brand hover:bg-brand-soft disabled:opacity-50"
          :disabled="busy"
          @click="choose(turn, option.source)"
        >
          <Icon name="sheet" class="size-5 text-brand" />
          <span class="min-w-0">
            <span class="block font-medium">{{ option.label }}</span>
            <span class="block truncate text-sm text-muted">{{ fileOf(option.source)?.name }}</span>
          </span>
        </button>
      </div>
      <p class="text-sm text-muted">{{ t.picker.pinTip }}</p>
    </div>

    <ProgressSteps v-else-if="turn.status === 'running'" :step="turn.step" :analyzing="turn.analyzing" />

    <p v-else-if="turn.status === 'cancelled'" class="text-muted">{{ t.result.cancelled }}</p>

    <p v-else-if="turn.status === 'interrupted'" class="text-muted">{{ t.result.interrupted }}</p>

    <div v-else-if="turn.error" class="space-y-2">
      <p class="flex gap-2.5 select-text" :class="{ 'text-danger': turn.error.code !== 'cannot_answer' }">
        <Icon v-if="turn.error.code !== 'cannot_answer'" name="alert" class="mt-1" />{{ errorText(turn.error) }}
      </p>
      <TechnicalDetail v-if="turn.error.detail" :label="t.technical" :text="turn.error.detail" />
    </div>

    <div v-else-if="turn.result" class="space-y-3">
      <template v-if="turn.result.analyzedSheet">
        <h2 class="font-semibold">{{ t.result.analyzed(turn.result.analyzedSheet) }}</h2>
        <ul class="list-disc space-y-1.5 pl-5 leading-relaxed select-text">
          <li v-for="comment in turn.result.comments" :key="comment">{{ comment }}</li>
        </ul>
        <p class="text-sm text-muted">{{ t.result.aiNote }}</p>
      </template>
      <p v-else-if="!turn.result.tables[0]?.rowCount">{{ t.result.empty }}</p>
      <template v-else-if="turn.result.comments.length">
        <div class="space-y-1.5 leading-relaxed select-text">
          <p v-for="line in turn.result.comments" :key="line">{{ line }}</p>
        </div>
        <p class="text-sm text-muted">{{ t.result.answerNote }}</p>
      </template>
      <p v-else>{{ t.result.done(formatCount(turn.result.tables[0].rowCount)) }}</p>
      <p v-if="!turn.result.analyzedSheet && turn.result.sourceSheets?.length" class="text-sm text-muted">
        {{ t.result.sources(turn.result.sourceSheets) }}
      </p>
      <p v-if="turn.result.trimmedSheets.length" class="text-sm text-muted">
        {{ t.result.trimmed(turn.result.trimmedSheets) }}
      </p>

      <section v-for="(table, index) in turn.result.tables" :key="index" class="space-y-2">
        <h3 v-if="table.title" class="pt-1 text-sm font-semibold">{{ table.title }}</h3>
        <ResultTable v-if="table.rowCount > 0" :table="table" />
        <p v-if="table.rows.length < table.rowCount" class="text-sm text-muted">
          {{
            (turn.result.file ? t.result.preview : t.result.previewNoFile)(
              formatCount(table.rows.length),
              formatCount(table.rowCount),
            )
          }}
        </p>
      </section>

      <div
        v-if="turn.result.file"
        class="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-surface p-2 pl-3"
      >
        <Icon name="sheet" class="text-brand" />
        <span class="min-w-40 flex-1 truncate font-medium select-text" :title="turn.result.file.path">
          {{ turn.result.file.name }}
        </span>
        <button
          class="flex items-center gap-1.5 rounded-lg bg-brand px-3 py-1.5 text-sm font-medium text-brand-ink hover:opacity-90"
          @click="run(api.openFile, turn.result.file.path)"
        >
          <Icon name="open" />{{ t.result.open }}
        </button>
        <button
          class="flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-sm hover:bg-sunken"
          @click="run(api.revealFile, turn.result.file.path)"
        >
          <Icon name="folder" />{{ t.result.reveal }}
        </button>
      </div>

      <button
        v-else-if="turn.file && turn.result.tables.some((table) => table.rowCount > 0)"
        class="flex items-center gap-1.5 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-sunken disabled:opacity-50"
        :disabled="busy || turn.exporting"
        @click="exportFile(turn)"
      >
        <Icon name="sheet" class="text-brand" />{{ turn.exporting ? t.result.exporting : t.result.exportFile }}
      </button>

      <TechnicalDetail
        :label="t.result.showSql"
        :text="turn.result.repaired ? `-- ${t.result.repaired}\n${turn.result.sql}` : turn.result.sql"
      />
    </div>
  </article>
</template>
