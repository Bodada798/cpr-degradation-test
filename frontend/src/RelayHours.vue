<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { request, type Settings } from './api'
import UiIcon from './UiIcon.vue'

interface Hours {
  enabled: boolean
  start: string
  end: string
  version: number
  jitter_minutes?: number
  effective_start?: string
  effective_end?: string
  effective_date?: string
  paused_now?: boolean
}

const props = defineProps<{ fallback: Pick<Settings, 'inspection_start' | 'inspection_end'> }>()
const emit = defineEmits<{ updated: [] }>()
const DAY_MINUTES = 24 * 60
const current = ref<Hours>()
const draft = ref<Hours>()
const busy = ref(false)
const error = ref('')
const saved = ref(false)

function toMinutes(hhmm?: string): number | null {
  if (!hhmm || !/^\d{2}:\d{2}$/.test(hhmm)) return null
  const [h, m] = hhmm.split(':').map(Number)
  return h >= 0 && h < 24 && m >= 0 && m < 60 ? h * 60 + m : null
}

const jitter = computed(() => draft.value?.jitter_minutes ?? current.value?.jitter_minutes ?? 30)

// This is the plugin fallback, not a claim about the gateway's current state.
const fallbackWindow = computed(() => {
  const { inspection_start: start, inspection_end: end } = props.fallback
  if (toMinutes(start) === null || toMinutes(end) === null || start === end) return '全天'
  return start + ' 至' + (start > end ? '次日 ' : ' ') + end + '（起止时间每日各浮动 ±30 分钟）'
})
const optionalGatewayMissing = computed(() => !current.value && error.value.startsWith('无法连接中转网关'))

const changed = computed(() => {
  if (!draft.value || !current.value) return false
  return (
    draft.value.enabled !== current.value.enabled ||
    draft.value.start !== current.value.start ||
    draft.value.end !== current.value.end
  )
})

const gapError = computed(() => {
  if (!draft.value) return ''
  const s = toMinutes(draft.value.start)
  const e = toMinutes(draft.value.end)
  if (s === null || e === null) return '请填写有效的暂停和恢复时间（HH:MM）。'
  if (s === e) return '请填写不同的暂停和恢复时间。'
  const pauseLen = (e - s + DAY_MINUTES) % DAY_MINUTES
  const openLen = DAY_MINUTES - pauseLen
  const minGap = jitter.value * 2 + 1
  if (pauseLen < minGap || openLen < minGap) {
    return `因每日起止时间会在 ±${jitter.value} 分钟内随机浮动，暂停与开放时长均须大于 ${minGap - 1} 分钟。`
  }
  return ''
})

const valid = computed(() => !!draft.value && !gapError.value)

function summary(h: Hours) {
  if (!h.enabled) return '全天开放（中转服务与自动巡检均全天允许）'
  const j = h.jitter_minutes ?? 30
  const base = '每天 ' + h.start + ' 至' + (h.start > h.end ? '次日 ' : ' ') + h.end + ' 暂停'
  const jitterNote = j > 0 ? `（每日 ±${j} 分钟随机浮动）` : ''
  return base + jitterNote
}

function effectiveSummary(h: Hours) {
  if (!h.enabled || !h.effective_start || !h.effective_end) return ''
  const cross = h.effective_start > h.effective_end ? '次日 ' : ''
  const state = h.paused_now ? ' · 当前暂停中' : ''
  const dateLabel = h.effective_date ? `${h.effective_date} ` : ''
  return `${dateLabel}${h.effective_start} 至 ${cross}${h.effective_end} 暂停${state}`
}

async function sync(save = false) {
  if (busy.value || (save && !valid.value)) return
  busy.value = true
  error.value = ''
  saved.value = false
  try {
    const payload = save && draft.value
      ? {
          enabled: draft.value.enabled,
          start: draft.value.start,
          end: draft.value.end,
          version: draft.value.version,
          jitter_minutes: jitter.value,
        }
      : undefined
    const hours = await request<Hours>('relay-hours', payload)
    current.value = hours
    draft.value = { ...hours }
    saved.value = save
    if (save) emit('updated')
  } catch (e) { error.value = (e as Error).message }
  finally { busy.value = false }
}

onMounted(() => sync())
defineExpose({ refresh: () => { if (!changed.value) void sync() } })
</script>

<template>
  <form class="card settings-card" @submit.prevent="sync(true)">
    <div class="settings-card-header">
      <h2>中转服务时间段（可选）</h2>
      <label v-if="draft" class="switch">
        <input v-model="draft.enabled" type="checkbox" role="switch" aria-label="定时暂停中转" :disabled="busy" />
        <span>{{ draft.enabled ? '定时暂停' : '全天开放' }}</span>
      </label>
    </div>
    <div class="settings-card-body settings-grid">
      <p v-if="current" class="settings-span" style="margin:0" role="status">
        {{ saved && !changed ? '已保存 · ' : '' }}{{ error || busy ? '上次读取' : '当前生效' }}（北京时间）：<b>{{ summary(current) }}</b>
        <template v-if="current.enabled && effectiveSummary(current)">
          <br /><span class="meta">本周期实际随机时段：<b>{{ effectiveSummary(current) }}</b></span>
        </template>
      </p>
      <template v-if="draft">
        <label class="field"><span>暂停时间（基准 · 北京时间）</span>
          <input v-model="draft.start" type="time" step="60" required aria-label="中转暂停时间" :disabled="busy || !draft.enabled" />
        </label>
        <label class="field"><span>恢复时间（基准 · 北京时间）</span>
          <input v-model="draft.end" type="time" step="60" required aria-label="中转恢复时间" :disabled="busy || !draft.enabled" />
        </label>
        <p class="settings-note settings-span" aria-live="polite">
          <b v-if="gapError">{{ gapError }}</b>
          <b v-else-if="changed">保存后：{{ summary(draft) }}。</b>
          开启定时暂停后，每天的暂停与恢复时间会在基准值的 <b>±{{ jitter }} 分钟</b> 内自动随机浮动；该时间段同时作用于中转网关 API 请求和下方的自动巡检（暂停时段内断开中转连接且不发起自动巡检）。
        </p>
      </template>
      <div v-if="optionalGatewayMissing" class="settings-span settings-note" role="status">
        未连接中转网关。启用自动巡检后，插件使用备用时段：<b>{{ fallbackWindow }}</b>。
        <details>
          <summary>已部署网关但无法连接？</summary>
          请检查网关服务、插件进程的 CPR_RELAY_SOCKET 路径和访问权限；使用容器时还需挂载控制套接字。
        </details>
      </div>
      <p v-else-if="error" role="alert" class="settings-span detail-warning">{{ error }}</p>
      <div class="settings-span settings-save">
        <span v-if="busy" class="meta">{{ changed ? '正在保存…' : '正在读取…' }}</span>
        <button v-if="error || changed" type="button" class="btn ghost" :disabled="busy" @click="sync()">{{ changed ? '放弃修改并重读' : '重新读取' }}</button>
        <button v-if="draft" type="submit" class="btn" :disabled="busy || !valid || !changed">
          <UiIcon name="save" />保存中转时间
        </button>
      </div>
    </div>
  </form>
</template>
