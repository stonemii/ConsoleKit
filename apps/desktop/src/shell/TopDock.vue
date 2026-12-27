<script setup lang="ts">
/**
 * 顶部导航 Dock（替代原左侧 SideRail）：
 * 第一排语义：品牌 + 「工作台 / 模块」文字标签；
 * 中间是模块图标条（参考启动器顶部的游戏切换：图标高亮 + 底部色条）；
 * 右侧依次是实时时钟与命令面板 / 帮助 / 设置快捷入口。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { shortcut } from '@ck/kernel'
import { registry } from '../registry'
import { paletteState } from './paletteState'
import { iconPaths, skinOf } from './moduleThemes'

const route = useRoute()
const router = useRouter()

const modules = computed(() => registry.all())
const moduleIds = computed(() => modules.value.map((m) => String(m.id)))

const activeModule = computed(() => {
  const seg = route.path.split('/')[1] ?? ''
  return moduleIds.value.includes(seg) ? seg : ''
})
const isHome = computed(() => route.path === '/')
const isModule = computed(() => activeModule.value !== '')

/** 点「模块」文字标签时回到最近一个模块页（首次默认第一个模块） */
let lastModulePath = '/app'
watch(
  () => route.path,
  (p) => {
    const seg = p.split('/')[1] ?? ''
    if (moduleIds.value.includes(seg)) lastModulePath = p
  },
  { immediate: true }
)
function goModules() {
  if (isModule.value) return
  void router.push(lastModulePath)
}

const homeSkin = skinOf('home')
function skinFor(id: string) {
  return skinOf(id)
}

/** 顶栏实时时钟（10 秒一跳即可，不占渲染） */
const now = ref(new Date())
let timer: number | undefined
onMounted(() => {
  timer = window.setInterval(() => (now.value = new Date()), 10_000)
})
onBeforeUnmount(() => {
  if (timer !== undefined) window.clearInterval(timer)
})
const clockText = computed(() => {
  const d = now.value
  const p = (n: number) => String(n).padStart(2, '0')
  const week = '日一二三四五六'[d.getDay()]
  return `${p(d.getMonth() + 1)}/${p(d.getDate())} 周${week} ${p(d.getHours())}:${p(d.getMinutes())}`
})
const paletteHint = computed(() => shortcut('palette'))
</script>

<template>
  <header class="dock">
    <div class="dock-left">
      <button class="brand" type="button" title="ConsoleKit · 工作台" aria-label="返回工作台" @click="router.push('/')">
        <span class="brand-mark" aria-hidden="true">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">
            <path d="M16.5 7.4A6.6 6.6 0 1 0 16.5 16.6" />
            <path d="M10.2 8.6 14 12l-3.8 3.4" />
          </svg>
        </span>
      </button>
      <nav class="dock-tabs" aria-label="主视图">
        <button class="dock-tab" :class="{ active: isHome }" type="button" @click="router.push('/')">
          工作台
        </button>
        <button class="dock-tab" :class="{ active: isModule }" type="button" @click="goModules">
          模块
        </button>
      </nav>
    </div>

    <div class="dock-strip" role="tablist" aria-label="模块切换">
      <button
        class="dock-item"
        :class="{ active: isHome }"
        :style="{ '--tab-accent': homeSkin.accent, '--tab-ink': homeSkin.tileInk }"
        type="button"
        role="tab"
        :aria-selected="isHome"
        title="工作台"
        @click="router.push('/')"
      >
        <span class="dock-ico">
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in iconPaths('home')" :key="i" :d="d" />
          </svg>
        </span>
      </button>
      <button
        v-for="m in modules"
        :key="m.id"
        class="dock-item"
        :class="{ active: activeModule === m.id }"
        :style="{ '--tab-accent': skinFor(m.id).accent, '--tab-ink': skinFor(m.id).tileInk }"
        type="button"
        role="tab"
        :aria-selected="activeModule === m.id"
        :title="m.title"
        :aria-label="m.title"
        @click="router.push(`/${m.id}`)"
      >
        <span class="dock-ico">
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in iconPaths(m.id)" :key="i" :d="d" />
          </svg>
        </span>
      </button>
      <button
        class="dock-plus"
        type="button"
        :title="`命令面板（${paletteHint}）`"
        aria-label="打开命令面板"
        @click="paletteState.open = true"
      >
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round">
          <path v-for="(d, i) in iconPaths('plus')" :key="i" :d="d" />
        </svg>
      </button>
    </div>

    <div class="dock-right">
      <span class="dock-clock" :title="`命令面板：${paletteHint}`">{{ clockText }}</span>
    </div>
  </header>
</template>

<style scoped>
.dock {
  position: relative;
  z-index: 5;
  flex: none;
  display: flex;
  align-items: center;
  gap: 14px;
  height: 64px;
  padding: 0 16px 10px 18px;
}
.dock-left {
  display: flex;
  align-items: center;
  gap: 16px;
  flex: none;
}
.brand {
  display: grid;
  place-items: center;
  width: 38px;
  height: 38px;
  padding: 0;
  border: none;
  border-radius: 11px;
  background: transparent;
  cursor: pointer;
}
.brand-mark {
  display: grid;
  place-items: center;
  width: 34px;
  height: 34px;
  border-radius: 9px;
  background: linear-gradient(155deg, #ffffff 0%, #dbe5f6 100%);
  color: #131c2b;
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.28);
  transition: transform 160ms cubic-bezier(0.16, 1, 0.3, 1);
}
.brand:hover .brand-mark {
  transform: translateY(-1px) rotate(-2deg);
}
.brand-mark svg {
  width: 20px;
  height: 20px;
}
.dock-tabs {
  display: flex;
  align-items: center;
  gap: 4px;
}
.dock-tab {
  position: relative;
  height: 32px;
  padding: 0 12px;
  border: none;
  border-radius: 8px;
  background: transparent;
  color: rgba(235, 241, 255, 0.62);
  font-family: var(--ck-font);
  font-size: 14px;
  font-weight: 600;
  letter-spacing: 0.01em;
  cursor: pointer;
  transition: color 140ms ease, background 140ms ease;
}
.dock-tab:hover {
  color: #fff;
  background: rgba(255, 255, 255, 0.07);
}
.dock-tab.active {
  color: #fff;
}
.dock-tab.active::after {
  content: '';
  position: absolute;
  left: 12px;
  right: 12px;
  bottom: 2px;
  height: 2px;
  border-radius: 2px;
  background: #fff;
  opacity: 0.9;
}
.dock-strip {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  overflow-x: auto;
  scrollbar-width: none;
  padding: 2px 2px 0;
}
.dock-strip::-webkit-scrollbar {
  display: none;
}
.dock-item {
  position: relative;
  flex: none;
  display: grid;
  place-items: center;
  width: 38px;
  height: 38px;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 10px;
  background: rgba(255, 255, 255, 0.06);
  color: rgba(240, 245, 255, 0.82);
  cursor: pointer;
  transition: background 150ms ease, border-color 150ms ease, transform 150ms cubic-bezier(0.16, 1, 0.3, 1),
    color 150ms ease;
}
.dock-item:hover {
  background: rgba(255, 255, 255, 0.13);
  border-color: rgba(255, 255, 255, 0.2);
  color: #fff;
  transform: translateY(-1px);
}
.dock-item.active {
  background: linear-gradient(155deg, color-mix(in srgb, var(--tab-accent) 88%, #fff 12%), var(--tab-accent));
  border-color: color-mix(in srgb, var(--tab-accent) 65%, #fff);
  color: var(--tab-ink);
  box-shadow: 0 6px 16px color-mix(in srgb, var(--tab-accent) 36%, transparent);
}
.dock-item.active::after {
  content: '';
  position: absolute;
  left: 7px;
  right: 7px;
  bottom: -10px;
  height: 3px;
  border-radius: 3px;
  background: var(--tab-accent);
  box-shadow: 0 0 10px color-mix(in srgb, var(--tab-accent) 70%, transparent);
}
.dock-ico {
  display: grid;
  place-items: center;
}
.dock-ico svg {
  width: 18px;
  height: 18px;
}
.dock-plus {
  flex: none;
  display: grid;
  place-items: center;
  width: 32px;
  height: 32px;
  margin-left: 2px;
  padding: 0;
  border: 1px dashed rgba(255, 255, 255, 0.22);
  border-radius: 9px;
  background: transparent;
  color: rgba(240, 245, 255, 0.7);
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease, border-color 140ms ease;
}
.dock-plus:hover {
  background: rgba(255, 255, 255, 0.09);
  border-color: rgba(255, 255, 255, 0.4);
  color: #fff;
}
.dock-plus svg {
  width: 15px;
  height: 15px;
}
.dock-right {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 6px;
  flex: none;
}
.dock-clock {
  margin-right: 2px;
  padding: 4px 10px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.06);
  border: 1px solid rgba(255, 255, 255, 0.08);
  color: rgba(240, 245, 255, 0.86);
  font-family: var(--ck-mono);
  font-size: 12px;
  font-weight: 600;
  letter-spacing: 0.04em;
  font-variant-numeric: tabular-nums;
}
@media (max-width: 1120px) {
  .dock-clock {
    display: none;
  }
}
@media (max-width: 940px) {
  .dock-tabs {
    display: none;
  }
  .dock {
    padding-left: 10px;
    gap: 8px;
  }
}
</style>
