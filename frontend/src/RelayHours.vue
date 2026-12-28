<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { request } from './api'
import UiIcon from './UiIcon.vue'

interface Hours {
  version: number
  enabled: boolean
  start: string
  end: string
  external: boolean
  can_gate?: boolean
  gate?: boolean
  days?: number
  offset?: number
  jitter_minutes?: number
}
const emit = defineEmits<{ updated: [] }>()
const current = ref<Hours>()
const draft = ref<Hours>()
const busy = ref(false)
const error = ref('')
const saved = ref(false)
const confirmed = ref(false)
const week = ['一','二','三','四','五','六','日']
const offsets = Array.from({length:105}, (_, i) => i * 15 - 720)
function zone(n: number) {
  const a = Math.abs(n)
  return 'UTC' + (n < 0 ? '−' : '+') + String(Math.floor(a/60)).padStart(2,'0') + ':' + String(a%60).padStart(2,'0')
}
const changed = computed(() => JSON.stringify(current.value) !== JSON.stringify(draft.value))
const valid = computed(() => {
  const d = draft.value
  return !!d && (!d.enabled || !!(d.start && d.end && d.start !== d.end && (d.external || d.days)))
})
function summary(d: Hours) {
  if (!d.enabled) return '不限时段'
  const days = d.external || d.days === 127 ? '每天' : '周' + week.filter((_,i) => (d.days ?? 0) & (1<<i)).join('、')
  return days + ' ' + d.start + ' 至 ' + (d.start>d.end ? '次日 ' : '') + d.end + ' 暂停 · ' +
    (d.external ? '北京时间，浮动 ±' + (d.jitter_minutes ?? 30) + ' 分钟' : zone(d.offset ?? 480))
}
function toggle(i: number) {
  if (draft.value) draft.value.days = (draft.value.days ?? 0) ^ (1<<i)
}
async function sync(save = false) {
  if (busy.value || (save && !valid.value)) return
  const d = draft.value?.enabled === false && current.value
    ? { ...current.value, enabled: false, gate: false } : draft.value
  if (save && d?.enabled && d.gate && !confirmed.value) return
  busy.value = true
  error.value = ''
  saved.value = false
  try {
    const payload = save && d ? {
      version:d.version, enabled:d.enabled, start:d.start, end:d.end,
      ...(d.external ? {jitter_minutes:d.jitter_minutes ?? 30} : {days:d.days, offset:d.offset, gate:!!d.can_gate && !!d.gate}),
    } : undefined
    const hours = await request<Hours>('relay-hours', payload)
    if (!hours.can_gate) hours.gate = false
    current.value = hours
    draft.value = {...hours}
    confirmed.value = false
    saved.value = save
    if (save) emit('updated')
  } catch (e) { error.value = (e as Error).message }
  finally { busy.value = false }
}
onMounted(() => sync())
defineExpose({refresh: () => { if (!changed.value) void sync() }})
</script>

<template>
  <form class="card settings-card" @submit.prevent="sync(true)">
    <div class="settings-card-header">
      <h2>{{ draft?.external ? '外部网关时段' : '内置服务时段' }}</h2>
      <label v-if="draft" class="switch">
        <input v-model="draft.enabled" type="checkbox" role="switch" :disabled="busy">
        <span>定时暂停</span>
      </label>
    </div>
    <div class="settings-card-body settings-grid">
      <p v-if="current" class="settings-span" role="status">
        {{ saved && !changed ? '已保存' : '上次读取' }}：<b>{{ summary(current) }}</b>
      </p>
      <template v-if="draft">
        <template v-if="draft.enabled">
          <label class="field"><span>暂停时间</span><input type="time" v-model="draft.start" required :disabled="busy"></label>
          <label class="field"><span>恢复时间</span><input type="time" v-model="draft.end" required :disabled="busy"></label>
          <template v-if="!draft.external">
            <label class="field"><span>固定时区（不自动切换夏令时）</span>
              <select v-model="draft.offset" :disabled="busy"><option v-for="n in offsets" :value="n" :key="n">{{ zone(n) }}</option></select>
            </label>
            <div class="settings-span days" role="group" aria-label="暂停开始日">
              <span>暂停开始日</span>
              <button v-for="(day,i) in week" :key="day" type="button" class="btn"
                :aria-pressed="!!((draft.days ?? 0) & (1<<i))" :disabled="busy" @click="toggle(i)">周{{ day }}</button>
            </div>
            <label v-if="draft.can_gate" class="settings-span">
              <input v-model="draft.gate" type="checkbox" :disabled="busy"> 同时暂停新进入的 /v1 请求（须绑定 HTTP 中间件）
            </label>
          </template>
          <label v-if="draft.can_gate && draft.gate && changed" class="settings-span"><input type="checkbox" v-model="confirmed"> 确认暂停期间新进入的匹配请求会收到 503</label>
          <p v-if="!valid" class="settings-span detail-warning">请至少选择一天，暂停和恢复时间不能相同。</p>
          <p v-else-if="changed" class="settings-span settings-note">保存后：{{ summary(draft) }}</p>
        </template>
        <p class="settings-span settings-note">{{ draft.external ? '使用外部网关，时段同时作用于中转服务和自动巡检。' :
          draft.can_gate && draft.gate && draft.enabled ? '暂停自动巡检。已绑定的 HTTP 路径返回 503，不主动断开已有连接。' :
          '仅控制新的自动巡检，不限制手动测试或其他 API。无需安装系统服务。' }}</p>
      </template>
      <p v-if="error" role="alert" class="settings-span detail-warning">{{ error }}</p>
      <div class="settings-span settings-save">
        <span v-if="busy">正在同步…</span>
        <button type="button" class="btn ghost" :disabled="busy" @click="sync()">{{ changed ? '放弃修改并重读' : '重新读取' }}</button>
        <button type="submit" class="btn" :disabled="busy || !valid || !changed || !!(draft?.enabled && draft.gate && !confirmed)"><UiIcon name="save" />保存时段</button>
      </div>
    </div>
  </form>
</template>
<style scoped>
.days { display:flex; flex-wrap:wrap; align-items:center; gap:8px }
.days button[aria-pressed=false] { background:transparent; color:inherit; border:1px solid currentColor }
.days button[aria-pressed=true] { background:#235fac;color:white }
</style>
