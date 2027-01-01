<script setup lang="ts">
import { open } from '@tauri-apps/plugin-dialog'
import { computed, onMounted, ref, watch } from 'vue'
import { useNotify } from '../composables/useNotify'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { errorText, t } from '../i18n'
import { formatGb } from '../lib/format'
import LanguageSwitch from './LanguageSwitch.vue'
import ProviderPanel from './ProviderPanel.vue'
import TechnicalDetail from './TechnicalDetail.vue'

const { modelSize, progress, downloading, downloadError, download, pause, useExisting } = useSidecarStatus()
const { notify } = useNotify()

const percent = computed(() => (progress.value ? (progress.value.done / progress.value.total) * 100 : 0))
const headline = computed(() => (downloading.value ? t.setup[progress.value?.phase ?? 'downloading'] : t.setup.paused))

// Ước lượng theo tốc độ trung bình kể từ lúc bắt đầu (hoặc tải tiếp).
const start = ref<{ at: number; done: number } | null>(null)
watch(progress, (value) => {
  if (value?.phase !== 'downloading') start.value = null
  else start.value ??= { at: Date.now(), done: value.done }
})
const minutesLeft = computed(() => {
  if (!start.value || !progress.value) return null
  const seconds = (Date.now() - start.value.at) / 1000
  const speed = (progress.value.done - start.value.done) / seconds
  if (seconds < 5 || speed <= 0) return null
  return Math.ceil((progress.value.total - progress.value.done) / speed / 60)
})

async function begin() {
  start.value = null
  if (await download()) void notify('success', t.appName, t.notify.modelReady)
}

async function chooseExisting() {
  const path = await open({ title: t.setup.chooseTitle, filters: [{ name: 'GGUF', extensions: ['gguf'] }] })
  if (path) await useExisting(path)
}

/** Máy yếu hoặc không muốn tải 5 GB thì dùng model qua API. */
const choosingProvider = ref(false)

onMounted(begin)
</script>

<template>
  <main class="mx-auto flex min-h-full max-w-xl flex-col justify-center gap-6 p-8">
    <!-- Chưa vào được Cài đặt khi model còn đang tải, nên cho đổi ngôn ngữ ngay ở đây. -->
    <LanguageSwitch class="self-end" />
    <div class="space-y-3">
      <h1 class="text-2xl font-semibold text-balance">{{ t.setup.title }}</h1>
      <p class="leading-relaxed text-muted">{{ t.setup.intro(formatGb(modelSize)) }}</p>
    </div>

    <div class="space-y-2">
      <div
        class="h-2.5 overflow-hidden rounded-full bg-sunken"
        role="progressbar"
        :aria-label="headline"
        :aria-valuenow="Math.floor(percent)"
        aria-valuemin="0"
        aria-valuemax="100"
      >
        <div class="h-full rounded-full bg-brand transition-[width]" :style="{ width: `${percent}%` }" />
      </div>
      <div class="flex justify-between gap-4 text-sm text-muted tabular-nums">
        <span v-if="!downloadError">{{ headline }}</span>
        <span v-if="progress" class="ml-auto text-right">
          {{ t.setup.progress(formatGb(progress.done), formatGb(progress.total)) }}
          <template v-if="downloading && minutesLeft"> · {{ t.setup.remaining(minutesLeft) }}</template>
        </span>
      </div>
    </div>

    <div v-if="downloadError" class="space-y-2" role="alert">
      <p class="text-danger">{{ errorText(downloadError) }}</p>
      <TechnicalDetail v-if="downloadError.detail" :label="t.technical" :text="downloadError.detail" />
    </div>

    <div class="flex flex-wrap gap-2">
      <button
        v-if="downloading"
        class="rounded-lg border border-line bg-surface px-4 py-2 hover:bg-sunken"
        @click="pause()"
      >
        {{ t.setup.pause }}
      </button>
      <button v-else class="rounded-lg bg-brand px-4 py-2 font-medium text-brand-ink hover:opacity-90" @click="begin">
        {{ downloadError ? t.setup.retry : t.setup.resume }}
      </button>
      <button class="rounded-lg px-4 py-2 text-muted hover:bg-sunken hover:text-ink" @click="chooseExisting">
        {{ t.setup.chooseFile }}
      </button>
      <button
        class="rounded-lg px-4 py-2 text-muted hover:bg-sunken hover:text-ink"
        :aria-expanded="choosingProvider"
        @click="choosingProvider = !choosingProvider"
      >
        {{ t.provider.setup }}
      </button>
    </div>
    <ProviderPanel v-if="choosingProvider" />
  </main>
</template>
