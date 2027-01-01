<script setup lang="ts">
import { useToast } from '../composables/useToast'
import { useUpdate } from '../composables/useUpdate'
import { t } from '../i18n'
import Icon from './Icon.vue'

const { toasts, dismiss } = useToast()
/** Thanh báo bản mới đẩy tiêu đề xuống; thông báo không được che nút Cài đặt. */
const { visible: updateVisible } = useUpdate()
</script>

<template>
  <div
    :class="updateVisible ? 'top-26' : 'top-14'"
    class="pointer-events-none fixed right-4 z-50 flex w-88 max-w-[calc(100vw-2rem)] flex-col gap-2"
    role="status"
  >
    <div
      v-for="toast in toasts"
      :key="toast.id"
      class="pointer-events-auto flex items-start gap-2.5 rounded-xl border border-line bg-surface p-3 text-sm shadow-lg"
    >
      <Icon
        :name="toast.kind === 'success' ? 'check' : toast.kind === 'error' ? 'alert' : 'sheet'"
        class="mt-0.5"
        :class="toast.kind === 'error' ? 'text-danger' : 'text-brand'"
      />
      <span class="min-w-0 flex-1 break-words">{{ toast.text }}</span>
      <button class="rounded text-muted hover:text-ink" :aria-label="t.close" @click="dismiss(toast.id)">
        <Icon name="close" />
      </button>
    </div>
  </div>
</template>
