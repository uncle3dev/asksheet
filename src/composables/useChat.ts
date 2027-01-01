import { computed, reactive } from 'vue'
import { errorText, t } from '../i18n'
import { api, on, toAppError, type FileInfo } from '../lib/api'
import { useAnswerMode } from './useAnswerMode'
import { useChats, type Chat, type Source, type Turn } from './useChats'
import { useNotify } from './useNotify'

let listening = false
/**
 * Các câu đã chạy xong trên cùng file. Khác file thì tên bảng và cột cũng khác, SQL cũ chỉ làm AI rối;
 * kết quả phân tích gồm nhiều câu SQL nên cũng không tính.
 */
const previousOf = (chat: Chat, turn: Turn, file: FileInfo) =>
  chat.turns
    .filter((item) => item !== turn && item.file?.path === file.path && item.result && !item.result.analyzedSheet)
    .slice(-2)
    .map((item) => ({ question: item.question, sql: item.result!.sql }))

const isRunning = (chat: Chat) => chat.turns.some((turn) => turn.status === 'running')

export function useChat() {
  const { chats, current, save } = useChats()
  const { notify } = useNotify()
  const { mode } = useAnswerMode()

  const turns = computed(() => current.value.turns)
  const running = computed(() => isRunning(current.value))
  /** Máy chỉ chạy một yêu cầu tại một thời điểm, kể cả khi đã chuyển sang đoạn chat khác. */
  const busy = computed(() => chats.value.some(isRunning))

  async function init() {
    if (listening) return
    listening = true
    await on.taskProgress(({ taskId, step }) => {
      for (const chat of chats.value) {
        const turn = chat.turns.find((item) => item.id === taskId)
        if (!turn) continue
        turn.step = step
        if (step === 'calculating') turn.analyzing = true
        if (step === 'thinking') turn.analyzing = false
      }
    })
  }

  /** `file` là null khi có cả file gốc lẫn kết quả mới: hỏi ngay trong đoạn chat. */
  async function ask(question: string, file: FileInfo | null) {
    if (busy.value) return
    const chat = current.value
    const turn = reactive<Turn>({ id: crypto.randomUUID(), question, file, status: 'choosing', step: 'reading' })
    // Câu trước còn chờ chọn file mà người dùng đã hỏi câu khác thì bỏ câu trước.
    chat.turns = chat.turns.filter((item) => item.status !== 'choosing')
    chat.turns.push(turn)
    if (file) await run(chat, turn, file)
    else await save(chat)
  }

  async function choose(turn: Turn, source: Source) {
    const file = current.value[source]
    if (turn.status === 'choosing' && file && !busy.value) await run(current.value, turn, file)
  }

  async function run(chat: Chat, turn: Turn, file: FileInfo) {
    // Dùng `chat` chứ không dùng `current`: người dùng có thể chuyển sang đoạn khác trong lúc chờ.
    const context = chat.original?.path
    turn.file = file
    turn.status = 'running'
    void save(chat)
    try {
      const result = await api.runQuery(turn.id, file.path, turn.question, previousOf(chat, turn, file), mode.value)
      turn.result = result
      turn.status = 'done'
      if (result.file && chat.original?.path === context) chat.latest = result.file
      const found = result.tables.some((table) => table.rowCount > 0)
      const body = result.file
        ? t.notify.doneBody(result.file.name)
        : found
          ? (result.comments[0] ?? t.notify.answered)
          : t.notify.emptyBody
      void notify(found ? 'success' : 'info', t.notify.doneTitle, body)
    } catch (error) {
      const failure = toAppError(error)
      if (failure.code === 'cancelled') {
        turn.status = 'cancelled'
      } else {
        turn.error = failure
        turn.status = 'failed'
        const kind = failure.code === 'cannot_answer' ? 'info' : 'error'
        void notify(kind, t.notify.errorTitle, errorText(failure))
      }
    }
    await save(chat)
  }

  /** Câu đã trả lời trong chat, giờ người dùng muốn có file Excel. */
  async function exportFile(turn: Turn) {
    if (busy.value || turn.exporting || !turn.file || !turn.result || turn.result.file) return
    const chat = current.value
    const context = chat.original?.path
    turn.exporting = true
    try {
      const file = await api.exportAnswer(turn.file.path, turn.question, turn.result)
      turn.result.file = file
      if (chat.original?.path === context) chat.latest = file
      void notify('success', t.notify.doneTitle, t.notify.doneBody(file.name))
    } catch (error) {
      void notify('error', t.notify.errorTitle, errorText(toAppError(error)))
    } finally {
      turn.exporting = false
    }
    await save(chat)
  }

  return { turns, running, busy, isRunning, init, ask, choose, exportFile, stop: api.cancelQuery }
}
