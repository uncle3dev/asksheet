<script setup lang="ts">
defineProps<{ label: string; text: string }>()
</script>

<template>
  <details class="group text-sm">
    <summary class="w-fit rounded text-muted hover:text-ink">{{ label }}</summary>
    <pre
      class="mt-2 max-h-72 overflow-auto rounded-lg bg-sunken p-3 font-mono text-sm leading-relaxed whitespace-pre-wrap select-text"
      >{{ text }}</pre
    >
  </details>
</template>
