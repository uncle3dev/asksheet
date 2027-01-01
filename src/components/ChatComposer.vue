<script setup lang="ts">
import { computed, nextTick, useTemplateRef, watch } from 'vue'
import { useChat } from '../composables/useChat'
import { useFileContext } from '../composables/useFileContext'
import { t } from '../i18n'
import ComposerOptions from './ComposerOptions.vue'
import FileChip from './FileChip.vue'
import Icon from './Icon.vue'

const text = defineModel<string>({ required: true })
const emit = defineEmits<{ send: []; attach: [] }>()

const { running, busy, stop } = useChat()
const { file, importing } = useFileContext()
const input = useTemplateRef('input')
const canSend = computed(() => Boolean(text.value.trim() && file.value && !busy.value && !importing.value))

function onEnter(event: KeyboardEvent) {
  // Bộ gõ tiếng Việt (Telex/VNI) dùng Enter để chốt chữ: không gửi nhầm lúc đang gõ.
  if (event.shiftKey || event.isComposing || event.keyCode === 229) return
  event.preventDefault()
  if (canSend.value) emit('send')
}

watch(text, async () => {
  await nextTick()
  if (!input.value) return
  input.value.style.height = 'auto'
  input.value.style.height = `${Math.min(input.value.scrollHeight, 200)}px`
})

defineExpose({ focus: () => input.value?.focus() })
</script>

<template>
  <div class="rounded-2xl border border-line bg-surface shadow-sm focus-within:border-brand">
    <FileChip @change="emit('attach')" />
    <div class="flex items-end gap-1 p-2">
      <button
        class="grid size-9 shrink-0 place-items-center rounded-lg text-muted hover:bg-sunken hover:text-ink"
        :title="t.file.attach"
        :aria-label="t.file.attach"
        @click="emit('attach')"
      >
        <Icon name="clip" class="size-5" />
      </button>
      <textarea
        ref="input"
        v-model="text"
        rows="1"
        class="max-h-50 flex-1 resize-none bg-transparent px-1 py-1.5 leading-normal outline-none select-text placeholder:text-muted"
        :placeholder="file ? t.composer.placeholder : t.composer.placeholderNoFile"
        :aria-label="t.composer.placeholder"
        @keydown.enter="onEnter"
      />
      <button
        v-if="running"
        class="grid size-9 shrink-0 place-items-center rounded-lg bg-ink text-page"
        :title="t.composer.stop"
        :aria-label="t.composer.stop"
        @click="stop()"
      >
        <Icon name="stop" />
      </button>
      <button
        v-else
        class="grid size-9 shrink-0 place-items-center rounded-lg bg-brand text-brand-ink disabled:bg-sunken disabled:text-muted"
        :disabled="!canSend"
        :title="busy ? t.composer.busyElsewhere : t.composer.send"
        :aria-label="t.composer.send"
        @click="emit('send')"
      >
        <Icon name="send" class="size-5" />
      </button>
    </div>
  </div>
  <ComposerOptions />
  <p class="mt-2 text-center text-xs text-muted">{{ t.composer.hint }}</p>
</template>
