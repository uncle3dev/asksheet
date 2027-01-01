import { language } from '../i18n'
import type { CellValue, ColumnFormat } from './api'

const formats = (locale: string) => ({
  integer: new Intl.NumberFormat(locale, { maximumFractionDigits: 0 }),
  decimal: new Intl.NumberFormat(locale, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
  gigabyte: new Intl.NumberFormat(locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 }),
})
const byLanguage = { vi: formats('vi-VN'), en: formats('en-US') }
const current = () => byLanguage[language.value]

export const formatCount = (value: number) => current().integer.format(value)
/** Giá cho một triệu token, vd 0.28. */
export const formatPrice = (usd: number) => String(Number(usd.toPrecision(3)))
export const formatGb = (bytes: number) => `${current().gigabyte.format(bytes / 1e9)} GB`

export function formatCell(value: CellValue, format: ColumnFormat): string {
  if (value === null) return ''
  if (typeof value === 'boolean') return value ? 'TRUE' : 'FALSE'
  if (typeof value === 'number') {
    if (format === 'integer') return current().integer.format(value)
    if (format === 'decimal') return current().decimal.format(value)
  }
  return String(value)
}
