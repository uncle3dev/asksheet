// Lớp mỏng quanh Tauri: kiểu dữ liệu khớp với src-tauri/src/commands.rs.
import { invoke } from '@tauri-apps/api/core'
import type { Chat } from '../composables/useChats'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

export interface AppError {
  code: string
  params?: Record<string, string>
  detail?: string
}

export interface SheetInfo {
  name: string
  columns: string[]
  rowCount: number
}

export interface FileInfo {
  path: string
  name: string
  sheets: SheetInfo[]
}

export type CellValue = string | number | boolean | null
export type ColumnFormat = 'plain' | 'integer' | 'decimal' | 'date' | 'datetime'

export interface TablePreview {
  /** Chỉ có khi phân tích ra nhiều bảng. */
  title: string | null
  columns: { name: string; format: ColumnFormat }[]
  /** Chỉ là phần xem trước; dữ liệu đầy đủ nằm trong file Excel. */
  rows: CellValue[][]
  rowCount: number
}

export interface QueryResult {
  sql: string
  repaired: boolean
  /** Có giá trị khi đây là kết quả phân tích. */
  analyzedSheet: string | null
  /** Câu trả lời hoặc nhận xét do AI viết từ bảng số. */
  comments: string[]
  tables: TablePreview[]
  /** Sheet đã bị bỏ dòng tổng cộng trước khi tính. */
  trimmedSheets: string[]
  /** Sheet đã lấy số liệu, khi file có nhiều Sheet. Đoạn chat lưu từ bản cũ không có trường này. */
  sourceSheets?: string[]
  /** null khi trả lời ngay trong chat; người dùng vẫn xuất ra sau được. */
  file: FileInfo | null
}

/** Câu đã hỏi trước đó, để AI hiểu các câu nối tiếp như "cho thêm nhân viên". */
export interface PreviousQuestion {
  question: string
  sql: string
}

export interface ModelStatus {
  /** Dung lượng của model app sẽ tải. */
  size: number
  current: { name: string; size: number; path: string; source: string | null; chosen: boolean } | null
}

export type EngineStatus = { state: 'stopped' | 'starting' | 'ready' } | { state: 'failed'; detail: string }
export interface EngineReport {
  /** null khi AI chưa chạy; gpu là null khi AI chạy bằng CPU. */
  device: { gpu: string | null; gpu_problem: string | null } | null
  /** Số token mỗi giây của lần đo gần nhất. */
  speed: { read: number; write: number } | null
  /** Báo cáo kỹ thuật, không có câu hỏi hay dữ liệu trong file. */
  text: string
}

/** auto: app và AI tự chọn; answer: chỉ trả lời; file: vừa trả lời vừa tạo file. */
export type AnswerMode = 'auto' | 'answer' | 'file'

export type Step = 'reading' | 'thinking' | 'repairing' | 'querying' | 'calculating' | 'commenting' | 'exporting'

export interface ModelProgress {
  phase: 'downloading' | 'reconnecting' | 'verifying'
  done: number
  total: number
}

export interface AvailableUpdate {
  version: string
  /** Danh sách thay đổi dạng Markdown. */
  notes: string
}

export const api = {
  checkUpdate: () => invoke<AvailableUpdate | null>('check_update'),
  installUpdate: () => invoke<void>('install_update'),
  engineStatus: () => invoke<EngineStatus>('engine_status'),
  startEngine: () => invoke<void>('start_engine'),
  engineReport: () => invoke<EngineReport>('engine_report'),
  measureSpeed: () => invoke<void>('measure_speed'),
  modelStatus: () => invoke<ModelStatus>('model_status'),
  downloadModel: () => invoke<void>('download_model'),
  cancelDownload: () => invoke<void>('cancel_download'),
  chooseModel: (path: string) => invoke<void>('choose_model', { path }),
  useDefaultModel: () => invoke<void>('use_default_model'),
  inspectFile: (path: string) => invoke<FileInfo>('inspect_file', { path }),
  runQuery: (taskId: string, path: string, question: string, previous: PreviousQuestion[], mode: AnswerMode) =>
    invoke<QueryResult>('run_query', { taskId, path, question, previous, mode }),
  exportAnswer: (path: string, question: string, result: QueryResult) =>
    invoke<FileInfo>('export_answer', {
      path,
      question,
      sql: result.sql,
      comments: result.comments,
      analyzed: result.analyzedSheet !== null,
    }),
  cancelQuery: () => invoke<void>('cancel_query'),
  openFile: (path: string) => invoke<void>('open_file', { path }),
  setLanguage: (language: string) => invoke<void>('set_language', { language }),
  setThinking: (enabled: boolean) => invoke<void>('set_thinking', { enabled }),
  loadChats: () => invoke<Chat[]>('load_chats'),
  saveChat: (chat: Chat) => invoke<void>('save_chat', { id: chat.id, chat }),
  deleteChat: (id: string) => invoke<void>('delete_chat', { id }),
  revealFile: (path: string) => invoke<void>('reveal_file', { path }),
}

export const on = {
  updateProgress: (handler: (progress: { done: number; total: number | null }) => void): Promise<UnlistenFn> =>
    listen<{ done: number; total: number | null }>('update-progress', (event) => handler(event.payload)),
  engineStatus: (handler: (status: EngineStatus) => void): Promise<UnlistenFn> =>
    listen<EngineStatus>('engine-status', (event) => handler(event.payload)),
  modelProgress: (handler: (progress: ModelProgress) => void): Promise<UnlistenFn> =>
    listen<ModelProgress>('model-progress', (event) => handler(event.payload)),
  taskProgress: (handler: (progress: { taskId: string; step: Step }) => void): Promise<UnlistenFn> =>
    listen<{ taskId: string; step: Step }>('task-progress', (event) => handler(event.payload)),
}

/** Lỗi từ Rust đã có `code`; mọi thứ khác gom về lỗi chung. */
export function toAppError(error: unknown): AppError {
  if (typeof error === 'object' && error !== null && 'code' in error) return error as AppError
  return { code: 'internal', detail: String(error) }
}
