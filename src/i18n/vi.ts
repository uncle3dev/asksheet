// Toàn bộ câu chữ tiếng Việt trên giao diện; bản tiếng Anh ở en.ts.
// Riêng menu macOS nằm ở src-tauri/src/menu.rs, prompt cho AI ở src-tauri/src/llm.rs.
import type { Step } from '../lib/api'

export const vi = {
  appName: 'AskSheet',

  engine: {
    starting: 'Đang khởi động AI…',
    ready: 'AI sẵn sàng',
    stopped: 'AI chưa chạy',
    failed: 'AI gặp lỗi',
    restart: 'Khởi động lại',
  },

  setup: {
    title: 'Chuẩn bị AI cho lần dùng đầu tiên',
    intro: (size: string) =>
      `AskSheet đang tải bộ não AI (${size}) về máy. Chỉ cần tải một lần, sau đó dùng được cả khi không có mạng. Dữ liệu Excel của bạn không bao giờ rời khỏi máy.`,
    downloading: 'Đang tải về máy…',
    reconnecting: 'Mất kết nối, đang thử lại…',
    verifying: 'Đang kiểm tra file vừa tải…',
    paused: 'Đã tạm dừng. Lần sau sẽ tải tiếp từ chỗ này.',
    progress: (done: string, total: string) => `${done} / ${total}`,
    remaining: (minutes: number) => (minutes <= 1 ? 'Còn khoảng 1 phút' : `Còn khoảng ${minutes} phút`),
    pause: 'Tạm dừng',
    resume: 'Tải tiếp',
    retry: 'Thử lại',
    chooseFile: 'Tôi đã có sẵn file .gguf',
    chooseTitle: 'Chọn file model .gguf',
  },

  sidebar: {
    label: 'Lịch sử chat',
    newChat: 'Đoạn chat mới',
    untitled: 'Đoạn chat mới',
    today: 'Hôm nay',
    yesterday: 'Hôm qua',
    earlier: 'Trước đó',
    empty: 'Các đoạn chat của bạn sẽ hiện ở đây.',
    show: 'Hiện lịch sử chat',
    hide: 'Ẩn lịch sử chat',
    remove: 'Xoá đoạn chat',
    confirmRemove: 'Bấm lần nữa để xoá. File Excel vẫn được giữ nguyên',
    confirmShort: 'Xoá?',
  },

  empty: {
    title: 'Bạn muốn làm gì với file Excel?',
    intro: 'Kéo thả file Excel hoặc CSV vào đây, rồi gõ yêu cầu bằng tiếng Việt như đang nhắn cho đồng nghiệp.',
    choose: 'Chọn file Excel',
    examplesTitle: 'Thử một yêu cầu:',
    examples: [
      'Tổng doanh thu tháng 12 theo từng chi nhánh',
      'Lọc bỏ dòng trống và các dòng bị trùng',
      'Phân tích doanh thu giúp tôi',
    ],
  },

  file: {
    dropHere: 'Thả file Excel hoặc CSV vào đây',
    chooseTitle: 'Chọn file Excel hoặc CSV',
    filterName: 'File Excel, CSV',
    attach: 'Chọn file Excel',
    reading: 'Đang đọc file…',
    original: 'File gốc',
    latest: 'Kết quả mới nhất',
    pin: 'Ghim: luôn dùng file này',
    unpin: 'Đang ghim. Bấm để bỏ ghim',
    summary: (sheets: number, rows: string) => `${sheets} Sheet, ${rows} dòng`,
    onlyFirst: 'Mỗi lần chỉ xử lý một file, đã lấy file đầu tiên.',
  },

  composer: {
    placeholder: 'Nhập yêu cầu, ví dụ: Tổng doanh thu theo chi nhánh…',
    placeholderNoFile: 'Chọn hoặc kéo thả file Excel trước nhé…',
    send: 'Gửi',
    stop: 'Dừng',
    busyElsewhere: 'Đang xử lý ở một đoạn chat khác',
    hint: 'Enter để gửi, Shift + Enter để xuống dòng',
    thinkingOn: 'Thinking: bật',
    thinkingOff: 'Thinking: tắt',
    mode: 'Kiểu kết quả',
    modes: { auto: 'Tự động', answer: 'Chỉ phân tích', file: 'Phân tích + tạo file' },
    modeHints: {
      auto: 'AI tự chọn theo câu hỏi',
      answer: 'Phân tích ngay trong chat, không tạo file Excel',
      file: 'Phân tích trong chat và tạo luôn file Excel',
    },
  },

  picker: {
    title: 'Bạn muốn xử lý trên file nào?',
    original: 'File import ban đầu',
    latest: 'File kết quả mới nhất',
    pinTip: 'Để lần sau không hỏi lại, bấm ghim một file ở ô nhập bên dưới.',
  },

  settings: {
    title: 'Cài đặt',
    language: 'Ngôn ngữ',
    zoom: 'Phóng to giao diện',
    zoomHint: 'Phím tắt: Ctrl hoặc ⌘ cùng với +, -, 0',
    font: 'Cỡ chữ',
    fontHint: 'Chỉ đổi cỡ chữ, giữ nguyên bố cục',
    increase: (label: string) => `Tăng: ${label}`,
    decrease: (label: string) => `Giảm: ${label}`,
    reset: 'Về cỡ mặc định',
    model: 'Model AI',
    thinking: 'Suy nghĩ trước khi trả lời',
    thinkingHint: 'Khi bật, AI cân nhắc kỹ hơn nhưng trả lời chậm hơn nhiều.',
    modelName: 'Tên',
    modelSize: 'Dung lượng',
    modelSource: 'Nguồn tải',
    modelLocal: 'File có sẵn trên máy',
    modelPath: 'Nơi lưu',
    modelChange: 'Chọn file .gguf khác',
    modelDefault: 'Dùng lại model mặc định',
    modelHint: 'AskSheet được kiểm tra với Gemma 4 E4B. Model khác có thể trả lời kém chính xác hơn hoặc cần nhiều RAM hơn.',
  },

  update: {
    available: (version: string) => `Đã có bản mới ${version}`,
    install: 'Cập nhật',
    later: 'Để sau',
    whatsNew: 'Có gì mới',
    waiting: 'Đợi việc đang chạy xong rồi cập nhật.',
    downloading: (percent: string) => `Đang tải bản mới… ${percent}`,
    installing: 'Đang cài đặt, app sẽ tự mở lại…',
    current: (version: string) => `Phiên bản ${version}`,
    check: 'Kiểm tra bản mới',
    checking: 'Đang kiểm tra…',
    upToDate: 'Bạn đang dùng bản mới nhất.',
  },

  steps: {
    reading: 'Đang đọc file & phân tích cấu trúc…',
    thinking: 'Đang suy luận câu lệnh SQL (AI)…',
    repairing: 'Câu SQL chưa đúng, AI đang tự sửa lại…',
    querying: 'Đang chạy DuckDB & lọc dữ liệu…',
    calculating: 'Đang tính các bảng tổng hợp…',
    commenting: 'AI đang đọc kết quả & viết câu trả lời…',
    exporting: 'Đang xuất file Excel mới…',
    waitingEngine: 'AI đang khởi động, yêu cầu sẽ chạy ngay khi sẵn sàng.',
  } satisfies Record<Step | 'waitingEngine', string>,

  result: {
    done: (rows: string) => `Xong, có ${rows} dòng kết quả.`,
    analyzed: (sheet: string) => `Phân tích Sheet "${sheet}"`,
    aiNote: 'Bảng số do app tính trực tiếp từ file. Nhận xét do AI viết, bạn nên đọc lại trước khi dùng.',
    empty: 'Không có dòng nào khớp với yêu cầu, nên không tạo file mới. Bạn thử diễn đạt lại hoặc nới điều kiện lọc nhé.',
    answerNote: 'Số trong bảng do app tính trực tiếp từ file. Phần chữ do AI viết, bạn nên đối chiếu với bảng.',
    exportFile: 'Xuất ra Excel',
    exporting: 'Đang xuất…',
    sources: (sheets: string[]) => `Lấy từ Sheet ${sheets.map((name) => `"${name}"`).join(', ')}.`,
    trimmed: (sheets: string[]) =>
      `Đã bỏ dòng tổng cộng ở cuối Sheet ${sheets.map((name) => `"${name}"`).join(', ')} để không bị cộng hai lần.`,
    repaired: 'AI đã tự sửa câu SQL một lần.',
    previewNoFile: (shown: string, total: string) =>
      `Đang hiện ${shown} trên ${total} dòng. Bấm "Xuất ra Excel" để có đầy đủ.`,
    preview: (shown: string, total: string) => `Đang hiện ${shown} trên ${total} dòng. File Excel có đầy đủ.`,
    open: 'Mở file',
    reveal: 'Mở thư mục',
    showSql: 'Xem SQL đã chạy',
    cancelled: 'Đã dừng theo yêu cầu của bạn.',
    interrupted: 'Yêu cầu này chưa chạy xong vì app đã đóng. Bạn gửi lại nhé.',
    onFile: (name: string) => `Trên file ${name}`,
  },

  notify: {
    doneTitle: 'Đã xử lý xong',
    doneBody: (file: string) => `Đã tạo file ${file}`,
    emptyBody: 'Không có dòng nào khớp với yêu cầu.',
    answered: 'Đã có câu trả lời.',
    errorTitle: 'Chưa xử lý được',
    modelReady: 'AI đã tải xong, bạn có thể bắt đầu dùng AskSheet.',
  },

  technical: 'Chi tiết kỹ thuật',
  close: 'Đóng',
}

export type Messages = typeof vi
export type ErrorTexts = Record<string, string | ((params: Record<string, string>) => string)>

export const viErrors: ErrorTexts = {
  update_off: 'Bản này chưa bật tự cập nhật. Bạn xem bản mới ở trang Releases của AskSheet trên GitHub nhé.',
  update_check: 'Chưa kiểm tra được bản mới. Bạn xem lại kết nối mạng rồi thử lại nhé.',
  update_download: 'Chưa tải được bản mới. Bạn xem lại kết nối mạng rồi thử lại nhé.',
  update_install: 'Chưa cài được bản mới, app vẫn giữ bản đang dùng. Bạn thử lại nhé.',
  file_missing: 'Không tìm thấy file. Có thể file đã bị đổi tên, di chuyển hoặc xoá.',
  file_unsupported: 'AskSheet chỉ đọc được file Excel (.xlsx, .xls, .xlsm, .xlsb) và file .csv.',
  file_read: 'Không đọc được file này. Bạn thử mở bằng Excel rồi lưu lại dưới dạng .xlsx nhé.',
  file_locked: 'File đang được chương trình khác sử dụng. Bạn đóng file trong Excel rồi thử lại nhé.',
  file_permission: 'AskSheet không có quyền truy cập file hoặc thư mục này.',
  file_password: 'File đang được đặt mật khẩu. Bạn gỡ mật khẩu trong Excel rồi thử lại nhé.',
  file_empty: 'File không có dữ liệu.',
  load_failed: 'Không nạp được dữ liệu từ file.',
  model_missing: 'Chưa có model AI trên máy.',
  model_invalid: 'File này không phải model .gguf hợp lệ.',
  download_failed: 'Không tải được model AI. Bạn kiểm tra kết nối mạng rồi thử lại, phần đã tải vẫn được giữ.',
  download_disk: 'Không ghi được model AI vào ổ đĩa.',
  download_corrupt: 'File tải về bị lỗi nên đã được xoá. Bạn bấm thử lại để tải lại từ đầu.',
  disk_full: 'Ổ đĩa đã đầy. Bạn dọn bớt dung lượng rồi thử lại nhé.',
  engine_failed: 'AI không khởi động được. Bạn thử bấm "Khởi động lại", hoặc đóng bớt ứng dụng khác để giải phóng RAM.',
  engine_stopped: 'AI chưa chạy. Bạn bấm "Khởi động lại" ở góc trên nhé.',
  llm_failed: 'AI không trả lời được yêu cầu này. Bạn thử lại nhé.',
  prompt_too_long: 'Sheet cần dùng có quá nhiều cột nên AI không đọc hết được. Bạn thử bỏ bớt cột không cần rồi hỏi lại nhé.',
  cannot_answer: ({ reason }) =>
    `AI chưa tìm được dữ liệu phù hợp trong file${reason ? `: ${reason.replace(/\.$/, '')}` : ''}. Bạn thử nêu rõ tên cột và con số cần tính nhé.`,
  sql_column: ({ name }) =>
    `AI đã dùng một cột không có trong file${name ? ` ("${name}")` : ''}. Bạn thử ghi rõ tên cột như trong Excel nhé.`,
  sql_table: 'AI đã dùng một Sheet không có trong file. Bạn thử ghi rõ tên Sheet nhé.',
  sql_conversion: 'Có cột chứa lẫn chữ và số (hoặc ngày sai định dạng) nên không tính được. Bạn kiểm tra lại cột đó trong Excel nhé.',
  sql_failed: 'AI chưa viết được câu SQL đúng cho yêu cầu này. Bạn thử diễn đạt cụ thể hơn nhé.',
  too_many_rows: 'Kết quả vượt quá 1.048.575 dòng, nhiều hơn một Sheet Excel chứa được. Bạn thêm điều kiện lọc nhé.',
  out_of_memory: 'Dữ liệu quá lớn so với bộ nhớ của máy. Bạn thử lọc bớt dữ liệu trước nhé.',
  export_failed: 'Không ghi được file Excel kết quả.',
  open_failed: 'Không mở được file.',
  cancelled: 'Đã dừng theo yêu cầu của bạn.',
  busy: 'AskSheet đang xử lý một yêu cầu khác, bạn đợi một chút nhé.',
  history_failed: 'Không lưu được lịch sử chat.',
  internal: 'Có lỗi ngoài dự kiến. Bạn thử lại nhé.',
}
