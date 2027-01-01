import { computed, reactive, ref, shallowRef } from 'vue'
import { errorText } from '../i18n'
import { api, toAppError, type AppError, type FileInfo, type FileKind, type QueryResult, type Step } from '../lib/api'
import { useToast } from './useToast'

export interface Turn {
  id: string
  question: string
  /** File đang dùng lúc hỏi; đổi file của đoạn chat thì câu cũ vẫn ghi đúng file của nó. */
  file: FileInfo | null
  /** interrupted: app bị đóng khi đang chạy dở. */
  status: 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted'
  step: Step
  /** Đang theo luồng phân tích thay vì sinh một câu SQL. */
  analyzing?: boolean
  result?: QueryResult
  /** Đang xuất câu trả lời trong chat ra Excel. */
  exporting?: boolean
  /** Kiểu file người dùng chọn cho file đang có; file thật sự làm được có thể khác. */
  wantedKind?: FileKind
  error?: AppError
}

/** Mỗi đoạn chat hỏi trên một file, chỉ đổi khi người dùng tự chọn file khác. */
export interface Chat {
  id: string
  updatedAt: number
  file: FileInfo | null
  turns: Turn[]
}

const blank = (): Chat =>
  reactive({
    id: crypto.randomUUID(),
    updatedAt: Date.now(),
    file: null,
    turns: [],
  })

/** Đoạn chat lưu từ bản 0.1.9 trở về trước: có file gốc, kết quả mới nhất và lựa chọn ghim. */
interface SavedChat extends Omit<Chat, 'turns'> {
  original?: FileInfo | null
  latest?: FileInfo | null
  pinned?: 'original' | 'latest' | null
  turns: (Omit<Turn, 'status'> & { status: Turn['status'] | 'choosing' })[]
}

function restore({ original, latest, pinned, ...chat }: SavedChat): Chat {
  const turns = chat.turns.map((turn): Turn => {
    const unfinished = turn.status === 'running' || turn.status === 'choosing'
    return { ...turn, status: unfinished ? 'interrupted' : (turn.status as Turn['status']), exporting: false }
  })
  return { ...chat, file: chat.file ?? (pinned === 'latest' ? latest : null) ?? original ?? null, turns }
}

/** Chỉ gồm các đoạn chat đã có nội dung; đoạn đang trống chưa vào danh sách. */
const chats = ref<Chat[]>([])
const current = shallowRef<Chat>(blank())

export const titleOf = (chat: Chat) => chat.turns[0]?.question ?? chat.file?.name ?? ''

export function useChats() {
  const { show } = useToast()
  const sorted = computed(() => [...chats.value].sort((a, b) => b.updatedAt - a.updatedAt))

  const fail = (error: unknown) => show('error', errorText(toAppError(error)))

  async function init() {
    try {
      chats.value = (await api.loadChats()).map(restore)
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
    if (current.value.file || current.value.turns.length > 0) current.value = blank()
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
