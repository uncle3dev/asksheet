import { mockIPC } from '@tauri-apps/api/mocks'
import { nextTick } from 'vue'
import { expect, test, vi } from 'vitest'

test('suy nghĩ mặc định bật, tắt thì báo cho Rust và nhớ qua lần mở sau', async () => {
  const sent: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'set_thinking') sent.push((args as { enabled: boolean }).enabled)
  })
  const { thinking, init } = (await import('./useThinking')).useThinking()
  init()
  thinking.value = false
  await nextTick()
  expect(sent).toEqual([true, false])
  vi.resetModules()
  expect((await import('./useThinking')).useThinking().thinking.value).toBe(false)
})
