<script setup lang="ts">
import { computed, ref, useId } from 'vue'
import { useChat } from '../composables/useChat'
import { hostOf, useProvider } from '../composables/useProvider'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { errorText, t } from '../i18n'
import { api, toAppError, type RemoteModel } from '../lib/api'
import { formatCount, formatPrice } from '../lib/format'

const { provider, remote, use, useLocal } = useProvider()
const { enterRemote, enterLocal } = useSidecarStatus()
const { busy } = useChat()

const id = useId()
const baseUrl = ref(provider.value?.baseUrl ?? '')
const apiKey = ref('')
const models = ref<RemoteModel[]>([])
/** Địa chỉ đã lấy được danh sách; sửa địa chỉ thì danh sách cũ không còn đúng. */
const listed = ref('')
const model = ref(provider.value?.model ?? '')
const filter = ref('')
const working = ref(false)
const problem = ref('')

const saved = computed(() => provider.value !== null && provider.value.baseUrl === (listed.value || baseUrl.value.trim()))
const shown = computed(() => {
  const words = filter.value.trim().toLowerCase()
  return models.value.filter((item) => item.id.toLowerCase().includes(words) || item.id === model.value)
})

const details = ({ context, price }: RemoteModel) =>
  t.provider.details(
    context ? formatCount(context) : null,
    price ? t.provider.price(formatPrice(price[0]), formatPrice(price[1])) : null,
  )

async function attempt(action: () => Promise<void>) {
  working.value = true
  problem.value = ''
  try {
    await action()
  } catch (error) {
    problem.value = errorText(toAppError(error))
  } finally {
    working.value = false
  }
}

const load = () =>
  attempt(async () => {
    models.value = []
    const found = await api.providerModels(baseUrl.value, apiKey.value.trim() || null)
    models.value = found.models
    listed.value = baseUrl.value = found.baseUrl
    filter.value = ''
    if (!found.models.some((item) => item.id === model.value)) model.value = found.models[0]!.id
  })

const accept = () =>
  attempt(async () => {
    const context = models.value.find((item) => item.id === model.value)?.context ?? null
    await use({ baseUrl: listed.value, model: model.value, context }, apiKey.value.trim() || null)
    apiKey.value = ''
    await enterRemote()
  })

const leave = (forget: boolean) =>
  attempt(async () => {
    const wasRemote = remote.value !== null
    await useLocal(forget)
    if (forget) {
      models.value = []
      model.value = listed.value = ''
    }
    if (wasRemote) await enterLocal()
  })

function reset() {
  models.value = []
  listed.value = ''
}
</script>

<template>
  <div class="space-y-3 text-sm">
    <p v-if="remote" class="rounded-lg bg-brand-soft px-3 py-2 break-words select-text">
      {{ t.provider.using(remote.model, hostOf(remote.baseUrl)) }}
    </p>
    <p class="text-muted">{{ t.provider.intro }}</p>
    <form class="space-y-3" @submit.prevent="load">
      <div>
        <label :for="`${id}-url`" class="block text-muted">{{ t.provider.baseUrl }}</label>
        <input
          :id="`${id}-url`"
          v-model="baseUrl"
          class="mt-1 w-full rounded-lg border border-line bg-page px-3 py-1.5 select-text"
          :placeholder="t.provider.baseUrlExample"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          @input="reset"
        />
      </div>
      <div>
        <label :for="`${id}-key`" class="block text-muted">{{ t.provider.apiKey }}</label>
        <input
          :id="`${id}-key`"
          v-model="apiKey"
          type="password"
          class="mt-1 w-full rounded-lg border border-line bg-page px-3 py-1.5 select-text"
          :placeholder="saved ? t.provider.apiKeySaved : t.provider.apiKeyOptional"
          autocomplete="off"
        />
      </div>
      <button
        class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
        :disabled="working || !baseUrl.trim()"
      >
        {{ working && !models.length ? t.provider.loading : t.provider.load }}
      </button>
    </form>

    <template v-if="models.length">
      <fieldset>
        <legend class="text-muted">{{ t.provider.model }}</legend>
        <input
          v-if="models.length > 8"
          v-model="filter"
          type="search"
          class="mt-1 w-full rounded-lg border border-line bg-page px-3 py-1.5 select-text"
          :placeholder="t.provider.search"
          :aria-label="t.provider.search"
        />
        <div class="mt-1 max-h-52 overflow-y-auto rounded-lg border border-line">
          <label
            v-for="item in shown"
            :key="item.id"
            class="flex cursor-pointer items-start gap-2 px-3 py-1.5 hover:bg-sunken"
            :class="{ 'bg-brand-soft': item.id === model }"
          >
            <input v-model="model" type="radio" :name="`${id}-model`" :value="item.id" class="mt-1 accent-brand" />
            <span class="min-w-0">
              <span class="block break-words">{{ item.id }}</span>
              <span class="block text-xs text-muted">{{ details(item) }}</span>
            </span>
          </label>
        </div>
      </fieldset>
      <p class="text-muted">{{ t.provider.privacy(hostOf(listed)) }}</p>
      <button
        class="rounded-lg bg-brand px-3 py-1.5 font-medium text-brand-ink hover:opacity-90 disabled:opacity-40"
        :disabled="working || busy || !model"
        @click="accept"
      >
        {{ t.provider.accept }}
      </button>
    </template>

    <p class="text-danger empty:hidden" role="alert">{{ problem }}</p>

    <div v-if="provider" class="flex flex-wrap gap-2">
      <button
        v-if="remote"
        class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
        :disabled="working || busy"
        @click="leave(false)"
      >
        {{ t.provider.useLocal }}
      </button>
      <button
        class="rounded-lg border border-line px-3 py-1.5 hover:bg-sunken disabled:opacity-40"
        :disabled="working || busy"
        @click="leave(true)"
      >
        {{ t.provider.forget }}
      </button>
    </div>
  </div>
</template>
