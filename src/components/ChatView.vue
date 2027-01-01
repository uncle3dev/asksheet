<script setup lang="ts">
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { open } from '@tauri-apps/plugin-dialog'
import { nextTick, onMounted, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import { useChat } from '../composables/useChat'
import { useChats } from '../composables/useChats'
import { useFileContext } from '../composables/useFileContext'
import { useNotify } from '../composables/useNotify'
import { hostOf, useProvider } from '../composables/useProvider'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { useToast } from '../composables/useToast'
import { t } from '../i18n'
import ChatComposer from './ChatComposer.vue'
import ChatSidebar from './ChatSidebar.vue'
import ChatTurn from './ChatTurn.vue'
import Icon from './Icon.vue'
import SettingsDialog from './SettingsDialog.vue'
import TechnicalDetail from './TechnicalDetail.vue'

const { turns, busy, init, ask } = useChat()
const { current, init: loadChats } = useChats()
const { file, importFile } = useFileContext()
const { engine, restart } = useSidecarStatus()
const { remote } = useProvider()
const { askPermission } = useNotify()
const { show } = useToast()

const draft = ref('')
const dragging = ref(false)
const isWide = () => window.innerWidth >= 768
const sidebarOpen = ref(isWide())
const composer = useTemplateRef('composer')
const settings = useTemplateRef('settings')
const scroller = useTemplateRef('scroller')
let stopDragging = () => {}

async function load(path: string) {
  if (await importFile(path)) composer.value?.focus()
}

async function attach() {
  const path = await open({
    title: t.file.chooseTitle,
    filters: [{ name: t.file.filterName, extensions: ['xlsx', 'xls', 'xlsm', 'xlsb', 'csv'] }],
  })
  if (path) await load(path)
}

function send() {
  const question = draft.value.trim()
  if (!question || busy.value || !file.value) return
  draft.value = ''
  void ask(question)
}

function useExample(example: string) {
  draft.value = example
  composer.value?.focus()
}

// Chuyển đoạn chat: câu đang gõ dở thuộc về đoạn cũ, và hiện ngay phần mới nhất.
watch(
  () => current.value.id,
  async () => {
    draft.value = ''
    await nextTick()
    scroller.value?.scrollTo({ top: scroller.value.scrollHeight })
    composer.value?.focus()
  },
)

watch(
  () => turns.value.map((turn) => turn.status + turn.step).join(),
  async () => {
    await nextTick()
    // Đưa câu hỏi mới nhất lên đầu khung: kết quả dài thì người dùng đọc từ trên xuống.
    const last = scroller.value?.querySelector('article:last-of-type')
    last?.scrollIntoView({ block: 'start', behavior: 'smooth' })
  },
)

onMounted(async () => {
  await Promise.all([init(), loadChats()])
  // Sự kiện kéo thả của Tauri cho đường dẫn thật trên máy, khác với kéo thả của trình duyệt.
  stopDragging = await getCurrentWebview().onDragDropEvent(({ payload }) => {
    if (payload.type === 'enter') dragging.value = true
    else if (payload.type === 'leave') dragging.value = false
    else if (payload.type === 'drop') {
      dragging.value = false
      const [first, ...rest] = payload.paths
      if (rest.length > 0) show('info', t.file.onlyFirst)
      if (first) void load(first)
    }
  })
  void askPermission()
})
onUnmounted(() => stopDragging())
</script>

<template>
  <div class="relative flex h-full">
    <ChatSidebar
      v-if="sidebarOpen"
      class="max-md:absolute max-md:inset-y-0 max-md:left-0 max-md:z-30 max-md:shadow-xl"
      @navigate="sidebarOpen = isWide()"
    />
    <div
      v-if="sidebarOpen"
      class="absolute inset-0 z-20 bg-black/30 md:hidden"
      @click="sidebarOpen = false"
    />
    <div class="flex min-w-0 flex-1 flex-col">
      <header class="flex items-center justify-between border-b border-line px-3 py-2.5">
        <span class="flex items-center gap-2 font-semibold">
          <button
            class="grid size-8 place-items-center rounded-lg text-muted hover:bg-sunken hover:text-ink"
            :title="sidebarOpen ? t.sidebar.hide : t.sidebar.show"
            :aria-label="sidebarOpen ? t.sidebar.hide : t.sidebar.show"
            :aria-expanded="sidebarOpen"
            @click="sidebarOpen = !sidebarOpen"
          >
            <Icon name="sidebar" class="size-5" />
          </button>
          {{ t.appName }}
        </span>
        <span class="flex items-center gap-2 text-sm text-muted" role="status">
          <span
            class="size-2 rounded-full"
            :class="{
              'bg-brand': engine.state === 'ready',
              'animate-pulse bg-warn': engine.state === 'starting',
              'bg-danger': engine.state === 'failed' || engine.state === 'stopped',
            }"
          />
          <span v-if="remote" class="max-w-48 truncate" :title="t.provider.using(remote.model, hostOf(remote.baseUrl))">
            {{ remote.model }}
          </span>
          <template v-else>{{ t.engine[engine.state] }}</template>
          <button
            v-if="engine.state === 'failed' || engine.state === 'stopped'"
            class="rounded-md border border-line px-2 py-0.5 text-ink hover:bg-sunken"
            @click="restart"
          >
            {{ t.engine.restart }}
          </button>
          <button
            class="grid size-8 place-items-center rounded-lg hover:bg-sunken hover:text-ink"
            :title="t.settings.title"
            :aria-label="t.settings.title"
            @click="settings?.open()"
          >
            <Icon name="sliders" class="size-5" />
          </button>
        </span>
      </header>

      <main ref="scroller" class="flex-1 overflow-y-auto">
        <div class="mx-auto flex min-h-full max-w-3xl flex-col px-5 py-8">
          <TechnicalDetail
            v-if="engine.state === 'failed'"
            class="mb-6"
            :label="t.technical"
            :text="engine.detail"
          />
          <section v-if="turns.length === 0" class="m-auto w-full max-w-lg space-y-6">
            <div class="space-y-2">
              <h1 class="text-2xl font-semibold text-balance">{{ t.empty.title }}</h1>
              <p class="leading-relaxed text-muted">{{ t.empty.intro }}</p>
            </div>
            <button
              v-if="!file"
              class="flex w-full items-center justify-center gap-2.5 rounded-2xl border-2 border-dashed border-line py-10 font-medium hover:border-brand hover:bg-brand-soft"
              @click="attach"
            >
              <Icon name="sheet" class="size-5 text-brand" />{{ t.empty.choose }}
            </button>
            <div v-else class="space-y-2">
              <p class="text-sm text-muted">{{ t.empty.examplesTitle }}</p>
              <button
                v-for="example in t.empty.examples"
                :key="example"
                class="block w-full rounded-xl border border-line bg-surface px-4 py-2.5 text-left hover:border-brand"
                @click="useExample(example)"
              >
                {{ example }}
              </button>
            </div>
          </section>
          <div v-else class="space-y-10">
            <ChatTurn v-for="turn in turns" :key="turn.id" :turn="turn" />
          </div>
        </div>
      </main>

      <footer class="mx-auto w-full max-w-3xl px-5 pb-4">
        <ChatComposer ref="composer" v-model="draft" @send="send" @attach="attach" />
      </footer>
    </div>

    <SettingsDialog ref="settings" />
    <div
      v-if="dragging"
      class="pointer-events-none fixed inset-3 z-40 grid place-items-center rounded-2xl border-2 border-dashed border-brand bg-brand-soft/95 text-xl font-semibold"
    >
      {{ t.file.dropHere }}
    </div>
  </div>
</template>
