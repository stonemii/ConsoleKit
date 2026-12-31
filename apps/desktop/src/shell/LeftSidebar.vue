<script setup lang="ts">
/**
 * 可完全隐藏的左侧栏（v0.3.92）：
 * - 默认不占位、不显示；鼠标移到窗口左边缘时才出现「展开侧栏」按钮；
 * - 点击按钮以悬浮抽屉形式展开（首页显示工作台身份，模块页显示模块身份，设置页显示设置身份）；
 * - 抽屉带遮罩，点遮罩 / 收起按钮 / Esc / 路由切换都会关闭。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { shortcut } from '@ck/kernel'
import { registry } from '../registry'
import ModuleIdentity from './ModuleIdentity.vue'
import { paletteState } from './paletteState'
import { iconPaths } from './moduleThemes'
import { useSettingsStore } from './settings'

const props = defineProps<{ count?: number | null }>()

const route = useRoute()
const router = useRouter()
const settings = useSettingsStore()

const open = ref(false)
/** 抽屉宽度：拖动右缘调整并记住偏好 */
const drawerWidth = ref(236)
const LS_DRAWER_W = 'ck:shell:sidebarWidth'
try {
  const w = Number(localStorage.getItem(LS_DRAWER_W) ?? 0)
  if (w >= 200 && w <= 480) drawerWidth.value = w
} catch {
  /* ignore */
}
function startDrawerResize(e: PointerEvent) {
  e.preventDefault()
  const startX = e.clientX
  const startW = drawerWidth.value
  const move = (ev: PointerEvent) => {
    drawerWidth.value = Math.min(480, Math.max(200, startW + ev.clientX - startX))
  }
  const up = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', up)
    try {
      localStorage.setItem(LS_DRAWER_W, String(drawerWidth.value))
    } catch {
      /* ignore */
    }
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', up)
}
const moduleIds = registry.ids() as string[]

const activeModule = computed(() => {
  const seg = route.path.split('/')[1] ?? ''
  return moduleIds.includes(seg) ? seg : ''
})
const isHome = computed(() => route.path === '/')
const identityId = computed(() => {
  if (activeModule.value) return activeModule.value
  if (route.path.startsWith('/settings')) return 'settings'
  return ''
})

const greeting = computed(() => {
  const h = new Date().getHours()
  if (h < 6) return '夜深了'
  if (h < 12) return '早上好'
  if (h < 14) return '中午好'
  if (h < 18) return '下午好'
  return '晚上好'
})

const lastVisitLabel = computed(() => {
  if (!settings.lastPath || settings.lastPath === '/') return ''
  const domain = settings.lastPath.split('/')[1] ?? ''
  if (domain === 'settings') return '设置'
  const mod = registry.all().find((m) => m.id === domain)
  return mod?.title ?? settings.lastPath
})

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape' && open.value) {
    open.value = false
    e.preventDefault()
    e.stopPropagation()
  }
}

watch(
  () => route.fullPath,
  () => {
    open.value = false
  }
)

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <div class="left-sidebar" :class="{ 'is-open': open }">
    <div v-if="open" class="ls-scrim" aria-hidden="true" @click="open = false" />

    <transition name="ls-drawer">
      <aside v-if="open" class="ls-drawer" :style="{ width: drawerWidth + 'px' }" aria-label="侧边栏">
        <button
          class="ls-collapse"
          type="button"
          title="收起侧边栏（Esc）"
          aria-label="收起侧边栏"
          @click="open = false"
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
            <path d="M9.8 3.8 5.6 8l4.2 4.2" />
          </svg>
        </button>

        <div class="ls-resizer" title="拖动调整侧边栏宽度" @pointerdown="startDrawerResize" />

        <div class="ls-body">
          <!-- 模块 / 设置：复用模块身份组件 -->
          <ModuleIdentity
            v-if="identityId"
            :module-id="identityId"
            :count="identityId === activeModule ? props.count ?? null : null"
          />

          <!-- 工作台：首页身份 -->
          <div v-else-if="isHome" class="ls-home">
            <div class="hi-top">
              <div class="hi-logo" aria-hidden="true">
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">
                  <path d="M16.5 7.4A6.6 6.6 0 1 0 16.5 16.6" />
                  <path d="M10.2 8.6 14 12l-3.8 3.4" />
                </svg>
              </div>
              <h1>我的工作台</h1>
              <div class="hi-en">CONSOLEKIT · WORKBENCH</div>
              <p class="hi-desc">一个壳，装下所有常用模块。挑一张卡片继续今天的事。</p>
              <div class="hi-meta">
                <span>{{ registry.all().length }} 个模块在线</span>
                <i class="hi-dot" aria-hidden="true" />
                <span>{{ greeting }}</span>
              </div>
              <button
                v-if="lastVisitLabel"
                class="last-visit"
                type="button"
                @click="router.push(settings.lastPath)"
              >
                上次停在：{{ lastVisitLabel }} →
              </button>
            </div>

            <div class="hi-foot">
              <button class="hi-primary" type="button" @click="paletteState.open = true">
                打开命令面板
                <kbd>{{ shortcut('palette') }}</kbd>
              </button>
              <button class="hi-gear" type="button" title="设置" aria-label="设置" @click="router.push('/settings')">
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                  <path v-for="(d, i) in iconPaths('gear')" :key="i" :d="d" />
                </svg>
              </button>
            </div>
          </div>
        </div>
      </aside>
    </transition>

    <!-- 左边缘热区：只有鼠标移到窗口最左侧才出现展开按钮 -->
    <div v-if="!open" class="ls-edge">
      <button
        class="ls-open-btn"
        type="button"
        title="展开侧边栏"
        aria-label="展开侧边栏"
        @click="open = true"
      >
        <svg class="ls-open-chevron" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
          <path d="M6.2 3.8 10.4 8l-4.2 4.2" />
        </svg>
      </button>
    </div>
  </div>
</template>

<style scoped>
.left-sidebar {
  position: absolute;
  inset: 0;
  z-index: 20;
  pointer-events: none;
}
.ls-scrim {
  position: absolute;
  inset: 0;
  pointer-events: auto;
  background: rgba(4, 6, 10, 0.42);
  backdrop-filter: blur(1.5px);
  -webkit-backdrop-filter: blur(1.5px);
}
.ls-drawer {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  width: 236px;
  display: flex;
  flex-direction: column;
  pointer-events: auto;
  overflow: hidden;
  border-right: 1px solid rgba(255, 255, 255, 0.13);
  border-radius: 0 18px 18px 0;
  background:
    radial-gradient(120% 70% at 0% 0%, color-mix(in srgb, var(--m-accent) 20%, transparent), transparent 60%),
    linear-gradient(165deg, rgba(18, 20, 28, 0.97) 0%, rgba(9, 11, 16, 0.98) 100%);
  box-shadow: 24px 0 68px rgba(0, 0, 0, 0.5), inset -1px 0 0 rgba(255, 255, 255, 0.05);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  color: #f4f7ff;
}
.ls-resizer {
  position: absolute;
  top: 0;
  right: 0;
  bottom: 0;
  width: 6px;
  cursor: col-resize;
  z-index: 4;
}
.ls-resizer:hover {
  background: color-mix(in srgb, var(--m-accent, #a5c8ff) 45%, transparent);
}
.ls-collapse {
  position: absolute;
  top: 10px;
  right: 10px;
  z-index: 2;
  display: grid;
  place-items: center;
  width: 26px;
  height: 26px;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.12);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.06);
  color: rgba(240, 245, 255, 0.75);
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease;
}
.ls-collapse:hover {
  background: rgba(255, 255, 255, 0.15);
  color: #fff;
}
.ls-collapse svg {
  width: 14px;
  height: 14px;
}
.ls-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
}
.ls-body::-webkit-scrollbar {
  width: 6px;
}
.ls-body::-webkit-scrollbar-thumb {
  background: rgba(255, 255, 255, 0.14);
  border-radius: 999px;
}

/* ---- 工作台身份（与模块身份栏同构） ---- */
.ls-home {
  min-height: 100%;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 18px;
  padding: 20px 16px 18px;
}
.hi-logo {
  display: grid;
  place-items: center;
  width: 70px;
  height: 70px;
  border-radius: 18px;
  background: linear-gradient(155deg, #ffffff 0%, #dbe6f6 100%);
  color: #142033;
  box-shadow: 0 12px 28px rgba(0, 0, 0, 0.32), inset 0 1px 0 rgba(255, 255, 255, 0.5);
}
.hi-logo svg {
  width: 34px;
  height: 34px;
}
.hi-top h1 {
  margin: 16px 0 0;
  font-size: 24px;
  line-height: 1.15;
  font-weight: 800;
  letter-spacing: 0.01em;
  color: #fff;
  text-shadow: 0 2px 14px rgba(0, 0, 0, 0.28);
}
.hi-en {
  margin-top: 6px;
  font-family: var(--ck-mono);
  font-size: 9.5px;
  font-weight: 600;
  letter-spacing: 0.16em;
  color: color-mix(in srgb, var(--m-accent) 72%, #fff);
  opacity: 0.9;
}
.hi-desc {
  margin: 12px 0 0;
  font-size: 12px;
  line-height: 1.7;
  color: rgba(236, 242, 255, 0.66);
}
.hi-meta {
  margin-top: 14px;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 10.5px;
  color: rgba(236, 242, 255, 0.58);
}
.hi-dot {
  width: 4px;
  height: 4px;
  border-radius: 50%;
  background: #6fe3a8;
  box-shadow: 0 0 8px #6fe3a8;
}
.last-visit {
  margin-top: 12px;
  padding: 4px 9px;
  border: 1px solid rgba(255, 255, 255, 0.12);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.06);
  color: rgba(240, 246, 255, 0.82);
  font-family: var(--ck-font);
  font-size: 10.5px;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease;
}
.last-visit:hover {
  background: rgba(255, 255, 255, 0.13);
  border-color: rgba(255, 255, 255, 0.26);
}
.hi-foot {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.hi-primary {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  width: 100%;
  height: 38px;
  border: none;
  border-radius: 9px;
  background: #f3f6fc;
  color: #101723;
  font-family: var(--ck-font);
  font-size: 12.5px;
  font-weight: 700;
  letter-spacing: 0.02em;
  cursor: pointer;
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.24);
  transition: transform 150ms cubic-bezier(0.16, 1, 0.3, 1), background 150ms ease;
}
.hi-primary:hover {
  background: #fff;
  transform: translateY(-1px);
}
.hi-primary kbd {
  font-family: var(--ck-mono);
  font-size: 9.5px;
  font-weight: 600;
  padding: 2px 5px;
  border-radius: 4px;
  background: rgba(16, 23, 35, 0.09);
  color: #3c4859;
}
.hi-gear {
  align-self: center;
  display: grid;
  place-items: center;
  width: 34px;
  height: 30px;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.1);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.07);
  color: rgba(240, 245, 255, 0.75);
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease;
}
.hi-gear:hover {
  background: rgba(255, 255, 255, 0.15);
  color: #fff;
}
.hi-gear svg {
  width: 15px;
  height: 15px;
}

/* ---- 左边缘热区与圆形展开按钮（无文字） ---- */
.ls-edge {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  width: 14px;
  pointer-events: auto;
  z-index: 22;
  transition: width 160ms ease;
}
.ls-edge:hover {
  width: 54px;
}
.ls-open-btn {
  position: absolute;
  left: 7px;
  top: 50%;
  transform: translate(-10px, -50%);
  display: grid;
  place-items: center;
  width: 34px;
  height: 34px;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.18);
  border-radius: 50%;
  background: linear-gradient(160deg, rgba(34, 38, 50, 0.94), rgba(12, 14, 20, 0.96));
  color: rgba(240, 245, 255, 0.86);
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.42), inset 0 1px 0 rgba(255, 255, 255, 0.12);
  cursor: pointer;
  opacity: 0;
  pointer-events: none;
  transition: opacity 160ms ease, transform 180ms cubic-bezier(0.16, 1, 0.3, 1), color 140ms ease,
    border-color 140ms ease, background 140ms ease, box-shadow 140ms ease;
}
.ls-edge:hover .ls-open-btn {
  opacity: 1;
  pointer-events: auto;
  transform: translate(0, -50%);
}
.ls-open-btn:hover {
  color: #fff;
  border-color: color-mix(in srgb, var(--m-accent) 62%, transparent);
  background: linear-gradient(160deg, color-mix(in srgb, var(--m-accent) 30%, #20242e), rgba(12, 14, 20, 0.97));
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.48), 0 0 0 3px color-mix(in srgb, var(--m-accent) 18%, transparent);
}
.ls-open-chevron {
  width: 16px;
  height: 16px;
}

/* ---- 抽屉过渡 ---- */
.ls-drawer-enter-active,
.ls-drawer-leave-active {
  transition: transform 220ms cubic-bezier(0.16, 1, 0.3, 1), opacity 180ms ease;
}
.ls-drawer-enter-from,
.ls-drawer-leave-to {
  transform: translateX(-100%);
  opacity: 0.4;
}
</style>
