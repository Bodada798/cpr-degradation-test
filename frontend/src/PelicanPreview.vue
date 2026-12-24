<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import type { PelicanResult } from './api'
import UiIcon from './UiIcon.vue'

const props = defineProps<{ load: () => Promise<string>; result: PelicanResult; full?: boolean }>()
const emit = defineEmits<{ open: [anchor: HTMLElement] }>()
const stage = ref<HTMLElement>()
const isPooh = computed(() => props.result.variant === 'winnie-the-pooh')
const title = computed(() => isPooh.value ? '小熊维尼' : '鹈鹕画面')
const source = ref('')
const downloadUrl = ref('')
const fileName = computed(() => `winnie-the-pooh-${props.result.id.replace(/[^a-z0-9_-]/gi, '')}.html`)
const sourceBox = ref<HTMLTextAreaElement>()
const copyNote = ref('')

// The CPR management iframe does not grant allow-downloads. Keep the
// original markup available there without weakening either sandbox.
function copySource() {
  sourceBox.value?.select()
  let copied = false
  try { copied = document.execCommand('copy') } catch { /* use manual copy below */ }
  copyNote.value = copied ? '已复制源码' : '已选中源码，请按 Ctrl+C 或 ⌘C 复制'
}

const status = ref('正在加载画面…')
let observer: IntersectionObserver | undefined
let resize: ResizeObserver | undefined
let disposed = false

const previewFreeze = `<script>addEventListener('load', () => requestAnimationFrame(() => setTimeout(() => {
  const hold = () => document.getAnimations().forEach(animation => { animation.pause(); animation.currentTime = 1000; });
  hold();
  addEventListener('animationstart', hold);
  document.querySelectorAll('svg').forEach(svg => svg.pauseAnimations?.());
  for (let id = setTimeout(() => {}); id > 0; id--) { clearTimeout(id); clearInterval(id); }
  window.requestAnimationFrame = window.setTimeout = window.setInterval = () => 0;
}, 1000)));<\/script>`

async function mountFrame() {
  try {
    const html = await props.load()
    if (disposed || !stage.value) return
    const frame = document.createElement('iframe')
    frame.title = title.value
    frame.tabIndex = -1
    if (isPooh.value) {
      frame.setAttribute('sandbox', '')
      // Only the preview is restricted. Do not append the animation script
      // or any sandbox markup to the original file.
      const policy = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">`
      frame.srcdoc = '<!doctype html>' + policy + html
      if (props.full) {
        source.value = html
        if (window.self === window.top) {
          downloadUrl.value = URL.createObjectURL(new Blob([html], { type: 'text/html;charset=utf-8' }))
        }
      }
    } else {
      frame.setAttribute('sandbox', 'allow-scripts')
      frame.srcdoc = props.full ? html : html + previewFreeze
    }
    stage.value.prepend(frame)
    status.value = ''
  } catch (error) {
    if (!disposed) status.value = (error as Error).message
  }
}

onMounted(() => {
  const element = stage.value!
  if (props.full) {
    const updateScale = () => {
      if (element.clientWidth > 0) {
        element.style.setProperty('--preview-scale', String(element.clientWidth / 800))
      }
    }
    updateScale()
    resize = new ResizeObserver(updateScale)
    resize.observe(element)
    void mountFrame()
  } else {
    observer = new IntersectionObserver(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return
      observer?.disconnect()
      void mountFrame()
    })
    observer.observe(element)
  }
})
onUnmounted(() => {
  disposed = true
  observer?.disconnect()
  resize?.disconnect()
  if (downloadUrl.value) URL.revokeObjectURL(downloadUrl.value)
})
</script>

<template>
  <div ref="stage" class="preview" :class="{ 'pelican-stage': full }" @click.stop>
    <small v-if="status" :title="status">{{ status }}</small>
    <button v-if="!full && !status" type="button" class="preview-open" :aria-label="'放大查看' + title" @click.stop="emit('open', $event.currentTarget as HTMLElement)" />
  </div>
  <details v-if="full && source" class="drawing-source">
    <summary><UiIcon name="save" />保存 HTML</summary>
    <p>已归档 · <span class="mono">{{ fileName }}</span></p>
    <textarea ref="sourceBox" class="mono" aria-label="小熊维尼 HTML 源码" :value="source" readonly spellcheck="false" />
    <div class="drawing-actions">
      <a v-if="downloadUrl" class="btn" :href="downloadUrl" :download="fileName">下载 HTML</a>
      <button type="button" class="btn ghost" @click="copySource">复制源码</button>
      <span role="status">{{ copyNote }}</span>
    </div>
    <p>可复制到文本编辑器，以 UTF-8 另存为 .html 文件。打开前请检查模型生成的代码。</p>
  </details>
</template>

<style scoped>
.drawing-source { margin-top: 14px; font-size: 13px; overflow-wrap: anywhere; }
.drawing-source summary { display: inline-flex; gap: 7px; align-items: center; color: var(--accent); cursor: pointer; }
.drawing-source p, .drawing-actions span { color: var(--muted); margin: 8px 0; }
.drawing-source textarea { width: 100%; height: 140px; padding: 10px; border-radius: 8px; background: var(--sunken); color: var(--ink); border: 1px solid var(--control-line); resize: vertical; font-size: 12px; }
.drawing-actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 8px; }
</style>
