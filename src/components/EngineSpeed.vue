<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useChat } from '../composables/useChat'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { errorText, t } from '../i18n'
import { api, toAppError, type EngineReport } from '../lib/api'
import TechnicalDetail from './TechnicalDetail.vue'

const { engine } = useSidecarStatus()
const { busy } = useChat()

const report = ref<EngineReport | null>(null)
const measuring = ref(false)
/** Hiện ngay dưới nút, vì hộp thoại che mất thông báo ở góc cửa sổ. */
const note = ref('')
const device = computed(() => report.value?.device ?? null)

async function refresh() {
  report.value = await api.engineReport()
}

async function measure() {
  measuring.value = true
  note.value = ''
  try {
    await api.measureSpeed()
    await refresh()
  } catch (error) {
    note.value = errorText(toAppError(error))
  } finally {
    measuring.value = false
  }
}

async function copy() {
  try {
    await navigator.clipboard.writeText(report.value?.text ?? '')
    note.value = t.engine.copied
  } catch {
    note.value = t.engine.copyFailed
  }
}

onMounted(refresh)
watch(engine, refresh)
</script>

<template>
  <div v-if="report" class="mt-5">
    <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 text-sm">
      <dt class="text-muted">{{ t.engine.runsOn }}</dt>
      <dd class="min-w-0 break-words select-text">
        {{ device ? (device.gpu ? t.engine.gpu(device.gpu) : t.engine.cpu) : t.engine[engine.state] }}
      </dd>
      <template v-if="report.speed">
        <dt class="text-muted">{{ t.engine.speed }}</dt>
        <dd class="select-text">{{ t.engine.speedValue(Math.round(report.speed.read), Math.round(report.speed.write)) }}</dd>
      </template>
    </dl>
    <p v-if="device?.gpu_problem" class="mt-2 text-sm text-muted">{{ t.engine.gpuProblem }}</p>
    <div class="mt-3 flex flex-wrap gap-2 text-sm">
      <button
        class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
        :disabled="busy || measuring || engine.state !== 'ready'"
        @click="measure"
      >
        {{ measuring ? t.engine.measuring : t.engine.measure }}
      </button>
      <button
        class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
        :disabled="measuring"
        @click="copy"
      >
        {{ t.engine.copy }}
      </button>
    </div>
    <p class="mt-2 text-sm text-muted empty:hidden" role="status">{{ note }}</p>
    <TechnicalDetail class="mt-3" :label="t.engine.report" :text="report.text" />
  </div>
</template>
