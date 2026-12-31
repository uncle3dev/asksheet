import { isPermissionGranted, requestPermission, sendNotification } from '@tauri-apps/plugin-notification'
import { useToast, type Toast } from './useToast'

/** Toast trong app + native OS notification, để người dùng làm việc khác trong lúc chờ. */
export function useNotify() {
  const { show } = useToast()

  async function askPermission() {
    if (!(await isPermissionGranted())) await requestPermission()
  }

  async function notify(kind: Toast['kind'], title: string, body: string) {
    show(kind, body)
    try {
      if (await isPermissionGranted()) sendNotification({ title, body })
    } catch (error) {
      console.warn('Không gửi được thông báo hệ thống', error)
    }
  }

  return { askPermission, notify }
}
