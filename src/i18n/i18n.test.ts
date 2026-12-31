import { mockIPC } from '@tauri-apps/api/mocks'
import { readdirSync, readFileSync } from 'node:fs'
import { nextTick } from 'vue'
import { beforeEach, expect, test } from 'vitest'
import { formatCell } from '../lib/format'
import { errorText, initLanguage, language, LANGUAGES, t } from '.'
import { en, enErrors } from './en'
import { vi, viErrors } from './vi'

beforeEach(() => {
  language.value = 'vi'
})

test('mọi mã lỗi phía Rust đều có câu chữ ở cả hai ngôn ngữ', () => {
  const dir = 'src-tauri/src'
  const source = readdirSync(dir)
    .map((name) => readFileSync(`${dir}/${name}`, 'utf8').split('#[cfg(test)]')[0])
    .join('\n')
  const codes = new Set([...source.matchAll(/AppError::(?:new|io)\(\s*"([a-z_]+)"/g)].map((match) => match[1]!))
  for (const extra of ['file_missing', 'file_locked', 'file_permission', 'file_password', 'disk_full', 'prompt_too_long'])
    codes.add(extra)
  expect(codes.size).toBeGreaterThan(20)
  for (const { code: chosen } of LANGUAGES) {
    language.value = chosen
    const fallback = errorText({ code: 'internal' })
    const missing = [...codes].filter((code) => code !== 'internal' && errorText({ code }) === fallback)
    expect(missing).toEqual([])
  }
  expect(Object.keys(enErrors).sort()).toEqual(Object.keys(viErrors).sort())
})

/** Mọi câu chữ, kể cả câu tạo từ hàm. */
function texts(value: unknown): string[] {
  if (typeof value === 'function') return [String(value(...[['A'], ['B']].slice(0, value.length)))]
  if (typeof value === 'object' && value !== null) return Object.values(value).flatMap(texts)
  return [String(value)]
}

test('bản tiếng Anh đủ câu và không sót chữ tiếng Việt', () => {
  const english = [...texts(en), ...Object.values(enErrors).map((e) => (typeof e === 'function' ? e({ name: 'A', reason: 'B' }) : e))]
  expect(texts(en).length).toBe(texts(vi).length)
  expect(english.filter((text) => /[À-ỹ]/.test(text) || text.trim() === '')).toEqual([])
})

test('đổi ngôn ngữ: chữ, cách viết số, phía Rust và lần mở sau', async () => {
  const sent: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'set_language') sent.push((args as { language: string }).language)
  })
  initLanguage()
  expect(t.settings.title).toBe('Cài đặt')
  expect(formatCell(1234.5, 'decimal')).toBe('1.234,50')
  language.value = 'en'
  await nextTick()
  expect(t.settings.title).toBe('Settings')
  expect(formatCell(1234.5, 'decimal')).toBe('1,234.50')
  expect(sent).toEqual(['vi', 'en'])
  expect(localStorage.getItem('asksheet.language')).toBe('en')
  expect(document.documentElement.lang).toBe('en')
})
