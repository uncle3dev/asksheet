import { computed, ref } from 'vue'
import { errorText } from '../i18n'
import { api, toAppError } from '../lib/api'
import { useChats } from './useChats'
import { useToast } from './useToast'

const importing = ref(false)

/** File mà đoạn chat đang mở dùng để trả lời. */
export function useFileContext() {
  const { current, save } = useChats()
  const { show } = useToast()

  const file = computed(() => current.value.file)

  /** Chỉ gửi đường dẫn cho Rust; không đọc hay sao chép nội dung file ở giao diện. */
  async function importFile(path: string): Promise<boolean> {
    if (importing.value) return false
    const chat = current.value
    importing.value = true
    try {
      chat.file = await api.inspectFile(path)
      await save(chat)
      return true
    } catch (error) {
      show('error', errorText(toAppError(error)))
      return false
    } finally {
      importing.value = false
    }
  }

  return { file, importing, importFile }
}
