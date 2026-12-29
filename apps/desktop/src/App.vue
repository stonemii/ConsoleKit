<script setup lang="ts">
/**
 * 壳根组件：窗口 chrome + 顶部模块 Dock + 可隐藏左侧栏 + 内容画布 + 右侧工具轨 + 全局浮层/热键。
 *
 * 2026-12-27 布局改版（参考游戏加速器式卡片工作台）：
 * - 模块切换从左侧 SideRail 改为顶部 Dock（工作台 / 模块 文字标签 + 模块图标条）；
 * - 左侧栏（首页身份 / 模块身份）默认完全隐藏，鼠标移到左边缘才出现展开按钮，点击后抽屉展开；
 * - 内容区全宽展示，每个模块拥有自己的环境底色（moduleThemes.ts）。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  currentPlatform,
  deepLinkTake,
  escStack,
  initPlatform,
  listenTopic,
  shortcut,
  type DomainStats,
} from '@ck/kernel'
import WindowChrome from './shell/WindowChrome.vue'
import TopDock from './shell/TopDock.vue'
import LeftSidebar from './shell/LeftSidebar.vue'
import PalettePanel from './shell/PalettePanel.vue'
import HelpOverlay from './shell/HelpOverlay.vue'
import { paletteState } from './shell/paletteState'
import { useSettingsStore } from './shell/settings'
import { iconPaths, skinOf } from './shell/moduleThemes'
import { registry } from './registry'

const router = useRouter()
const route = useRoute()
const settings = useSettingsStore()
const helpRef = ref<{ toggle: () => void } | null>(null)

/** 截图覆盖层 / 钉图浮窗是独立辅助窗口：不能套主窗的 Dock、内边距和不透明底妆 */
const isOverlay = computed(() => {
  const name = String(route.name ?? '')
  const hash = window.location.hash
  return (
    name === 'screenshot-overlay' ||
    name === 'screenshot-pin' ||
    hash.startsWith('#/screenshot/overlay') ||
    hash.startsWith('#/screenshot/pin')
  )
})

const moduleIds = registry.ids() as string[]

/** 当前路由所属模块：/mods/... → mods；/settings → settings；其他 → home */
const activeModule = computed(() => {
  const seg = route.path.split('/')[1] ?? ''
  return moduleIds.includes(seg) ? seg : ''
})
const isModuleRoute = computed(() => activeModule.value !== '')
const shellModule = computed(() => {
  if (activeModule.value) return activeModule.value
  if (route.path.startsWith('/settings')) return 'settings'
  return 'home'
})
const shellSkin = computed(() => skinOf(shellModule.value))
const shellIcon = computed(() => iconPaths(shellModule.value === 'home' ? 'home' : shellModule.value))
const paletteHint = computed(() => shortcut('palette'))

/**
 * 把壳主题同步到 <html>：
 * 弹窗 / 右键菜单 / 下拉面板 / Toast 都 Teleport 到 body，拿不到 .app-root 的局部令牌，
 * 只认 :root 的浅色默认值 —— 于是会出现「暗色模块里弹出白框、蓝色强调色」的割裂。
 * 这里把 data-ck-shell、当前模块 id 与模块强调色写到根元素，由 tokens / App 全局样式兜底。
 * 截图覆盖层等独立辅助窗口（isOverlay）不套主窗主题，跳过。
 */
function syncShellRoot() {
  const html = document.documentElement
  if (isOverlay.value) {
    delete html.dataset.ckShell
    delete html.dataset.module
    html.style.removeProperty('--m-accent')
    html.style.removeProperty('--m-accent-2')
    return
  }
  html.dataset.ckShell = '1'
  html.dataset.module = shellModule.value
  html.style.setProperty('--m-accent', shellSkin.value.accent)
  html.style.setProperty('--m-accent-2', shellSkin.value.accent2)
}
watch([shellSkin, isOverlay], syncShellRoot, { immediate: true })

/** 各模块体量：模块页左栏统计用；失败/浏览器预览时保持旧值 */
const statsMap = ref<Record<string, DomainStats>>({})
let statsBusy = false
async function refreshStats() {
  if (statsBusy) return
  statsBusy = true
  try {
    const all = await registry.statsAll()
    const out: Record<string, DomainStats> = {}
    for (const it of all) out[it.id] = it.stats
    statsMap.value = out
  } catch {
    /* 单域失败不影响壳 */
  } finally {
    statsBusy = false
  }
}

function onKey(e: KeyboardEvent) {
  if (isOverlay.value) return
  const el = e.target as HTMLElement | null
  const typing = el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)

  // Esc 分发器（capture 阶段先走 Esc 栈；栈消费后拦住组件的自行处理）
  if (e.key === 'Escape') {
    if (escStack.pop()) {
      e.preventDefault()
      e.stopPropagation()
    }
    return
  }

  // ⌘/Ctrl+K：命令面板（输入框内也允许）
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    paletteState.open = !paletteState.open
    return
  }
  if (typing) return
  // ⌘/Ctrl+[ 返回工作台
  if ((e.ctrlKey || e.metaKey) && e.key === '[') {
    e.preventDefault()
    void router.push('/')
  }
}

/**
 * 把一批 nxm:// 深链合并进 MOD 模块路由的 query.nxm（数组），由 ModsPage 消费。
 * 合并而不是逐条 push：短时间内点好几个「Mod Manager Download」不会互相覆盖丢链接。
 */
function routeDeepLinks(urls: string[]) {
  const valid = urls.filter((u) => u.startsWith('nxm://'))
  if (!valid.length) return Promise.resolve()
  const m = /^nxm:\/\/([^/?#]+)\//.exec(valid[0])
  const game = m ? m[1] : ''
  // 路由用 Nexus 的游戏 slug（与本地 gameId 一致，如 cyberpunk2077）
  const path = game ? `/mods/games/${encodeURIComponent(game)}` : '/mods'
  const cur = router.currentRoute.value
  const prev = cur.query.nxm
  const prevList = Array.isArray(prev) ? prev.map(String) : prev ? [String(prev)] : []
  const merged = [...prevList, ...valid]
  const uniq = merged.filter((u, i) => merged.indexOf(u) === i)
  return router.push({
    path,
    query: {
      ...(cur.path === path ? cur.query : {}),
      nxm: uniq.length === 1 ? uniq[0] : uniq,
    },
  })
}

let drainingDeepLinks = false
/** 取出 Rust 侧暂存的深链（原子取走；事件只是「来活了」的信号，避免重复处理） */
async function drainDeepLinks() {
  if (drainingDeepLinks) return
  drainingDeepLinks = true
  try {
    for (;;) {
      const urls = await deepLinkTake()
      if (!urls?.length) break
      await routeDeepLinks(urls)
    }
  } catch {
    /* 浏览器预览没有该命令，忽略 */
  } finally {
    drainingDeepLinks = false
  }
}

watch(activeModule, (id) => {
  if (id) void refreshStats()
})

onMounted(() => {
  // 首帧即写入平台标记，再在 Tauri 内用 os.platform() 二次校正（CSS 令牌层据此分化）
  document.documentElement.dataset.platform = currentPlatform()
  void initPlatform()
  // capture：Esc 分发必须先于组件层 listener
  window.addEventListener('keydown', onKey, true)
  void settings.init()
  void refreshStats()
  // 真·全局热键（Rust global-shortcut 插件）：窗口未聚焦也能唤起面板
  void listenTopic('ck.palette', () => {
    if (isOverlay.value) return
    paletteState.open = !paletteState.open
  })
  // nxm:// 深链：网页点「Mod Manager Download」→ 切到 MOD 页并自动下载
  void listenTopic('nxm.open', () => {
    if (isOverlay.value) return
    void drainDeepLinks()
  }).then(() => drainDeepLinks())
  // 全局截图热键（Windows Ctrl+Alt+S / macOS ⌥S）：切到截图页并立即开抓。
  void listenTopic('ck.screenshot', () => {
    if (isOverlay.value) return
    void router.push({ path: '/screenshot', query: { capture: '1', t: String(Date.now()) } })
  })
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey, true)
  const html = document.documentElement
  delete html.dataset.ckShell
  delete html.dataset.module
  html.style.removeProperty('--m-accent')
  html.style.removeProperty('--m-accent-2')
})
</script>

<template>
  <router-view v-if="isOverlay" />
  <div
    v-else
    class="app-root"
    :data-module="shellModule"
    :style="{ background: shellSkin.bg, '--m-accent': shellSkin.accent }"
  >
    <div class="app-ambient" aria-hidden="true" />

    <WindowChrome />
    <TopDock />

    <div class="app-body" :class="{ 'module-mode': isModuleRoute }">
      <LeftSidebar :count="activeModule ? statsMap[activeModule]?.count ?? null : null" />

      <main class="app-content" :class="{ 'is-home': !isModuleRoute }">
        <router-view />
      </main>

      <aside class="util-rail" aria-label="快捷工具">
        <button
          class="ur-avatar"
          type="button"
          :style="{ background: shellSkin.tile, color: shellSkin.tileInk }"
          :title="`${shellSkin.title} · 返回工作台`"
          aria-label="返回工作台"
          @click="router.push('/')"
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in shellIcon" :key="i" :d="d" />
          </svg>
        </button>
        <span class="ur-sep" />
        <button
          class="ur-btn"
          type="button"
          :title="`命令面板（${paletteHint}）`"
          aria-label="命令面板"
          @click="paletteState.open = true"
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in iconPaths('search')" :key="i" :d="d" />
          </svg>
        </button>
        <button class="ur-btn" type="button" title="快捷键帮助" aria-label="快捷键帮助" @click="helpRef?.toggle()">
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in iconPaths('help')" :key="i" :d="d" />
          </svg>
        </button>
        <button
          class="ur-btn"
          :class="{ active: route.path.startsWith('/settings') }"
          type="button"
          title="设置"
          aria-label="设置"
          @click="router.push('/settings')"
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in iconPaths('gear')" :key="i" :d="d" />
          </svg>
        </button>
      </aside>
    </div>

    <PalettePanel />
    <HelpOverlay ref="helpRef" />
  </div>
</template>

<style>
* {
  box-sizing: border-box;
}
html,
body,
#app {
  margin: 0;
  height: 100%;
}
body {
  font-family: var(--ck-font);
  background: #0f141d;
  color: #f3f7ff;
  overflow: hidden;
  user-select: none;
}

/* ==========================================================================
 * 壳级环境肤色：每个模块自带底色（背景 inline 自 moduleThemes），
 * 这里把全局 --ck-* 令牌重绑成「深色 + 半透明卡片 + 模块强调色」，
 * 各模块页面无需重写即可从浅色工具风过渡到启动器式暗色卡片风。
 * ========================================================================== */
.app-root {
  position: relative;
  isolation: isolate;
  display: flex;
  flex-direction: column;
  height: 100%;
  overflow: hidden;
  color-scheme: dark;
  color: #f4f7ff;
  --ck-surface: #121821;
  --ck-panel: rgba(255, 255, 255, 0.07);
  --ck-panel-solid: #141b28;
  --ck-panel-sunken: rgba(255, 255, 255, 0.045);
  --ck-panel-hover: rgba(255, 255, 255, 0.11);
  --ck-panel-glass: rgba(255, 255, 255, 0.07);
  --ck-glass: rgba(9, 13, 20, 0.24);
  --ck-glass-strong: rgba(9, 13, 20, 0.42);
  --ck-glass-line: rgba(255, 255, 255, 0.07);
  --ck-glass-shadow: 0 8px 28px rgba(0, 0, 0, 0.22);
  --ck-glass-shadow-hover: 0 14px 36px rgba(0, 0, 0, 0.3);
  --ck-on-surface: #f5f8ff;
  --ck-on-surface-2: rgba(236, 242, 253, 0.8);
  --ck-on-surface-3: rgba(220, 230, 247, 0.56);
  --ck-line: rgba(255, 255, 255, 0.1);
  --ck-line-strong: rgba(255, 255, 255, 0.22);
  --ck-scrim: rgba(3, 6, 12, 0.58);
  --ck-track: rgba(255, 255, 255, 0.12);
  --ck-accent: var(--m-accent, #a5c8ff);
  --ck-accent-hover: color-mix(in srgb, var(--ck-accent) 82%, #fff);
  --ck-accent-soft: color-mix(in srgb, var(--ck-accent) 18%, transparent);
  --ck-accent-contrast: #0c121c;
  --ck-success: #56e0a2;
  --ck-warning: #ffd166;
  --ck-danger: #ff7d95;
  --ck-danger-soft: color-mix(in srgb, #ff7d95 16%, transparent);
  --ck-shadow-e1: 0 1px 2px rgba(0, 0, 0, 0.24);
  --ck-shadow-e2: 0 8px 22px rgba(0, 0, 0, 0.26);
  --ck-shadow-e3: 0 18px 48px rgba(0, 0, 0, 0.4);
  --ck-focus-ring: 0 0 0 2px color-mix(in srgb, var(--m-accent, #a5c8ff) 58%, transparent);
  transition: background 280ms ease;
}
.app-ambient {
  position: absolute;
  inset: 0;
  z-index: 0;
  pointer-events: none;
  overflow: hidden;
}
.app-ambient::before {
  content: '';
  position: absolute;
  width: 620px;
  height: 620px;
  right: 4%;
  top: -340px;
  border-radius: 50%;
  background: color-mix(in srgb, var(--m-accent) 22%, transparent);
  filter: blur(130px);
  opacity: 0.55;
}
.app-ambient::after {
  content: '';
  position: absolute;
  left: 8%;
  bottom: -320px;
  width: 720px;
  height: 480px;
  border-radius: 50%;
  background: rgba(0, 0, 0, 0.3);
  filter: blur(110px);
}

/* 窗口顶栏融入环境底色；品牌名由 TopDock 承担，不再重复 */
.app-root .chrome {
  position: relative;
  z-index: 3;
}
.app-root .chrome .app-name {
  display: none;
}

.app-body {
  position: relative;
  z-index: 1;
  flex: 1;
  min-height: 0;
  display: flex;
}
.app-content {
  position: relative;
  z-index: 1;
  flex: 1;
  min-width: 0;
  min-height: 0;
  padding: 8px 20px 22px 22px;
  overflow: auto;
}
.app-content.is-home {
  padding: 8px 24px 24px 24px;
}

/* 右侧工具轨（参考启动器右边缘的快捷图标列） */
.util-rail {
  flex: none;
  width: 46px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  padding: 4px 0 14px;
}
.ur-avatar {
  display: grid;
  place-items: center;
  width: 36px;
  height: 36px;
  padding: 0;
  border: none;
  border-radius: 12px;
  cursor: pointer;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.3), inset 0 1px 0 rgba(255, 255, 255, 0.25);
  transition: transform 150ms cubic-bezier(0.16, 1, 0.3, 1);
}
.ur-avatar:hover {
  transform: translateY(-1px);
}
.ur-avatar svg {
  width: 19px;
  height: 19px;
}
.ur-sep {
  width: 22px;
  height: 1px;
  margin: 4px 0;
  background: rgba(255, 255, 255, 0.14);
}
.ur-btn {
  display: grid;
  place-items: center;
  width: 34px;
  height: 34px;
  padding: 0;
  border: none;
  border-radius: 11px;
  background: rgba(255, 255, 255, 0.06);
  color: rgba(238, 244, 255, 0.72);
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease;
}
.ur-btn:hover {
  background: rgba(255, 255, 255, 0.14);
  color: #fff;
}
.ur-btn.active {
  background: color-mix(in srgb, var(--m-accent) 26%, transparent);
  color: #fff;
}
.ur-btn svg {
  width: 16px;
  height: 16px;
}
@media (max-width: 1340px) {
  .util-rail {
    display: none;
  }
}

/* 模块页：左栏已展示模块名，内容区只保留各页自己的操作条 */
.app-root .app-body.module-mode .ck-page-header {
  height: 32px;
  justify-content: flex-end !important;
}
.app-root .app-body.module-mode .ck-page-header .left {
  display: none;
}
.app-root .app-body.module-mode .mods-head {
  min-height: 36px;
  justify-content: flex-end !important;
}
.app-root .app-body.module-mode .mods-head .mh-left {
  display: none;
}
.app-root[data-module='settings'] .ck-page-header {
  display: none;
}

/* ==========================================================================
 * 浮层令牌兜底：弹窗 / 确认框 / 右键菜单 / 下拉面板 / Toast 都 Teleport 到 body，
 * 脱离 .app-root 的局部令牌。壳把 data-ck-shell + --m-accent 同步到 <html>（见 syncShellRoot），
 * 这里给根元素补一套「深色不透明浮层 + 当前模块强调色」令牌，避免弹窗变浅色、强调色变蓝。
 * 模块需要更贴脸的配色（如 MOD 的暖黑暗金）时，由模块在 html[data-module=...] 上覆盖。
 * ========================================================================== */
html[data-ck-shell] {
  color-scheme: dark;
  --ck-surface: #121821;
  --ck-panel: #141b28;
  --ck-panel-solid: #141b28;
  --ck-panel-sunken: rgba(255, 255, 255, 0.055);
  --ck-panel-hover: rgba(255, 255, 255, 0.1);
  --ck-panel-glass: rgba(255, 255, 255, 0.07);
  --ck-glass: rgba(9, 13, 20, 0.24);
  --ck-glass-strong: rgba(9, 13, 20, 0.42);
  --ck-glass-line: rgba(255, 255, 255, 0.07);
  --ck-on-surface: #f2f6ff;
  --ck-on-surface-2: rgba(232, 240, 252, 0.8);
  --ck-on-surface-3: rgba(214, 224, 242, 0.56);
  --ck-line: rgba(255, 255, 255, 0.12);
  --ck-line-strong: rgba(255, 255, 255, 0.24);
  --ck-scrim: rgba(3, 6, 12, 0.58);
  --ck-track: rgba(255, 255, 255, 0.12);
  --ck-accent: var(--m-accent, #a5c8ff);
  --ck-accent-hover: color-mix(in srgb, var(--ck-accent) 82%, #fff);
  --ck-accent-soft: color-mix(in srgb, var(--ck-accent) 18%, transparent);
  --ck-accent-contrast: #0c121c;
  --ck-success: #56e0a2;
  --ck-warning: #ffd166;
  --ck-danger: #ff7d95;
  --ck-danger-soft: color-mix(in srgb, #ff7d95 16%, transparent);
  --ck-shadow-e1: 0 1px 2px rgba(0, 0, 0, 0.24);
  --ck-shadow-e2: 0 8px 22px rgba(0, 0, 0, 0.26);
  --ck-shadow-e3: 0 18px 48px rgba(0, 0, 0, 0.4);
  --ck-focus-ring: 0 0 0 2px color-mix(in srgb, var(--m-accent, #a5c8ff) 58%, transparent);
}
.stub-page {
  padding: 40px 0;
  color: var(--ck-on-surface-3);
  font-size: 13px;
}
</style>
