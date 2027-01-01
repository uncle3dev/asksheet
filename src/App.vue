<script setup lang="ts">
import { onMounted } from 'vue'
import ChatView from './components/ChatView.vue'
import SetupScreen from './components/SetupScreen.vue'
import ToastHost from './components/ToastHost.vue'
import UpdateBanner from './components/UpdateBanner.vue'
import { useAppearance } from './composables/useAppearance'
import { useSidecarStatus } from './composables/useSidecarStatus'
import { useThinking } from './composables/useThinking'
import { useUpdate } from './composables/useUpdate'
import { initLanguage } from './i18n'

const { modelInstalled, init } = useSidecarStatus()
useAppearance().init()
initLanguage()
useThinking().init()
onMounted(() => {
  void init()
  void useUpdate().init()
})
</script>

<template>
  <div class="flex h-full flex-col">
    <UpdateBanner />
    <div class="min-h-0 flex-1 overflow-y-auto">
      <ChatView v-if="modelInstalled" />
      <SetupScreen v-else-if="modelInstalled === false" />
    </div>
  </div>
  <ToastHost />
</template>
