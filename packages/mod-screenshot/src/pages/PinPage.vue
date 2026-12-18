<script setup lang="ts">
/** 钉图浮窗：置顶、无边框、可拖拽、可缩放透明度的常驻图片 */
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { shellPinGet, shellPinRelease, windowClose } from '@ck/kernel'

const dataUrl = ref('')
const error = ref('')
const zoom = ref(1)
const opacity = ref(1)

async function closePin() {
  try {
    await windowClose()
  } catch {
    /* 浏览器预览不支持 */
  }
}

onMounted(async () => {
  document.body.classList.add('ck-pin-body')
  try {
    dataUrl.value = (await shellPinGet()) ?? ''
    if (!dataUrl.value) error.value = '钉图数据已释放，请从截图页重新钉图'
  } catch (e) {
    error.value = String((e as { message?: string })?.message ?? e)
  }
})

onBeforeUnmount(() => {
  document.body.classList.remove('ck-pin-body')
  void shellPinRelease().catch(() => {})
})
</script>

<template>
  <div class="pin-root" data-tauri-drag-region="deep">
    <img
      v-if="dataUrl"
      class="pin-img"
      :src="dataUrl"
      alt="钉图"
      :style="{ transform: `scale(${zoom})`, opacity }"
      draggable="false"
    />
    <div v-else class="pin-empty">{{ error || '加载中…' }}</div>
    <div class="pin-bar">
      <button type="button" title="缩小" @click="zoom = Math.max(0.25, Number((zoom - 0.15).toFixed(2)))">－</button>
      <button type="button" title="原始大小" @click="zoom = 1">1:1</button>
      <button type="button" title="放大" @click="zoom = Math.min(3, Number((zoom + 0.15).toFixed(2)))">＋</button>
      <input v-model.number="opacity" type="range" min="0.25" max="1" step="0.05" title="不透明度" />
      <button class="close" type="button" title="关闭钉图" @click="closePin">✕</button>
    </div>
  </div>
</template>

<style>
/* 钉图窗口透明背景：只在本页挂载期间给 body 加类，不影响主窗口 */
.ck-pin-body,
.ck-pin-body .app-root,
.ck-pin-body .app-content {
  background: transparent !important;
}
.ck-pin-body .app-content {
  padding: 0 !important;
  overflow: hidden !important;
}
.ck-pin-body .chrome {
  display: none !important;
}
</style>

<style scoped>
.pin-root {
  position: fixed;
  inset: 0;
  display: grid;
  place-items: center;
  overflow: hidden;
  background: transparent;
}
.pin-img {
  max-width: 100%;
  max-height: 100%;
  object-fit: contain;
  transform-origin: center;
  pointer-events: none;
  box-shadow: 0 8px 30px rgba(0, 0, 0, 0.38);
}
.pin-empty {
  font-size: 12px;
  color: #e8e4f2;
  background: rgba(24, 22, 34, 0.85);
  padding: 12px 18px;
  border-radius: 10px;
}
.pin-bar {
  position: absolute;
  top: 8px;
  right: 8px;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 4px;
  border-radius: 9px;
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e2);
  opacity: 0.25;
  transition: opacity 140ms ease;
}
.pin-bar:hover {
  opacity: 1;
}
.pin-bar button {
  height: 24px;
  min-width: 26px;
  padding: 0 6px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 11px;
  cursor: pointer;
}
.pin-bar button:hover {
  background: var(--ck-panel-sunken);
}
.pin-bar button.close:hover {
  background: var(--ck-danger);
  color: #fff;
}
.pin-bar input[type='range'] {
  width: 64px;
  accent-color: var(--ck-accent);
}
</style>
