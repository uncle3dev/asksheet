import { ref } from 'vue'
import { api, on, toAppError, type AppError, type EngineStatus, type ModelProgress } from '../lib/api'

const engine = ref<EngineStatus>({ state: 'stopped' })
/** null = chưa biết, đang hỏi Rust. */
const modelInstalled = ref<boolean | null>(null)
const modelSize = ref(0)
const progress = ref<ModelProgress | null>(null)
const downloading = ref(false)
const downloadError = ref<AppError | null>(null)
let listening = false

export function useSidecarStatus() {
  async function init() {
    if (!listening) {
      listening = true
      await on.engineStatus((status) => (engine.value = status))
      await on.modelProgress((value) => (progress.value = value))
    }
    engine.value = await api.engineStatus()
    const status = await api.modelStatus()
    modelSize.value = status.size
    modelInstalled.value = status.current !== null
  }

  async function restart() {
    try {
      await api.startEngine()
    } catch (error) {
      const { code, detail } = toAppError(error)
      if (code === 'model_missing') modelInstalled.value = false
      else engine.value = { state: 'failed', detail: detail ?? code }
    }
  }

  /** Trả về true khi model đã sẵn sàng trên máy. */
  async function download(): Promise<boolean> {
    if (downloading.value) return false
    downloading.value = true
    downloadError.value = null
    try {
      await api.downloadModel()
      modelInstalled.value = true
      await restart()
      return true
    } catch (error) {
      const failure = toAppError(error)
      if (failure.code !== 'cancelled') downloadError.value = failure
      return false
    } finally {
      downloading.value = false
    }
  }

  async function useExisting(path: string) {
    try {
      await api.chooseModel(path)
      if (downloading.value) await api.cancelDownload()
      modelInstalled.value = true
      await restart()
    } catch (error) {
      downloadError.value = toAppError(error)
    }
  }

  return {
    engine,
    modelInstalled,
    modelSize,
    progress,
    downloading,
    downloadError,
    init,
    restart,
    download,
    pause: api.cancelDownload,
    useExisting,
  }
}
