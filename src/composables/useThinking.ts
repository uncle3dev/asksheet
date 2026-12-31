import { ref, watch } from 'vue'
import { api } from '../lib/api'

const KEY = 'asksheet.thinking'

/** AI có suy nghĩ trước khi trả lời hay không. Mặc định bật: chậm hơn nhưng kỹ hơn. */
const thinking = ref(localStorage.getItem(KEY) !== 'off')

export function useThinking() {
  /** Gọi một lần khi mở app. */
  function init() {
    watch(
      thinking,
      (enabled) => {
        localStorage.setItem(KEY, enabled ? 'on' : 'off')
        api.setThinking(enabled).catch((error) => console.warn('set_thinking', error))
      },
      { immediate: true },
    )
  }

  return { thinking, init }
}
