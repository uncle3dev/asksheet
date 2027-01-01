import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { flushPromises } from '@vue/test-utils'
import { beforeEach, expect, test, vi } from 'vitest'
import type { FileInfo, QueryResult } from '../lib/api'

const file = (name: string): FileInfo => ({ path: `/d/${name}`, name, sheets: [] })
const result = (name: string | null): QueryResult => ({
  sql: 'SELECT 1',
  repaired: false,
  analyzedSheet: null,
  comments: [],
  tables: [],
  trimmedSheets: [],
  file: name ? file(name) : null,
})

let saved: Record<string, Record<string, unknown>>
let reply: (args: Record<string, unknown>) => unknown

/** Trạng thái nằm ở cấp module nên mỗi test nạp lại từ đầu. */
async function setup() {
  vi.resetModules()
  const { useChat } = await import('./useChat')
  const { useFileContext } = await import('./useFileContext')
  const { useChats } = await import('./useChats')
  const { useToast } = await import('./useToast')
  const chats = useChats()
  await chats.init()
  return { chat: useChat(), chats, files: useFileContext(), toasts: useToast().toasts }
}

beforeEach(() => {
  clearMocks()
  saved = {}
  mockIPC((command, args) => {
    const payload = args as Record<string, unknown>
    if (command === 'inspect_file') return file(String(payload.path).split('/').pop()!)
    if (command === 'run_query') return reply(payload)
    if (command === 'export_answer') return file('xuat.xlsx')
    if (command === 'load_chats') return Object.values(structuredClone(saved))
    if (command === 'save_chat') return void (saved[String(payload.id)] = JSON.parse(JSON.stringify(payload.chat)))
    if (command === 'delete_chat') return void delete saved[String(payload.id)]
    if (command === 'plugin:notification|is_permission_granted') return false
    return null
  })
})

test('hỏi chọn file khi đã có kết quả, và thôi hỏi khi đã ghim', async () => {
  const { chat, files } = await setup()
  await files.importFile('/d/goc.xlsx')
  expect(files.active.value?.name).toBe('goc.xlsx')

  reply = () => result('kq1.xlsx')
  await chat.ask('câu 1', files.active.value!)
  expect(files.active.value).toBeNull()

  // Hỏi ngay trong đoạn chat, chọn xong mới chạy.
  const used: unknown[] = []
  reply = ({ path }) => (used.push(path), result('kq1b.xlsx'))
  await chat.ask('hỏi file nào', files.active.value)
  expect(chat.turns.value.at(-1)!.status).toBe('choosing')
  expect(used).toEqual([])
  await chat.choose(chat.turns.value.at(-1)!, 'original')
  expect(used).toEqual(['/d/goc.xlsx'])
  expect(chat.turns.value.at(-1)!.status).toBe('done')
  expect(chat.turns.value.at(-1)!.file?.name).toBe('goc.xlsx')

  // Bỏ câu đang chờ chọn khi hỏi câu mới.
  await chat.ask('bỏ qua', null)
  await chat.ask('câu khác', null)
  expect(chat.turns.value.filter((turn) => turn.status === 'choosing')).toHaveLength(1)

  files.togglePin('latest')
  reply = () => result('kq2.xlsx')
  await chat.ask('câu 2', files.active.value!)
  // Ghim "mới nhất" thì luôn theo file vừa tạo.
  expect(files.active.value?.name).toBe('kq2.xlsx')
  expect(files.original.value?.name).toBe('goc.xlsx')

  await files.importFile('/d/khac.xlsx')
  expect(files.latest.value).toBeNull()
  expect(files.active.value?.name).toBe('khac.xlsx')
})

test('kết quả rỗng không thay thế file mới nhất', async () => {
  const { chat, files } = await setup()
  await files.importFile('/d/goc.xlsx')
  reply = () => result(null)
  await chat.ask('không khớp gì', files.active.value!)
  expect(files.latest.value).toBeNull()
  expect(chat.turns.value[0]!.status).toBe('done')
})

test('đổi file trong lúc chờ thì kết quả cũ không chen vào file mới', async () => {
  const { chat, files } = await setup()
  await files.importFile('/d/goc.xlsx')
  let finish = (_: QueryResult) => {}
  reply = () => new Promise<QueryResult>((resolve) => (finish = resolve))
  const pending = chat.ask('câu dài', files.active.value!)
  await flushPromises()
  expect(chat.running.value).toBe(true)
  await files.importFile('/d/khac.xlsx')
  finish(result('kq.xlsx'))
  await pending
  expect(files.latest.value).toBeNull()
})

test('lỗi hiện tiếng Việt, còn người dùng tự dừng thì không báo lỗi', async () => {
  const { chat, files, toasts } = await setup()
  await files.importFile('/d/goc.xlsx')
  reply = () => Promise.reject({ code: 'cancelled' })
  await chat.ask('a', files.active.value!)
  expect(chat.turns.value[0]!.status).toBe('cancelled')
  expect(toasts.value).toHaveLength(0)

  reply = () => Promise.reject({ code: 'sql_column', params: { name: 'loi_nhuan' }, detail: 'Binder Error' })
  await chat.ask('b', files.active.value!)
  expect(chat.turns.value[1]!.status).toBe('failed')
  expect(toasts.value[0]!.text).toContain('"loi_nhuan"')
  expect(toasts.value[0]!.text).not.toContain('Binder')
})

test('mỗi đoạn chat nhớ file riêng, kết quả về đúng đoạn dù đã chuyển đi', async () => {
  const { chat, chats, files } = await setup()
  await files.importFile('/d/a.xlsx')
  const first = chats.current.value
  let finish = (_: QueryResult) => {}
  reply = () => new Promise<QueryResult>((resolve) => (finish = resolve))
  const pending = chat.ask('câu của A', files.active.value!)
  await flushPromises()

  chats.startNew()
  expect(files.original.value).toBeNull()
  expect(chat.running.value).toBe(false)
  expect(chat.busy.value).toBe(true)
  await files.importFile('/d/b.xlsx')
  finish(result('kq_a.xlsx'))
  await pending
  expect(files.latest.value).toBeNull()

  chats.open(first)
  expect(files.original.value?.name).toBe('a.xlsx')
  expect(files.latest.value?.name).toBe('kq_a.xlsx')
})

test('mở lại app còn nguyên lịch sử, yêu cầu chạy dở được đánh dấu', async () => {
  const before = await setup()
  await before.files.importFile('/d/goc.xlsx')
  reply = () => result('kq.xlsx')
  await before.chat.ask('xong rồi', before.files.active.value!)
  before.files.togglePin('latest')
  reply = () => new Promise(() => {})
  void before.chat.ask('đang dở', before.files.active.value!)
  await flushPromises()

  const after = await setup()
  expect(after.chats.sorted.value).toHaveLength(1)
  after.chats.open(after.chats.sorted.value[0]!)
  expect(after.chat.turns.value.map((turn) => turn.status)).toEqual(['done', 'interrupted'])
  expect(after.chat.busy.value).toBe(false)
  expect(after.files.active.value?.name).toBe('kq.xlsx')
  // Hỏi tiếp trên đoạn chat cũ vẫn chạy và cập nhật giao diện.
  reply = () => result('kq2.xlsx')
  await after.chat.ask('tiếp', after.files.active.value!)
  expect(after.files.latest.value?.name).toBe('kq2.xlsx')

  await after.chats.remove(after.chats.current.value)
  expect(Object.keys(saved)).toHaveLength(0)
  expect(after.files.original.value).toBeNull()
})

test('đoạn chat trống không được lưu', async () => {
  const { chats } = await setup()
  chats.startNew()
  chats.startNew()
  expect(chats.sorted.value).toHaveLength(0)
  expect(Object.keys(saved)).toHaveLength(0)
})

test('gửi kèm câu trước trên cùng file, bỏ qua câu lỗi, phân tích và file khác', async () => {
  const { chat, chats, files } = await setup()
  await files.importFile('/d/goc.xlsx')
  const goc = files.original.value!
  const sent: unknown[] = []
  const answer = (sql: string, extra = {}) => {
    reply = ({ previous }) => (sent.push(previous), { ...result('kq.xlsx'), sql, ...extra })
  }
  answer('SQL 1')
  await chat.ask('câu 1', goc)
  reply = () => Promise.reject({ code: 'sql_failed' })
  await chat.ask('câu lỗi', goc)
  answer('SQL PT', { analyzedSheet: 'S' })
  await chat.ask('phân tích', goc)
  answer('SQL KQ')
  await chat.ask('trên kết quả', file('kq.xlsx'))
  answer('SQL 2')
  await chat.ask('câu 2', goc)
  answer('SQL 3')
  await chat.ask('câu 3', goc)
  expect(sent[0]).toEqual([])
  expect(sent[2]).toEqual([])
  expect(sent[3]).toEqual([{ question: 'câu 1', sql: 'SQL 1' }])
  expect(sent[4]).toEqual([
    { question: 'câu 1', sql: 'SQL 1' },
    { question: 'câu 2', sql: 'SQL 2' },
  ])

  chats.startNew()
  await files.importFile('/d/goc.xlsx')
  answer('SQL 4')
  await chat.ask('đoạn chat khác', files.original.value!)
  expect(sent[5]).toEqual([])
})

test('trả lời trong chat không đổi file mới nhất, bấm xuất thì mới có file', async () => {
  const { chat, chats, files, toasts } = await setup()
  await files.importFile('/d/goc.xlsx')
  const tables = [{ title: null, columns: [], rows: [], rowCount: 3 }]
  reply = () => ({ ...result(null), comments: ['Hà Nội cao nhất.'], tables })
  await chat.ask('chi nhánh nào cao nhất', files.active.value)
  const turn = chat.turns.value[0]!
  expect(turn.status).toBe('done')
  expect(toasts.value.at(-1)!.text).toBe('Hà Nội cao nhất.')
  expect(files.active.value?.name).toBe('goc.xlsx')

  await chat.exportFile(turn)
  expect(turn.result!.file?.name).toBe('xuat.xlsx')
  expect(turn.exporting).toBe(false)
  expect(chats.current.value.latest?.name).toBe('xuat.xlsx')
  expect(JSON.stringify(saved)).toContain('xuat.xlsx')
})

test('gửi kèm kiểu kết quả đang chọn và nhớ qua lần mở sau', async () => {
  const { chat, files } = await setup()
  const { useAnswerMode } = await import('./useAnswerMode')
  await files.importFile('/d/goc.xlsx')
  const modes: unknown[] = []
  reply = ({ mode }) => (modes.push(mode), result(null))
  await chat.ask('câu 1', files.active.value)
  useAnswerMode().mode.value = 'answer'
  await chat.ask('câu 2', files.active.value)
  expect(modes).toEqual(['auto', 'answer'])

  vi.resetModules()
  const again = (await import('./useAnswerMode')).useAnswerMode()
  expect(again.mode.value).toBe('answer')
  localStorage.clear()
})
