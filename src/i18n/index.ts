import { ref, watch } from 'vue'
import { api, type AppError } from '../lib/api'
import { en, enErrors } from './en'
import { vi, viErrors, type Messages } from './vi'

export type Language = 'vi' | 'en'
export const LANGUAGES: { code: Language; name: string }[] = [
  { code: 'vi', name: 'Tiếng Việt' },
  { code: 'en', name: 'English' },
]
const KEY = 'asksheet.language'
const texts = { vi: { messages: vi, errors: viErrors }, en: { messages: en, errors: enErrors } }

export const language = ref<Language>(localStorage.getItem(KEY) === 'en' ? 'en' : 'vi')

/** Câu chữ theo ngôn ngữ đang chọn. Đọc trong template hoặc computed thì tự đổi theo. */
export const t = new Proxy({} as Messages, {
  get: (_, key) => texts[language.value].messages[key as keyof Messages],
})

export function errorText(error: AppError): string {
  const { errors } = texts[language.value]
  const text = errors[error.code] ?? errors.internal!
  return typeof text === 'function' ? text(error.params ?? {}) : text
}

/** Gọi một lần khi mở app. Phía Rust cần ngôn ngữ cho menu, nhận xét và tên cột tự đặt. */
export function initLanguage() {
  watch(
    language,
    (code) => {
      localStorage.setItem(KEY, code)
      document.documentElement.lang = code
      api.setLanguage(code).catch((error) => console.warn('set_language', error))
    },
    { immediate: true },
  )
}
