import { computed, ref } from 'vue'
import { errorText } from '../i18n'
import { api, toAppError } from '../lib/api'
import { useChats, type Source } from './useChats'
import { useToast } from './useToast'

const importing = ref(false)

/** File gốc, kết quả mới nhất và lựa chọn ghim của đoạn chat đang mở. */
export function useFileContext() {
  const { current, save } = useChats()
  const { show } = useToast()

  const original = computed(() => current.value.original)
  const latest = computed(() => current.value.latest)
  const pinned = computed(() => current.value.pinned)
  const fileOf = (source: Source) => current.value[source]

  /** null khi chưa có file, hoặc có hai file mà chưa ghim: phải hỏi người dùng. */
  const active = computed(() => (pinned.value ? fileOf(pinned.value) : latest.value ? null : original.value))

  /** Chỉ gửi đường dẫn cho Rust; không đọc hay sao chép nội dung file ở giao diện. */
  async function importFile(path: string): Promise<boolean> {
    if (importing.value) return false
    const chat = current.value
    importing.value = true
    try {
      const file = await api.inspectFile(path)
      Object.assign(chat, { original: file, latest: null, pinned: null })
      await save(chat)
      return true
    } catch (error) {
      show('error', errorText(toAppError(error)))
      return false
    } finally {
      importing.value = false
    }
  }

  function togglePin(source: Source) {
    const chat = current.value
    chat.pinned = chat.pinned === source ? null : source
    void save(chat)
  }

  return { original, latest, pinned, importing, active, importFile, togglePin, fileOf }
}
