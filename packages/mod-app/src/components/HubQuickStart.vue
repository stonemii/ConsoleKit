<script setup lang="ts">
/**
 * 首页「快速启动」区块：收藏应用一行 tile + 空态引导。
 *
 * 为什么放在模块里而不是壳里：壳不该知道「应用域有收藏、能启动」这件事。
 * 区块由模块自渲染、通过 `hubSections` 报给 registry，拔掉 mod-app 它自然消失。
 */
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'
import { useAppStore } from '../store'

const router = useRouter()
const store = useAppStore()
const launching = ref<number | null>(null)

const quickApps = computed(() => store.favorites.slice(0, 8))

async function launchApp(id: number) {
  launching.value = id
  await store.launch(id)
  setTimeout(() => (launching.value = null), 680)
}

/** 没有图标时的字母底色（与应用库一致） */
function tileColor(name: string): string {
  const palette = ['#4A5BD4', '#1E6B52', '#00639B', '#7D5700', '#984061', '#6A4FA8']
  let h = 0
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) % 997
  return palette[h % palette.length]
}
</script>

<template>
  <div class="section">
    <div class="section-title">快速启动</div>
    <div v-if="quickApps.length" class="tiles">
      <button
        v-for="it in quickApps"
        :key="it.id"
        class="tile"
        :class="{ launching: launching === it.id }"
        type="button"
        :title="it.name"
        @click="launchApp(it.id)"
      >
        <span class="tile-icon" :style="{ background: tileColor(it.name) }">
          {{ it.name.slice(0, 1) }}
        </span>
        <span class="tile-name">{{ it.name }}</span>
      </button>
    </div>
    <div v-else-if="store.items.length === 0" class="onboard">
      还没有应用。
      <button class="link" type="button" @click="router.push('/app')">去应用库扫描本机 →</button>
    </div>
    <div v-else class="hint">在应用库收藏应用，这里会显示为启动 tile。</div>
  </div>
</template>

<style scoped>
.section {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.section-title {
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface-2);
  letter-spacing: 0.2px;
}
.tiles {
  /* 等宽网格：所有行共用同一组列宽，第二行只有 1 个图标时也不会被拉伸/居中，
     左对齐且与第一行大小完全一致；auto-fill + 1fr 按卡片宽度自适应列数 */
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(104px, 1fr));
  gap: 10px;
  align-content: start;
  justify-items: stretch;
  /* 最多显示 3 行，超出在卡片内部滚动（96px 行高 + 2 个 10px 间距） */
  max-height: calc(96px * 3 + 10px * 2);
  overflow-y: auto;
  overscroll-behavior: contain;
  scrollbar-width: thin;
  scrollbar-color: rgba(255, 255, 255, 0.18) transparent;
}
.tiles::-webkit-scrollbar {
  width: 6px;
}
.tiles::-webkit-scrollbar-thumb {
  background: rgba(255, 255, 255, 0.16);
  border-radius: 999px;
}
.tiles::-webkit-scrollbar-track {
  background: transparent;
}
.tile {
  width: 100%;
  min-width: 0;
  max-width: 168px;
  height: 96px;
  padding: 0 6px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  border-radius: var(--ck-radius-l);
  border: 1px solid transparent;
  background: var(--ck-panel);
  cursor: pointer;
}
.tile:hover {
  border-color: var(--ck-line-strong);
}
.tile.launching {
  border-color: var(--ck-accent);
}
.tile-icon {
  width: 36px;
  height: 36px;
  border-radius: 10px;
  display: grid;
  place-items: center;
  color: #fff;
  font-size: 15px;
  font-weight: 600;
}
.tile-name {
  max-width: 100%;
  font-size: 11px;
  color: var(--ck-on-surface-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.onboard,
.hint {
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.link {
  border: none;
  background: transparent;
  color: var(--ck-accent);
  font-size: 12px;
  cursor: pointer;
  padding: 0;
}
</style>
