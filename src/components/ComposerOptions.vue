<script setup lang="ts">
import { ANSWER_MODES, useAnswerMode } from '../composables/useAnswerMode'
import { useThinking } from '../composables/useThinking'
import { t } from '../i18n'
import FileKindPicker from './FileKindPicker.vue'
import Icon from './Icon.vue'

const { thinking } = useThinking()
const { mode } = useAnswerMode()
</script>

<template>
  <div class="mt-2 flex flex-wrap items-center justify-between gap-2 text-sm">
    <button
      class="flex items-center gap-1.5 rounded-lg border px-2.5 py-1"
      :class="thinking ? 'border-brand bg-brand-soft' : 'border-line text-muted hover:bg-sunken hover:text-ink'"
      :aria-pressed="thinking"
      :title="t.settings.thinkingHint"
      @click="thinking = !thinking"
    >
      <Icon name="bulb" :class="{ 'text-brand': thinking }" />{{ thinking ? t.composer.thinkingOn : t.composer.thinkingOff }}
    </button>
    <fieldset class="flex flex-wrap rounded-lg border border-line p-0.5">
      <legend class="sr-only">{{ t.composer.mode }}</legend>
      <label
        v-for="option in ANSWER_MODES"
        :key="option"
        class="cursor-pointer rounded-md px-2.5 py-0.5 has-focus-visible:outline-2 has-focus-visible:outline-brand"
        :class="mode === option ? 'bg-brand-soft font-medium' : 'text-muted hover:text-ink'"
        :title="t.composer.modeHints[option]"
      >
        <input v-model="mode" type="radio" name="answer-mode" :value="option" class="sr-only" />
        {{ t.composer.modes[option] }}
      </label>
    </fieldset>
  </div>
  <!-- Tự tạo file mỗi câu thì phải chọn kiểu file trước khi hỏi. -->
  <FileKindPicker v-if="mode === 'file'" class="mt-2" />
</template>
