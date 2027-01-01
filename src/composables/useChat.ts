import { computed, reactive } from 'vue'
import { errorText, t } from '../i18n'
import { api, on, toAppError, type FileInfo } from '../lib/api'
import { useAnswerMode } from './useAnswerMode'
import { useChats, type Chat, type Turn } from './useChats'
import { useFileKind } from './useFileKind'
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
  const { kind } = useFileKind()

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

  async function ask(question: string) {
    // Giữ `chat` và `file` ngay từ đầu: người dùng có thể chuyển đoạn chat hay đổi file trong lúc chờ.
    const chat = current.value
    const file = chat.file
    if (busy.value || !file) return
    const turn = reactive<Turn>({ id: crypto.randomUUID(), question, file, status: 'running', step: 'reading' })
    chat.turns.push(turn)
    void save(chat)
    const wanted = kind.value
    try {
      const previous = previousOf(chat, turn, file)
      const result = await api.runQuery(turn.id, file.path, turn.question, previous, mode.value, wanted)
      turn.wantedKind = wanted
      turn.result = result
      turn.status = 'done'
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

  /** Câu đã trả lời trong chat, giờ người dùng muốn có file Excel, hoặc muốn thêm file kiểu khác. */
  async function exportFile(turn: Turn) {
    if (busy.value || turn.exporting || !turn.file || !turn.result) return
    const chat = current.value
    const wanted = kind.value
    turn.exporting = true
    try {
      const file = await api.exportAnswer(turn.file.path, turn.question, turn.result, wanted)
      turn.result.file = file
      turn.wantedKind = wanted
      void notify('success', t.notify.doneTitle, t.notify.doneBody(file.name))
    } catch (error) {
      void notify('error', t.notify.errorTitle, errorText(toAppError(error)))
    } finally {
      turn.exporting = false
    }
    await save(chat)
  }

  return { turns, running, busy, isRunning, init, ask, exportFile, stop: api.cancelQuery }
}
