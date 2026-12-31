import { getCurrentWebview } from '@tauri-apps/api/webview'
import { reactive, watch } from 'vue'

export const ZOOM = { min: 70, max: 200, step: 10, default: 100 }
export const FONT = { min: 80, max: 160, step: 10, default: 100 }
const KEY = 'asksheet.appearance'

type Range = typeof ZOOM
const clamp = (value: unknown, range: Range) =>
  typeof value === 'number' && Number.isFinite(value) ? Math.min(range.max, Math.max(range.min, value)) : range.default

function load() {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? '{}')
    return { zoom: clamp(saved.zoom, ZOOM), font: clamp(saved.font, FONT) }
  } catch {
    return { zoom: ZOOM.default, font: FONT.default }
  }
}

/** Phần trăm. `zoom` phóng cả giao diện, `font` chỉ đổi cỡ chữ. */
const appearance = reactive(load())

export function useAppearance() {
  const set = (key: 'zoom' | 'font', value: number) => {
    appearance[key] = clamp(value, key === 'zoom' ? ZOOM : FONT)
  }

  function onKey(event: KeyboardEvent) {
    if (!(event.metaKey || event.ctrlKey) || event.altKey) return
    const step = { '+': ZOOM.step, '=': ZOOM.step, '-': -ZOOM.step }[event.key]
    if (step === undefined && event.key !== '0') return
    event.preventDefault()
    set('zoom', step === undefined ? ZOOM.default : appearance.zoom + step)
  }

  /** Gọi một lần khi mở app. */
  function init() {
    watch(
      appearance,
      ({ zoom, font }) => {
        localStorage.setItem(KEY, JSON.stringify({ zoom, font }))
        document.documentElement.style.setProperty('--text-scale', String(font / 100))
        getCurrentWebview()
          .setZoom(zoom / 100)
          .catch((error) => console.warn('Không đổi được zoom', error))
      },
      { immediate: true },
    )
    window.addEventListener('keydown', onKey)
  }

  return { appearance, set, init }
}
