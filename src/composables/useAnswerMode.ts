import { ref, watch } from 'vue'
import type { AnswerMode } from '../lib/api'

const KEY = 'asksheet.answer-mode'
export const ANSWER_MODES: AnswerMode[] = ['auto', 'answer', 'file']

const saved = ANSWER_MODES.find((mode) => mode === localStorage.getItem(KEY))
/** Kiểu trả lời chọn dưới khung chat, nhớ qua lần mở sau. */
const mode = ref<AnswerMode>(saved ?? 'auto')
watch(mode, (value) => localStorage.setItem(KEY, value))

export const useAnswerMode = () => ({ mode })
