<script setup lang="ts">
import { computed, ref } from 'vue'
import { useChat } from '../composables/useChat'
import { titleOf, useChats, type Chat } from '../composables/useChats'
import { t } from '../i18n'
import Icon from './Icon.vue'

const emit = defineEmits<{ navigate: [] }>()
const { sorted, current, startNew, open, remove } = useChats()
const { isRunning } = useChat()
const confirming = ref<string | null>(null)

const groups = computed(() => {
  const today = new Date().setHours(0, 0, 0, 0)
  const yesterday = new Date(today).setDate(new Date(today).getDate() - 1)
  const pick = (label: string, from: number, to: number) => ({
    label,
    chats: sorted.value.filter((chat) => chat.updatedAt >= from && chat.updatedAt < to),
  })
  return [
    pick(t.sidebar.today, today, Infinity),
    pick(t.sidebar.yesterday, yesterday, today),
    pick(t.sidebar.earlier, 0, yesterday),
  ].filter((group) => group.chats.length > 0)
})

function select(chat: Chat) {
  open(chat)
  emit('navigate')
}

function create() {
  startNew()
  emit('navigate')
}

/** Xoá cần bấm hai lần; rời chuột hoặc rời tiêu điểm thì huỷ. */
function askRemove(chat: Chat) {
  if (confirming.value === chat.id) void remove(chat)
  else confirming.value = chat.id
}
</script>

<template>
  <nav class="flex h-full w-64 shrink-0 flex-col border-r border-line bg-sunken" :aria-label="t.sidebar.label">
    <div class="p-3">
      <button
        class="flex w-full items-center gap-2 rounded-lg border border-line bg-surface px-3 py-2 font-medium hover:border-brand"
        @click="create"
      >
        <Icon name="plus" class="text-brand" />{{ t.sidebar.newChat }}
      </button>
    </div>
    <div class="flex-1 space-y-4 overflow-y-auto px-3 pb-3 text-sm">
      <p v-if="groups.length === 0" class="px-2 text-muted">{{ t.sidebar.empty }}</p>
      <section v-for="group in groups" :key="group.label">
        <h2 class="px-2 pb-1 text-xs text-muted">{{ group.label }}</h2>
        <ul>
          <li
            v-for="chat in group.chats"
            :key="chat.id"
            class="group flex items-center rounded-lg"
            :class="chat.id === current.id ? 'bg-brand-soft' : 'hover:bg-surface'"
            @mouseleave="confirming = null"
          >
            <button
              class="min-w-0 flex-1 rounded-lg px-2 py-1.5 text-left"
              :aria-current="chat.id === current.id ? 'page' : undefined"
              :title="titleOf(chat)"
              @click="select(chat)"
            >
              <span class="block truncate">{{ titleOf(chat) || t.sidebar.untitled }}</span>
              <span v-if="chat.original" class="block truncate text-xs text-muted">{{ chat.original.name }}</span>
            </button>
            <span
              v-if="isRunning(chat)"
              class="mr-2.5 size-3.5 shrink-0 animate-spin rounded-full border-2 border-line border-t-brand"
            />
            <button
              v-else
              class="mr-1 grid h-7 min-w-7 shrink-0 place-items-center rounded-md px-1 opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
              :class="confirming === chat.id ? 'font-medium text-danger opacity-100' : 'text-muted hover:text-ink'"
              :title="confirming === chat.id ? t.sidebar.confirmRemove : t.sidebar.remove"
              :aria-label="confirming === chat.id ? t.sidebar.confirmRemove : t.sidebar.remove"
              @click="askRemove(chat)"
              @blur="confirming = null"
            >
              <template v-if="confirming === chat.id">{{ t.sidebar.confirmShort }}</template>
              <Icon v-else name="trash" />
            </button>
          </li>
        </ul>
      </section>
    </div>
  </nav>
</template>
