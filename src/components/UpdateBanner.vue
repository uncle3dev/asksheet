<script setup lang="ts">
import { computed, ref } from 'vue'
import { useChat } from '../composables/useChat'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { useUpdate } from '../composables/useUpdate'
import { t } from '../i18n'
import TechnicalDetail from './TechnicalDetail.vue'

const { available, visible, state, working, percent, problem, install, later } = useUpdate()
const { busy } = useChat()
const { downloading } = useSidecarStatus()
const open = ref(false)
const blocked = computed(() => busy.value || downloading.value)

/** Mỗi thay đổi là một dòng "- tiêu đề (mã commit)". */
const changes = computed(() =>
  (available.value?.notes ?? '')
    .split('\n')
    .filter((line) => line.startsWith('- '))
    .map((line) => line.slice(2).replace(/ \([0-9a-f]{7,}\)$/, '')),
)
</script>

<template>
  <section v-if="visible && available" class="border-b border-line bg-brand-soft px-4 py-2 text-sm" role="status">
    <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
      <p class="min-w-40 flex-1 font-medium">
        <template v-if="state === 'installing'">{{ t.update.installing }}</template>
        <template v-else-if="state === 'downloading'">{{ t.update.downloading(`${percent}%`) }}</template>
        <template v-else>{{ t.update.available(available.version) }}</template>
      </p>
      <template v-if="!working">
        <button
          v-if="changes.length"
          class="rounded-lg px-2 py-1 hover:bg-surface"
          :aria-expanded="open"
          @click="open = !open"
        >
          {{ t.update.whatsNew }}
        </button>
        <button class="rounded-lg px-2 py-1 hover:bg-surface" @click="later">{{ t.update.later }}</button>
        <button
          class="rounded-lg bg-brand px-3 py-1 font-medium text-brand-ink hover:opacity-90 disabled:opacity-50"
          :disabled="blocked || state === 'checking'"
          :title="blocked ? t.update.waiting : undefined"
          @click="install"
        >
          {{ t.update.install }}
        </button>
      </template>
    </div>
    <TechnicalDetail v-if="problem" class="mt-1" :label="t.technical" :text="problem" />
    <div v-if="working" class="mt-2 h-1 overflow-hidden rounded-full bg-line">
      <div class="h-full bg-brand transition-[width]" :style="{ width: `${percent}%` }" />
    </div>
    <ul v-else-if="open" class="mt-1 max-h-40 list-disc space-y-1 overflow-y-auto pl-5 select-text">
      <li v-for="change in changes" :key="change">{{ change }}</li>
    </ul>
  </section>
</template>
