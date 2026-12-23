<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'

const props = defineProps<{ load: () => Promise<string>; full?: boolean }>()
const emit = defineEmits<{ open: [anchor: HTMLElement] }>()
const stage = ref<HTMLElement>()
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
    frame.setAttribute('sandbox', 'allow-scripts')
    frame.title = '鹈鹕画面'
    frame.tabIndex = -1
    frame.srcdoc = props.full ? html : html + previewFreeze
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
onUnmounted(() => { disposed = true; observer?.disconnect(); resize?.disconnect() })
</script>

<template>
  <div ref="stage" class="preview" :class="{ 'pelican-stage': full }" @click.stop>
    <small v-if="status" :title="status">{{ status }}</small>
    <button v-if="!full && !status" type="button" class="preview-open" aria-label="放大查看鹈鹕画面" @click.stop="emit('open', $event.currentTarget as HTMLElement)" />
  </div>
</template>
