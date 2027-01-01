<script setup lang="ts">
import { useId } from 'vue'
import { useFileKind } from '../composables/useFileKind'
import { t } from '../i18n'
import type { FileKind } from '../lib/api'

const { kind, hasFormulas } = useFileKind()
const id = useId()
const FORMULA_KINDS: Exclude<FileKind, 'values'>[] = ['copy', 'link']
const choice = 'relative cursor-pointer rounded-md px-2.5 py-0.5 has-focus-visible:outline-2 has-focus-visible:outline-brand'
const tone = (chosen: boolean) => (chosen ? 'bg-brand-soft font-medium' : 'text-muted hover:text-ink')
</script>

<template>
  <div class="flex flex-wrap items-center gap-2 text-sm">
    <fieldset class="flex flex-wrap rounded-lg border border-line p-0.5">
      <legend class="sr-only">{{ t.fileKind.label }}</legend>
      <label v-for="on in [false, true]" :key="String(on)" :class="[choice, tone(hasFormulas === on)]">
        <input v-model="hasFormulas" type="radio" :name="`${id}-formulas`" :value="on" class="sr-only" />
        {{ on ? t.fileKind.formulas : t.fileKind.values }}
      </label>
    </fieldset>
    <fieldset v-if="hasFormulas" class="flex flex-wrap rounded-lg border border-line p-0.5">
      <legend class="sr-only">{{ t.fileKind.source }}</legend>
      <label
        v-for="option in FORMULA_KINDS"
        :key="option"
        :class="[choice, tone(kind === option)]"
        :title="t.fileKind.hints[option]"
      >
        <input v-model="kind" type="radio" :name="`${id}-source`" :value="option" class="sr-only" />
        {{ t.fileKind.names[option] }}
      </label>
    </fieldset>
    <p class="w-full text-xs text-muted">{{ t.fileKind.hints[kind] }}</p>
  </div>
</template>
