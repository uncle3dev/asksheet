import { mockIPC, mockWindows } from '@tauri-apps/api/mocks'
import { nextTick } from 'vue'
import { expect, test, vi } from 'vitest'

test('zoom bằng phím tắt, có giới hạn, và nhớ qua lần mở sau', async () => {
  const zooms: unknown[] = []
  mockWindows('main')
  mockIPC((command, args) => {
    if (command === 'plugin:webview|set_webview_zoom') zooms.push((args as { value: number }).value)
  })
  localStorage.setItem('asksheet.appearance', '{"zoom":9999,"font":"x"}')
  const { useAppearance } = await import('./useAppearance')
  const { appearance, set, init } = useAppearance()
  expect({ ...appearance }).toEqual({ zoom: 200, font: 100 })
  init()

  const press = (key: string) => window.dispatchEvent(new KeyboardEvent('keydown', { key, metaKey: true }))
  press('0')
  press('=')
  set('font', 130)
  await nextTick()
  expect({ ...appearance }).toEqual({ zoom: 110, font: 130 })
  expect(zooms.at(-1)).toBe(1.1)
  expect(document.documentElement.style.getPropertyValue('--text-scale')).toBe('1.3')

  vi.resetModules()
  const again = await import('./useAppearance')
  expect({ ...again.useAppearance().appearance }).toEqual({ zoom: 110, font: 130 })
})
