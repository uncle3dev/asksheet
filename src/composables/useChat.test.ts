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
let inspectError: unknown
let reply: (args: Record<string, unknown>) => unknown
let exported: unknown[]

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
  inspectError = null
  exported = []
  localStorage.removeItem('asksheet.file-kind')
  mockIPC((command, args) => {
    const payload = args as Record<string, unknown>
    if (command === 'inspect_file' && inspectError) return Promise.reject(inspectError)
    if (command === 'inspect_file') return file(String(payload.path).split('/').pop()!)
    if (command === 'run_query') return reply(payload)
    if (command === 'export_answer') return (exported.push(payload.fileKind), { ...file('xuat.xlsx'), kind: 'copy' })
    if (command === 'load_chats') return Object.values(structuredClone(saved))
    if (command === 'save_chat') return void (saved[String(payload.id)] = JSON.parse(JSON.stringify(payload.chat)))
    if (command === 'delete_chat') return void delete saved[String(payload.id)]
    if (command === 'plugin:notification|is_permission_granted') return false
    return null
  })
})

test('đoạn chat luôn theo file đã chọn, có kết quả mới cũng không đổi', async () => {
  const { chat, files } = await setup()
  await files.importFile('/d/goc.xlsx')
  const used: unknown[] = []
  reply = ({ path }) => (used.push(path), result('kq.xlsx'))
  await chat.ask('câu 1')
  await chat.ask('câu 2')
  expect(files.file.value?.name).toBe('goc.xlsx')

  // Người dùng tự đổi sang file kết quả; câu cũ vẫn ghi đúng file của nó.
  await files.importFile('/d/kq.xlsx')
  await chat.ask('câu 3')
  expect(used).toEqual(['/d/goc.xlsx', '/d/goc.xlsx', '/d/kq.xlsx'])
  expect(chat.turns.value.map((turn) => turn.file?.name)).toEqual(['goc.xlsx', 'goc.xlsx', 'kq.xlsx'])
})

test('chưa có file thì không hỏi, chọn file lỗi thì giữ file cũ', async () => {
  const { chat, files, toasts } = await setup()
  await chat.ask('chưa có file')
  expect(chat.turns.value).toHaveLength(0)

  await files.importFile('/d/goc.xlsx')
  inspectError = { code: 'open_failed' }
  expect(await files.importFile('/d/hong.xlsx')).toBe(false)
  expect(files.file.value?.name).toBe('goc.xlsx')
  expect(toasts.value).toHaveLength(1)
})

test('đổi file trong lúc chờ thì câu đang chạy vẫn xong trên file cũ', async () => {
  const { chat, files } = await setup()
  await files.importFile('/d/goc.xlsx')
  let finish = (_: QueryResult) => {}
  reply = () => new Promise<QueryResult>((resolve) => (finish = resolve))
  const pending = chat.ask('câu dài')
  await flushPromises()
  expect(chat.running.value).toBe(true)
  await files.importFile('/d/khac.xlsx')
  finish(result('kq.xlsx'))
  await pending
  expect(files.file.value?.name).toBe('khac.xlsx')
  expect(chat.turns.value[0]!.file?.name).toBe('goc.xlsx')
  expect(chat.turns.value[0]!.result?.file?.name).toBe('kq.xlsx')
})

test('mở được đoạn chat lưu từ bản cũ có file gốc và kết quả mới nhất', async () => {
  const old = (id: string, pinned: string | null) => ({
    id,
    updatedAt: 1,
    original: file('goc.xlsx'),
    latest: file('kq.xlsx'),
    pinned,
    turns: [{ id: 't', question: 'q', file: null, status: 'choosing', step: 'reading' }],
  })
  saved = { a: old('a', null), b: old('b', 'latest'), c: old('c', 'original') }
  const { chats, files, chat } = await setup()
  const names = ['a', 'b', 'c'].map((id) => {
    chats.open(chats.chats.value.find((item) => item.id === id)!)
    return files.file.value?.name
  })
  expect(names).toEqual(['goc.xlsx', 'kq.xlsx', 'goc.xlsx'])
  expect(chat.turns.value[0]!.status).toBe('interrupted')
  await chats.save(chats.current.value)
  expect(Object.keys(saved.c!)).not.toContain('original')
})

test('lỗi hiện tiếng Việt, còn người dùng tự dừng thì không báo lỗi', async () => {
  const { chat, files, toasts } = await setup()
  await files.importFile('/d/goc.xlsx')
  reply = () => Promise.reject({ code: 'cancelled' })
  await chat.ask('a')
  expect(chat.turns.value[0]!.status).toBe('cancelled')
  expect(toasts.value).toHaveLength(0)

  reply = () => Promise.reject({ code: 'sql_column', params: { name: 'loi_nhuan' }, detail: 'Binder Error' })
  await chat.ask('b')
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
  const pending = chat.ask('câu của A')
  await flushPromises()

  chats.startNew()
  expect(files.file.value).toBeNull()
  expect(chat.running.value).toBe(false)
  expect(chat.busy.value).toBe(true)
  await files.importFile('/d/b.xlsx')
  finish(result('kq_a.xlsx'))
  await pending
  expect(files.file.value?.name).toBe('b.xlsx')
  expect(chat.turns.value).toHaveLength(0)

  chats.open(first)
  expect(files.file.value?.name).toBe('a.xlsx')
  expect(chat.turns.value[0]!.result?.file?.name).toBe('kq_a.xlsx')
})

test('mở lại app còn nguyên lịch sử, yêu cầu chạy dở được đánh dấu', async () => {
  const before = await setup()
  await before.files.importFile('/d/goc.xlsx')
  reply = () => result('kq.xlsx')
  await before.chat.ask('xong rồi')
  reply = () => new Promise(() => {})
  void before.chat.ask('đang dở')
  await flushPromises()

  const after = await setup()
  expect(after.chats.sorted.value).toHaveLength(1)
  after.chats.open(after.chats.sorted.value[0]!)
  expect(after.chat.turns.value.map((turn) => turn.status)).toEqual(['done', 'interrupted'])
  expect(after.chat.busy.value).toBe(false)
  expect(after.files.file.value?.name).toBe('goc.xlsx')
  // Hỏi tiếp trên đoạn chat cũ vẫn chạy và cập nhật giao diện.
  reply = () => result('kq2.xlsx')
  await after.chat.ask('tiếp')
  expect(after.chat.turns.value.at(-1)!.result?.file?.name).toBe('kq2.xlsx')

  await after.chats.remove(after.chats.current.value)
  expect(Object.keys(saved)).toHaveLength(0)
  expect(after.files.file.value).toBeNull()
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
  const sent: unknown[] = []
  const answer = (sql: string, extra = {}) => {
    reply = ({ previous }) => (sent.push(previous), { ...result('kq.xlsx'), sql, ...extra })
  }
  answer('SQL 1')
  await chat.ask('câu 1')
  reply = () => Promise.reject({ code: 'sql_failed' })
  await chat.ask('câu lỗi')
  answer('SQL PT', { analyzedSheet: 'S' })
  await chat.ask('phân tích')
  answer('SQL KQ')
  await files.importFile('/d/kq.xlsx')
  await chat.ask('trên kết quả')
  await files.importFile('/d/goc.xlsx')
  answer('SQL 2')
  await chat.ask('câu 2')
  answer('SQL 3')
  await chat.ask('câu 3')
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
  await chat.ask('đoạn chat khác')
  expect(sent[5]).toEqual([])
})

test('trả lời trong chat không tạo file, bấm xuất thì mới có file', async () => {
  const { chat, files, toasts } = await setup()
  await files.importFile('/d/goc.xlsx')
  const tables = [{ title: null, columns: [], rows: [], rowCount: 3 }]
  reply = () => ({ ...result(null), comments: ['Hà Nội cao nhất.'], tables })
  await chat.ask('chi nhánh nào cao nhất')
  const turn = chat.turns.value[0]!
  expect(turn.status).toBe('done')
  expect(toasts.value.at(-1)!.text).toBe('Hà Nội cao nhất.')

  await chat.exportFile(turn)
  expect(turn.result!.file?.name).toBe('xuat.xlsx')
  expect(turn.exporting).toBe(false)
  expect(files.file.value?.name).toBe('goc.xlsx')
  expect(JSON.stringify(saved)).toContain('xuat.xlsx')
})

test('gửi kèm kiểu kết quả đang chọn và nhớ qua lần mở sau', async () => {
  const { chat, files } = await setup()
  const { useAnswerMode } = await import('./useAnswerMode')
  await files.importFile('/d/goc.xlsx')
  const modes: unknown[] = []
  reply = ({ mode }) => (modes.push(mode), result(null))
  await chat.ask('câu 1')
  useAnswerMode().mode.value = 'answer'
  await chat.ask('câu 2')
  expect(modes).toEqual(['auto', 'answer'])

  vi.resetModules()
  const again = (await import('./useAnswerMode')).useAnswerMode()
  expect(again.mode.value).toBe('answer')
  localStorage.clear()
})

test('xuất file theo kiểu đã chọn, xuất lại được kiểu khác và nhớ cho lần sau', async () => {
  const { chat, files } = await setup()
  const { useFileKind } = await import('./useFileKind')
  const { kind, hasFormulas } = useFileKind()
  await files.importFile('/d/goc.xlsx')
  let asked: unknown
  reply = ({ fileKind }) => ((asked = fileKind), result(null))
  await chat.ask('câu 1')
  expect(asked).toBe('values')

  const turn = chat.turns.value[0]!
  hasFormulas.value = true
  expect(kind.value).toBe('copy')
  await chat.exportFile(turn)
  kind.value = 'link'
  await chat.exportFile(turn)
  expect(exported).toEqual(['copy', 'link'])
  // App chỉ làm được bản chép: giao diện dựa vào hai giá trị này để báo.
  expect([turn.wantedKind, turn.result?.file?.kind]).toEqual(['link', 'copy'])

  hasFormulas.value = false
  hasFormulas.value = true
  expect(kind.value).toBe('link')
  expect(localStorage.getItem('asksheet.file-kind')).toBe('link')
})
