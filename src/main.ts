import { createApp } from 'vue'
import App from './App.vue'
import './style.css'

// Menu chuột phải mặc định là của trình duyệt (Reload, Back...); chỉ giữ lại ở ô nhập.
if (import.meta.env.PROD) {
  document.addEventListener('contextmenu', (event) => {
    if (!(event.target as Element).closest('textarea, .select-text')) event.preventDefault()
  })
}

createApp(App).mount('#app')
