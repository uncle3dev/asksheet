<script setup lang="ts">
import { onMounted } from 'vue'
import ChatView from './components/ChatView.vue'
import SetupScreen from './components/SetupScreen.vue'
import ToastHost from './components/ToastHost.vue'
import { useAppearance } from './composables/useAppearance'
import { useSidecarStatus } from './composables/useSidecarStatus'
import { useThinking } from './composables/useThinking'
import { initLanguage } from './i18n'

const { modelInstalled, init } = useSidecarStatus()
useAppearance().init()
initLanguage()
useThinking().init()
onMounted(init)
</script>

<template>
  <ChatView v-if="modelInstalled" />
  <SetupScreen v-else-if="modelInstalled === false" />
  <ToastHost />
</template>
