import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import { buildRouter } from './router'
import { registry } from './registry'
import '@ck/ui/tokens.css'
import '@ck/ui/controls.css'

const app = createApp(App)
const pinia = createPinia()

// 模块 Pinia 切片：壳统一 install（契约 installStore）
for (const m of registry.all()) {
  m.installStore?.({ pinia })
}

app.use(pinia)
const router = buildRouter()
app.use(router)
app.mount('#app')

/** 启动页最短停留（从窗口真正可见开始算） */
const SPLASH_MS = 720
const splashStart = performance.now()
/** 窗口真正露脸的时刻；0 = 还没显示 */
let revealedAt = 0

/**
 * 显示窗口。
 *
 * tauri.conf 里窗口是 `visible: false`：Windows 冷启动时 WebView2 初始化要 1~3 秒，
 * 这段时间里如果窗口已经可见，用户看到的就是一个纯黑的空 HWND（「从 0 启动黑屏」）。
 * 所以等 JS 跑起来（DOM 里已有 #ck-splash）再 show —— 第一眼看到的就是启动页。
 *
 * ⚠ 不能用 requestAnimationFrame 等「第一帧画完」：visible:false 时页面处于 hidden，
 * 浏览器根本不跑 rAF，等它就是死锁（实测：窗口一直不出现，只能靠 Rust 兜底）。
 */
async function revealWindow() {
  if (!('__TAURI_INTERNALS__' in window)) {
    revealedAt = performance.now()
    return
  }
  try {
    const { getCurrentWindow } = await import('@tauri-apps/api/window')
    const w = getCurrentWindow()
    await w.show()
    await w.setFocus()
    revealedAt = performance.now()
  } catch {
    /* 窗口不可用时忽略（浏览器调试） */
  }
}

function dismissSplash() {
  const el = document.getElementById('ck-splash')
  if (!el || el.classList.contains('is-done')) return
  const base = revealedAt || splashStart
  const wait = Math.max(0, SPLASH_MS - (performance.now() - base))
  window.setTimeout(() => {
    el.classList.add('is-done')
    window.setTimeout(() => el.remove(), 420)
  }, wait)
}

/**
 * 启动序列（必须**串行**）：
 * 1. 先把窗口显示出来（DOM 里已有 #ck-splash，第一眼就是启动页）；
 * 2. 再等路由首帧就绪；
 * 3. 撤启动页（并从「可见」起至少停 SPLASH_MS）。
 *
 * 两步并行过：路由先就绪时 revealedAt 还是 0，计时退化成「从模块加载算」，
 * 冷启动慢的机器上启动页被整段吃掉，窗口露脸时已经是主界面。
 */
async function boot() {
  await revealWindow()
  await router.isReady()
  dismissSplash()
}

/**
 * 截图覆盖层 / 钉图浮窗是独立辅助窗口：不需要启动页，也不该在冻结帧铺好前自己 show()
 * （覆盖层由 Rust 侧 shell_overlay_ready 统一显示与聚焦）。
 */
const isAuxWindow =
  window.location.hash.startsWith('#/screenshot/overlay') ||
  window.location.hash.startsWith('#/screenshot/pin')
if (isAuxWindow) {
  document.getElementById('ck-splash')?.remove()
  void router.isReady()
} else {
  void boot()
  // 兜底：前端卡住（数据层异常等）时最多 6s 也要把启动页撤掉
  window.setTimeout(dismissSplash, 6000)
}

// 错误边界（白屏诊断）：渲染错误 / 未捕获异常 / 未处理 rejection 一律可见
function showFatal(msg: string) {
  if (typeof document === 'undefined') return
  let el = document.getElementById('ck-fatal')
  if (!el) {
    el = document.createElement('div')
    el.id = 'ck-fatal'
    el.setAttribute(
      'style',
      'position:fixed;left:0;right:0;bottom:0;z-index:9999;background:#7f1d1d;color:#fff;' +
        'font:12px/18px ui-monospace,Consolas,monospace;padding:10px 14px;white-space:pre-wrap;max-height:40vh;overflow:auto'
    )
    document.body.appendChild(el)
  }
  el.textContent = `[渲染错误] ${msg}`.slice(0, 4000)
}

app.config.errorHandler = (err) => {
  console.error('[ck] vue error', err)
  showFatal(String((err as Error)?.stack ?? err))
}
window.addEventListener('error', (e) => showFatal(String(e.error?.stack ?? e.message)))
window.addEventListener('unhandledrejection', (e) => showFatal(String((e.reason as Error)?.stack ?? e.reason)))
