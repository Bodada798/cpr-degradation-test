<script setup lang="ts">
import { computed, ref } from 'vue'
import { ZSelect } from '@codex-proxy/ui'

const model = defineModel<string>({ required: true })
const props = defineProps<{ label: string; models: string[]; disabled?: boolean; loading: boolean }>()
const query = ref('')
const options = computed(() => {
  const values = new Set(props.models)
  const custom = query.value.trim()
  if (model.value) values.add(model.value)
  if (custom && !props.models.some(m => m.toLowerCase().includes(custom.toLowerCase()))) values.add(custom)
  return [...values].map(value => ({ value, label: props.models.includes(value) ? value : value + '（自定义）' }))
})
</script>

<template>
  <div class="field">
    <span class="field-label">模型</span>
    <ZSelect v-model="model" :aria-label="label" :disabled="disabled" :loading="loading"
      :options="options" filterable placeholder="请选择模型" empty-text="输入自定义模型名称"
      @query-change="query = $event" @visible-change="query = ''" />
  </div>
</template>
