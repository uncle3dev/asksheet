import { computed, ref, watch } from 'vue'
import type { FileKind } from '../lib/api'

const KEY = 'asksheet.file-kind'
export const FILE_KINDS: FileKind[] = ['values', 'copy', 'link']

/** Kiểu file Excel sẽ tạo, nhớ qua lần mở sau. */
const kind = ref<FileKind>(FILE_KINDS.find((value) => value === localStorage.getItem(KEY)) ?? 'values')
/** Kiểu công thức chọn lần trước, để bật lại "Có công thức" thì về đúng kiểu đó. */
const lastFormula = ref<FileKind>(kind.value === 'link' ? 'link' : 'copy')
watch(
  kind,
  (value) => {
    localStorage.setItem(KEY, value)
    if (value !== 'values') lastFormula.value = value
  },
  { flush: 'sync' },
)

const hasFormulas = computed({
  get: () => kind.value !== 'values',
  set: (on) => (kind.value = on ? lastFormula.value : 'values'),
})

export const useFileKind = () => ({ kind, hasFormulas })
