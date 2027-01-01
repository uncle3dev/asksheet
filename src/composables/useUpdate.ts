import { computed, ref } from 'vue'
import { errorText, t } from '../i18n'
import { api, on, toAppError, type AvailableUpdate } from '../lib/api'
import { useToast } from './useToast'

const FIRST_CHECK = 5_000
/** App hay được mở cả ngày, nên kiểm tra lại định kỳ. */
const INTERVAL = 6 * 60 * 60 * 1000

const available = ref<AvailableUpdate | null>(null)
/** Bản mà người dùng đã bấm "Để sau"; mở lại app thì nhắc lại. */
const skipped = ref('')
const state = ref<'idle' | 'checking' | 'downloading' | 'installing'>('idle')
const percent = ref(0)
/** Lý do kỹ thuật của lần cài hỏng gần nhất, để người dùng gửi lại khi cần hỗ trợ. */
const problem = ref('')
let started = false

export function useUpdate() {
  const { show } = useToast()
  const visible = computed(() => available.value !== null && available.value.version !== skipped.value)
  const working = computed(() => state.value === 'downloading' || state.value === 'installing')

  async function init() {
    if (started) return
    started = true
    await on.updateProgress(({ done, total }) => {
      percent.value = total ? Math.min(100, Math.floor((done / total) * 100)) : 0
      if (total && done >= total) state.value = 'installing'
    })
    setTimeout(() => void check(false), FIRST_CHECK)
    setInterval(() => void check(false), INTERVAL)
  }

  /** `asked`: người dùng tự bấm kiểm tra thì mới báo kết quả; mất mạng lúc tự kiểm tra thì im lặng. */
  async function check(asked: boolean) {
    if (state.value !== 'idle') return
    state.value = 'checking'
    try {
      available.value = await api.checkUpdate()
      if (asked) {
        skipped.value = ''
        if (!available.value) show('success', t.update.upToDate)
      }
    } catch (error) {
      if (asked) show('error', errorText(toAppError(error)))
      else console.warn('check_update', error)
    } finally {
      state.value = 'idle'
    }
  }

  /** Tải, cài rồi app tự mở lại; chỉ quay về đây khi có lỗi. */
  async function install() {
    if (state.value !== 'idle' || !available.value) return
    percent.value = 0
    problem.value = ''
    state.value = 'downloading'
    try {
      await api.installUpdate()
    } catch (error) {
      const failure = toAppError(error)
      problem.value = failure.detail ?? ''
      show('error', errorText(failure))
      state.value = 'idle'
    }
  }

  const later = () => (skipped.value = available.value?.version ?? '')

  return { available, visible, state, working, percent, problem, init, check, install, later }
}
