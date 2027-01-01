<script setup lang="ts">
import { getVersion } from '@tauri-apps/api/app'
import { open as openDialog } from '@tauri-apps/plugin-dialog'
import { computed, ref, useTemplateRef } from 'vue'
import { FONT, useAppearance, ZOOM } from '../composables/useAppearance'
import { useChat } from '../composables/useChat'
import { useProvider } from '../composables/useProvider'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { useThinking } from '../composables/useThinking'
import { useToast } from '../composables/useToast'
import { useUpdate } from '../composables/useUpdate'
import { errorText, t } from '../i18n'
import { api, toAppError, type ModelStatus } from '../lib/api'
import { formatGb } from '../lib/format'
import EngineSpeed from './EngineSpeed.vue'
import Icon from './Icon.vue'
import LanguageSwitch from './LanguageSwitch.vue'
import ProviderPanel from './ProviderPanel.vue'

const { appearance, set } = useAppearance()
const dialog = useTemplateRef('dialog')

const model = ref<ModelStatus['current']>(null)
const modelRows = computed(() =>
  model.value
    ? [
        { label: t.settings.modelName, value: model.value.name },
        { label: t.settings.modelSize, value: formatGb(model.value.size) },
        { label: t.settings.modelSource, value: model.value.source ?? t.settings.modelLocal },
        { label: t.settings.modelPath, value: model.value.path },
      ]
    : [],
)

const rows = computed(() => [
  { key: 'zoom', label: t.settings.zoom, hint: t.settings.zoomHint, range: ZOOM },
  { key: 'font', label: t.settings.font, hint: t.settings.fontHint, range: FONT },
] as const)

function reset() {
  for (const row of rows.value) set(row.key, row.range.default)
}

const { thinking } = useThinking()
const { busy } = useChat()
const { restart } = useSidecarStatus()
const { show } = useToast()
const { state: updateState, visible: updateVisible, check: checkUpdate } = useUpdate()
const { remote } = useProvider()
/** Đang xem phần AI trên máy hay model qua API; chỉ chuyển thật khi bấm nút trong phần đó. */
const place = ref<'local' | 'remote'>('local')
const version = ref('')
/** Mỗi lần mở hộp thoại thì đọc lại tình trạng AI. */
const opened = ref(0)

/** Có bản mới thì thanh thông báo hiện ở đầu cửa sổ, nên đóng hộp thoại cho thấy. */
async function lookForUpdate() {
  await checkUpdate(true)
  if (updateVisible.value) dialog.value?.close()
}

async function refreshModel() {
  model.value = (await api.modelStatus()).current
}

/** Đổi model rồi nạp lại AI. */
async function switchModel(change: () => Promise<void>) {
  try {
    await change()
    await refreshModel()
    await restart()
  } catch (error) {
    show('error', errorText(toAppError(error)))
  }
}

async function chooseModel() {
  const path = await openDialog({ title: t.setup.chooseTitle, filters: [{ name: 'GGUF', extensions: ['gguf'] }] })
  if (path) await switchModel(() => api.chooseModel(path))
}

async function open() {
  dialog.value?.showModal()
  opened.value++
  place.value = remote.value ? 'remote' : 'local'
  version.value = await getVersion()
  await refreshModel()
}

defineExpose({ open })
</script>

<template>
  <dialog
    ref="dialog"
    class="m-auto max-h-[calc(100vh-2rem)] overflow-y-auto w-[min(28rem,calc(100vw-2rem))] rounded-2xl border border-line bg-surface p-5 text-ink shadow-xl backdrop:bg-black/40"
    aria-labelledby="settings-title"
    @click.self="dialog?.close()"
  >
    <div class="flex items-center justify-between">
      <h2 id="settings-title" class="text-lg font-semibold">{{ t.settings.title }}</h2>
      <button
        class="grid size-8 place-items-center rounded-lg text-muted hover:bg-sunken hover:text-ink"
        :aria-label="t.close"
        @click="dialog?.close()"
      >
        <Icon name="close" />
      </button>
    </div>
    <div class="mt-5 flex items-center justify-between gap-4">
      <p class="font-medium">{{ t.settings.language }}</p>
      <LanguageSwitch />
    </div>
    <div v-for="row in rows" :key="row.key" class="mt-5 flex items-center justify-between gap-4">
      <div class="min-w-0">
        <p class="font-medium">{{ row.label }}</p>
        <p class="text-sm text-muted">{{ row.hint }}</p>
      </div>
      <div class="flex shrink-0 items-center rounded-lg border border-line">
        <button
          class="grid size-9 place-items-center rounded-l-lg hover:bg-sunken disabled:opacity-40"
          :disabled="appearance[row.key] <= row.range.min"
          :aria-label="t.settings.decrease(row.label)"
          @click="set(row.key, appearance[row.key] - row.range.step)"
        >
          <Icon name="minus" />
        </button>
        <span class="w-14 text-center text-sm tabular-nums" aria-live="polite">{{ appearance[row.key] }}%</span>
        <button
          class="grid size-9 place-items-center rounded-r-lg hover:bg-sunken disabled:opacity-40"
          :disabled="appearance[row.key] >= row.range.max"
          :aria-label="t.settings.increase(row.label)"
          @click="set(row.key, appearance[row.key] + row.range.step)"
        >
          <Icon name="plus" />
        </button>
      </div>
    </div>
    <button class="mt-6 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-sunken" @click="reset">
      {{ t.settings.reset }}
    </button>
    <section class="mt-6 border-t border-line pt-5">
      <h3 class="font-medium">{{ t.settings.model }}</h3>
      <label class="mt-3 flex cursor-pointer items-center justify-between gap-4">
        <span class="min-w-0">
          <span class="block">{{ t.settings.thinking }}</span>
          <span class="block text-sm text-muted">{{ t.settings.thinkingHint }}</span>
        </span>
        <input v-model="thinking" type="checkbox" role="switch" class="size-5 shrink-0 accent-brand" />
      </label>
      <fieldset class="mt-4 flex w-fit flex-wrap rounded-lg border border-line p-0.5 text-sm">
        <legend class="sr-only">{{ t.settings.model }}</legend>
        <label
          v-for="option in ['local', 'remote'] as const"
          :key="option"
          class="cursor-pointer rounded-md px-2.5 py-0.5 has-focus-visible:outline-2 has-focus-visible:outline-brand"
          :class="place === option ? 'bg-brand-soft font-medium' : 'text-muted hover:text-ink'"
        >
          <input v-model="place" type="radio" name="model-place" :value="option" class="sr-only" />
          {{ t.provider[option] }}
        </label>
      </fieldset>
      <ProviderPanel v-if="place === 'remote'" :key="opened" class="mt-4" />
      <template v-else-if="model">
        <dl class="mt-4 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 text-sm">
          <template v-for="row in modelRows" :key="row.label">
            <dt class="text-muted">{{ row.label }}</dt>
            <dd class="min-w-0 break-words select-text">{{ row.value }}</dd>
          </template>
        </dl>
        <EngineSpeed v-if="!remote" :key="opened" />
        <p class="mt-5 text-sm text-muted">{{ t.settings.modelHint }}</p>
        <div class="mt-3 flex flex-wrap gap-2 text-sm">
          <button
            class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
            :disabled="busy"
            @click="chooseModel"
          >
            {{ t.settings.modelChange }}
          </button>
          <button
            v-if="model.chosen"
            class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
            :disabled="busy"
            @click="switchModel(api.useDefaultModel)"
          >
            {{ t.settings.modelDefault }}
          </button>
        </div>
      </template>
    </section>
    <section class="mt-6 flex items-center justify-between gap-4 border-t border-line pt-5">
      <p class="select-text">{{ t.update.current(version) }}</p>
      <button
        class="rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-sunken disabled:opacity-40"
        :disabled="updateState !== 'idle'"
        @click="lookForUpdate"
      >
        {{ updateState === 'checking' ? t.update.checking : t.update.check }}
      </button>
    </section>
  </dialog>
</template>
