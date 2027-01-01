<script setup lang="ts">
import { computed } from 'vue'
import { useSidecarStatus } from '../composables/useSidecarStatus'
import { t } from '../i18n'
import type { Step } from '../lib/api'
import Icon from './Icon.vue'

const props = defineProps<{ step: Step; analyzing?: boolean }>()
const { engine } = useSidecarStatus()

/** Chưa biết sẽ trả lời trong chat hay tạo file, nên bước cuối chỉ hiện khi tới nơi. */
const order = computed<Step[]>(() => {
  if (props.analyzing) return ['reading', 'calculating', 'commenting', ...(props.step === 'exporting' ? [props.step] : [])]
  const last = props.step === 'commenting' || props.step === 'exporting' ? [props.step] : []
  return ['reading', 'thinking', 'querying', ...last]
})
const current = computed(() => order.value.indexOf(props.step === 'repairing' ? 'thinking' : props.step))
const label = (step: Step) =>
  step === 'thinking' && props.step === 'repairing' ? t.steps.repairing : t.steps[step]
</script>

<template>
  <ol class="space-y-2" aria-live="polite">
    <li
      v-for="(step, index) in order"
      :key="step"
      class="flex items-center gap-3"
      :class="index === current ? 'text-ink' : 'text-muted'"
      :aria-current="index === current ? 'step' : undefined"
    >
      <span class="grid size-5 place-items-center">
        <Icon v-if="index < current" name="check" class="text-brand" />
        <span
          v-else-if="index === current"
          class="size-4 animate-spin rounded-full border-2 border-line border-t-brand"
        />
        <span v-else class="size-1.5 rounded-full bg-line" />
      </span>
      {{ label(step) }}
    </li>
  </ol>
  <p v-if="step === 'reading' && engine.state === 'starting'" class="mt-3 text-sm text-muted">
    {{ t.steps.waitingEngine }}
  </p>
</template>
