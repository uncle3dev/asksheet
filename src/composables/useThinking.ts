import { ref, watch } from 'vue'
import { api } from '../lib/api'

/** Khoá cũ `asksheet.thinking` tự lưu "on" ngay lần mở đầu nên không cho biết người dùng có chọn bật hay không. */
const KEY = 'asksheet.think-first'

/** AI có suy nghĩ trước khi trả lời hay không. Mặc định tắt: nhanh hơn nhiều. */
const thinking = ref(localStorage.getItem(KEY) === 'on')

export function useThinking() {
  /** Gọi một lần khi mở app. */
  function init() {
    const send = (enabled: boolean) =>
      api.setThinking(enabled).catch((error) => console.warn('set_thinking', error))
    void send(thinking.value)
    watch(thinking, (enabled) => {
      localStorage.setItem(KEY, enabled ? 'on' : 'off')
      void send(enabled)
    })
  }

  return { thinking, init }
}
