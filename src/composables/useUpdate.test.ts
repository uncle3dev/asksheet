import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { beforeEach, expect, test, vi } from 'vitest'

let check: () => unknown
let install: () => unknown

/** Trạng thái nằm ở cấp module nên mỗi test nạp lại từ đầu. */
async function setup() {
  vi.resetModules()
  const { useUpdate } = await import('./useUpdate')
  const { useToast } = await import('./useToast')
  return { update: useUpdate(), toasts: useToast().toasts }
}

beforeEach(() => {
  clearMocks()
  vi.spyOn(console, 'warn').mockImplementation(() => {})
  mockIPC((command) => {
    if (command === 'check_update') return check()
    if (command === 'install_update') return install()
    return null
  })
})

test('có bản mới thì báo; để sau thì ẩn tới khi có bản khác hoặc tự bấm kiểm tra', async () => {
  const { update } = await setup()
  check = () => ({ version: '0.1.5', notes: '- Sửa lỗi (abcdef1)' })
  await update.check(false)
  expect(update.visible.value).toBe(true)

  update.later()
  await update.check(false)
  expect(update.visible.value).toBe(false)
  await update.check(true)
  expect(update.visible.value).toBe(true)

  update.later()
  check = () => ({ version: '0.1.6', notes: '' })
  await update.check(false)
  expect(update.visible.value).toBe(true)
})

test('tự kiểm tra thì im lặng khi mất mạng hay đã mới nhất, tự bấm thì trả lời', async () => {
  const { update, toasts } = await setup()
  check = () => {
    throw { code: 'update_check' }
  }
  await update.check(false)
  expect(toasts.value).toHaveLength(0)
  await update.check(true)
  expect(toasts.value.at(-1)!.kind).toBe('error')

  check = () => null
  await update.check(true)
  expect(toasts.value.at(-1)!.kind).toBe('success')
  expect(update.visible.value).toBe(false)
})

test('cài lỗi thì báo và cho bấm lại, chưa có bản mới thì không cài', async () => {
  const { update, toasts } = await setup()
  const calls = vi.fn()
  install = () => {
    calls()
    throw { code: 'update_install', detail: 'access denied' }
  }
  await update.install()
  expect(calls).not.toHaveBeenCalled()

  check = () => ({ version: '0.1.5', notes: '' })
  await update.check(false)
  await update.install()
  expect(calls).toHaveBeenCalledOnce()
  expect(update.state.value).toBe('idle')
  expect(update.problem.value).toBe('access denied')
  expect(update.visible.value).toBe(true)
  expect(toasts.value.at(-1)!.kind).toBe('error')
})
