<script setup lang="ts">
/**
 * 壳根组件（M4）：窗口 chrome + 内容区 + 全局浮层（W-02 面板 / G-02 帮助）+ 全局热键。
 * brief §3：顶栏只承载窗口 chrome 与 ⌘K；accent 由设置切片应用到 CSS 变量。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { currentPlatform, deepLinkTake, escStack, initPlatform, listenTopic } from '@ck/kernel'
import WindowChrome from './shell/WindowChrome.vue'
import SideRail from './shell/SideRail.vue'
import PalettePanel from './shell/PalettePanel.vue'
import HelpOverlay from './shell/HelpOverlay.vue'
import { paletteState } from './shell/paletteState'
import { useSettingsStore } from './shell/settings'

const router = useRouter()
const route = useRoute()
const settings = useSettingsStore()
const helpRef = ref<{ toggle: () => void } | null>(null)
/** 截图选区覆盖层是独立透明窗口：不能套主窗的顶栏、内边距和不透明底妆 */
const isOverlay = computed(
  () => route.name === 'screenshot-overlay' || window.location.hash.startsWith('#/screenshot/overlay')
)

function onKey(e: KeyboardEvent) {
  if (isOverlay.value) return
  const el = e.target as HTMLElement | null
  const typing = el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)

  // Esc 分发器（brief §7）：capture 阶段先走 Esc 栈；栈消费了本次按键，
  // 就拦住 ConfirmDialog 等组件的自行处理（组件只作栈空时的兜底）。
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
  // ⌘/Ctrl+[ 返回工作台（brief W-01 返回路径）
  if ((e.ctrlKey || e.metaKey) && e.key === '[') {
    e.preventDefault()
    void router.push('/')
  }
}

/** 把 nxm:// 链接转成 MOD 模块路由（带 query.nxm，ModsPage 挂载/监听后自动下载） */
function routeDeepLink(url: string) {
  if (!url.startsWith('nxm://')) return
  const m = /^nxm:\/\/([^/?#]+)\//.exec(url)
  const game = m ? m[1] : ''
  // 路由用 Nexus 的游戏 slug（与本地 gameId 一致，如 cyberpunk2077）
  const path = game ? `/mods/games/${encodeURIComponent(game)}` : '/mods'
  void router.push({ path, query: { nxm: url } })
}

/** 取出 Rust 侧暂存的深链（原子取走；事件只是「来活了」的信号，避免重复处理） */
async function drainDeepLinks() {
  try {
    const urls = await deepLinkTake()
    for (const url of urls) routeDeepLink(url)
  } catch {
    /* 浏览器预览没有该命令，忽略 */
  }
}

onMounted(() => {
  // 首帧即写入平台标记，再在 Tauri 内用 os.platform() 二次校正（CSS 令牌层据此分化）
  document.documentElement.dataset.platform = currentPlatform()
  void initPlatform()
  // capture：Esc 分发必须先于组件层 listener
  window.addEventListener('keydown', onKey, true)
  void settings.init()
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
  // 覆盖层窗口里不能响应，否则会把正在进行的截图页面路由冲掉。
  void listenTopic('ck.screenshot', () => {
    if (isOverlay.value) return
    void router.push({ path: '/screenshot', query: { capture: '1', t: String(Date.now()) } })
  })
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey, true)
})
</script>

<template>
  <router-view v-if="isOverlay" />
  <div v-else class="app-root">
    <WindowChrome />
    <div class="app-body">
      <SideRail @help="helpRef?.toggle()" />
      <main class="app-content">
        <router-view />
      </main>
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
  background: var(--ck-surface);
  color: var(--ck-on-surface);
  overflow: hidden;
  user-select: none;
}
.app-root {
  display: flex;
  flex-direction: column;
  height: 100%;
  /* AppMgr 的"底妆"：三层柔光叠在淡紫底上，玻璃层（顶栏/侧栏/卡片）透出这一层 */
  background: var(--ck-glow-a), var(--ck-glow-b), var(--ck-glow-c), var(--ck-surface);
}
/* 顶栏全宽 + 侧栏/主区两栏（对齐 x-hub 壳骨架）；侧栏全透明，底妆仍由 app-root 提供 */
.app-body {
  flex: 1;
  min-height: 0;
  display: flex;
}
.app-content {
  flex: 1;
  min-width: 0;
  min-height: 0;
  padding: 24px 28px 28px;
  overflow: auto;
}
.stub-page {
  padding: 40px 0;
  color: var(--ck-on-surface-3);
  font-size: 13px;
}
.hub-card {
  width: auto;
  min-height: 112px;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  box-shadow: var(--ck-shadow-e1);
  padding: 16px;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  cursor: pointer;
  transition: box-shadow var(--ck-dur) var(--ck-ease), border-color var(--ck-dur) var(--ck-ease), transform var(--ck-dur) var(--ck-ease);
}
.hub-card:hover {
  box-shadow: var(--ck-shadow-e2);
  border-color: color-mix(in srgb, var(--ck-accent) 32%, transparent);
  transform: translateY(-1px);
}
.hub-card-title {
  font-size: 14px;
  font-weight: 600;
}
.hub-card-count {
  font-size: 22px;
  color: var(--ck-on-surface-2);
}
</style>
