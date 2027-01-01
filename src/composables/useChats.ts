import { computed, reactive, ref, shallowRef } from 'vue'
import { errorText } from '../i18n'
import { api, toAppError, type AppError, type FileInfo, type QueryResult, type Step } from '../lib/api'
import { useToast } from './useToast'

export type Source = 'original' | 'latest'

export interface Turn {
  id: string
  question: string
  /** null khi còn chờ người dùng chọn file. */
  file: FileInfo | null
  /** interrupted: app bị đóng khi đang chạy dở. */
  status: 'choosing' | 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted'
  step: Step
  /** Đang theo luồng phân tích thay vì sinh một câu SQL. */
  analyzing?: boolean
  result?: QueryResult
  /** Đang xuất câu trả lời trong chat ra Excel. */
  exporting?: boolean
  error?: AppError
}

/** Mỗi đoạn chat giữ riêng file gốc, kết quả mới nhất và lựa chọn ghim của nó. */
export interface Chat {
  id: string
  updatedAt: number
  original: FileInfo | null
  latest: FileInfo | null
  pinned: Source | null
  turns: Turn[]
}

const blank = (): Chat =>
  reactive({
    id: crypto.randomUUID(),
    updatedAt: Date.now(),
    original: null,
    latest: null,
    pinned: null,
    turns: [],
  })

/** Chỉ gồm các đoạn chat đã có nội dung; đoạn đang trống chưa vào danh sách. */
const chats = ref<Chat[]>([])
const current = shallowRef<Chat>(blank())

export const titleOf = (chat: Chat) => chat.turns[0]?.question ?? chat.original?.name ?? ''

export function useChats() {
  const { show } = useToast()
  const sorted = computed(() => [...chats.value].sort((a, b) => b.updatedAt - a.updatedAt))

  const fail = (error: unknown) => show('error', errorText(toAppError(error)))

  async function init() {
    try {
      const saved = await api.loadChats()
      for (const turn of saved.flatMap((chat) => chat.turns)) {
        if (turn.status === 'running') turn.status = 'interrupted'
        turn.exporting = false
      }
      chats.value = saved
    } catch (error) {
      fail(error)
    }
  }

  /** Gọi sau mỗi thay đổi đáng nhớ. */
  async function save(chat: Chat) {
    chat.updatedAt = Date.now()
    if (!chats.value.some((item) => item.id === chat.id)) chats.value.push(chat)
    try {
      await api.saveChat(chat)
    } catch (error) {
      fail(error)
    }
  }

  function startNew() {
    if (current.value.original || current.value.turns.length > 0) current.value = blank()
  }

  function open(chat: Chat) {
    current.value = chat
  }

  async function remove(chat: Chat) {
    try {
      await api.deleteChat(chat.id)
    } catch (error) {
      return fail(error)
    }
    chats.value = chats.value.filter((item) => item.id !== chat.id)
    if (current.value.id === chat.id) current.value = blank()
  }

  return { chats, sorted, current, init, save, startNew, open, remove }
}
