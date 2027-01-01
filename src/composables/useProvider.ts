import { computed, ref } from 'vue'
import { api, type Provider } from '../lib/api'

/** Model của bên thứ ba đã lưu, có thể đang tắt. */
const provider = ref<Provider | null>(null)
const remote = computed(() => (provider.value?.active ? provider.value : null))

export const hostOf = (url: string) => {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}

export function useProvider() {
  async function refresh() {
    provider.value = await api.providerStatus()
  }

  /** App tắt AI trên máy ngay khi chuyển xong. */
  async function use(chosen: Omit<Provider, 'active'>, apiKey: string | null) {
    await api.useProvider({ ...chosen, active: true }, apiKey)
    await refresh()
  }

  async function useLocal(forget: boolean) {
    await api.useLocalModel(forget)
    await refresh()
  }

  return { provider, remote, refresh, use, useLocal }
}
