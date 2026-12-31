import { mockIPC } from '@tauri-apps/api/mocks'
import { nextTick } from 'vue'
import { expect, test, vi } from 'vitest'

test('suy nghĩ mặc định tắt, kể cả khi bản cũ tự lưu "on"; bật thì báo cho Rust và nhớ qua lần mở sau', async () => {
  localStorage.setItem('asksheet.thinking', 'on')
  const sent: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'set_thinking') sent.push((args as { enabled: boolean }).enabled)
  })
  const { thinking, init } = (await import('./useThinking')).useThinking()
  init()
  thinking.value = true
  await nextTick()
  expect(sent).toEqual([false, true])
  vi.resetModules()
  expect((await import('./useThinking')).useThinking().thinking.value).toBe(true)
})
