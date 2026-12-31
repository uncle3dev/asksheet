<script setup lang="ts">
import { language, LANGUAGES, t } from '../i18n'
</script>

<template>
  <div class="flex shrink-0 gap-1 rounded-lg border border-line p-1 text-sm" role="group" :aria-label="t.settings.language">
    <button
      v-for="{ code, name } in LANGUAGES"
      :key="code"
      class="rounded-md px-2.5 py-1"
      :class="language === code ? 'bg-brand-soft font-medium text-ink' : 'text-muted hover:text-ink'"
      :aria-pressed="language === code"
      :lang="code"
      @click="language = code"
    >
      {{ name }}
    </button>
  </div>
</template>
