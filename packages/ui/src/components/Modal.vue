<script setup lang="ts">
import { onBeforeUnmount, ref, watch, nextTick } from 'vue'

/**
 * 通用对话框外壳。
 *
 * 之前每个页面都手写一遍 `scrim + dlg-head + dlg-foot`，导致：
 * 有的能点遮罩关闭有的不能、有的 Esc 有效有的没有、滚动锁各写各的。
 * 这里把这些行为收口到一处，页面只负责内容与底部按钮。
 *
 * Esc 与 kernel 的 escStack 关系：App 层 capture 分发会 stopPropagation，
 * 所以栈消费时这里收不到 Esc；栈空时由这里兜底关闭，和 ConfirmDialog 一致。
 */
// ⚠ 布尔 prop 没写默认值时 Vue 会补成 false（不是 undefined），
// 所以"默认允许点遮罩关闭"必须显式声明，否则遮罩点击永远无效。
const props = withDefaults(
  defineProps<{
    open: boolean
    title?: string
    /** 宽档（表格、列表类内容）；窄档适合表单与确认 */
    wide?: boolean
    /** 超宽档（依赖/冲突对比、双栏对照这类需要大画面的内容） */
    xl?: boolean
    /** 点遮罩是否关闭（默认 true）。破坏性操作可置 false 防误触 */
    dismissable?: boolean
    /** 标题右侧的小字说明 */
    subtitle?: string
    /** 层级：嵌套弹窗（如从"部署中心"里再开一个）必须传更大的值，否则会被下面的盖住 */
    layer?: number
  }>(),
  { dismissable: true, layer: 40 }
)

const emit = defineEmits<{ close: [] }>()

const box = ref<HTMLElement | null>(null)
let lastFocus: HTMLElement | null = null

function requestClose() {
  if (!props.dismissable) return
  emit('close')
}

function onKey(e: KeyboardEvent) {
  if (!props.open) return
  if (e.key === 'Escape') {
    e.stopPropagation()
    emit('close')
    return
  }
  // 简易焦点陷阱：Tab 在对话框内循环
  if (e.key === 'Tab' && box.value) {
    const items = box.value.querySelectorAll<HTMLElement>(
      'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'
    )
    const list = Array.from(items).filter((el) => !el.hasAttribute('disabled'))
    if (!list.length) return
    const first = list[0]
    const last = list[list.length - 1]
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault()
      last.focus()
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault()
      first.focus()
    }
  }
}

function lockScroll(lock: boolean) {
  document.body.style.overflow = lock ? 'hidden' : ''
}

watch(
  () => props.open,
  async (open) => {
    if (open) {
      lastFocus = document.activeElement as HTMLElement | null
      lockScroll(true)
      window.addEventListener('keydown', onKey, true)
      await nextTick()
      // 焦点落在第一个输入框（有的话），否则落在对话框本体
      const target =
        box.value?.querySelector<HTMLElement>('textarea, input, select') ?? box.value
      target?.focus()
    } else {
      lockScroll(false)
      window.removeEventListener('keydown', onKey, true)
      lastFocus?.focus?.()
      lastFocus = null
    }
  },
  { immediate: true }
)

onBeforeUnmount(() => {
  lockScroll(false)
  window.removeEventListener('keydown', onKey, true)
})
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="ck-modal-scrim" :style="{ zIndex: layer }" @click.self="requestClose">
      <div
        ref="box"
        class="ck-modal"
        :class="{ wide, xl }"
        role="dialog"
        aria-modal="true"
        :aria-label="title ?? ''"
        tabindex="-1"
      >
        <div class="ck-modal-head">
          <h2>
            <slot name="title">{{ title }}</slot>
            <span v-if="subtitle" class="ck-modal-sub">{{ subtitle }}</span>
          </h2>
          <button class="ck-modal-x" type="button" aria-label="关闭" @click="emit('close')">✕</button>
        </div>
        <div class="ck-modal-body">
          <slot />
        </div>
        <div v-if="$slots.foot" class="ck-modal-foot">
          <slot name="foot" />
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.ck-modal-scrim {
  animation: ck-fade 0.16s var(--ck-ease) both;
  position: fixed;
  inset: 0;
  z-index: 40;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: var(--ck-scrim);
  backdrop-filter: blur(2px);
}
.ck-modal {
  animation: ck-rise 0.22s var(--ck-ease-emph) both;
  width: 100%;
  max-width: 460px;
  max-height: calc(100vh - 64px);
  display: flex;
  flex-direction: column;
  border: 1px solid var(--ck-line-strong);
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  box-shadow: var(--ck-shadow-e3);
  outline: none;
}
.ck-modal.wide {
  max-width: 640px;
}
.ck-modal.xl {
  max-width: min(1180px, calc(100vw - 48px));
}
.ck-modal.xl .ck-modal-body {
  min-height: 56vh;
  padding: 8px 20px 16px;
}
.ck-modal-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 14px 16px 10px;
}
.ck-modal-head h2 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--ck-on-surface);
  display: flex;
  align-items: baseline;
  gap: 8px;
}
.ck-modal-sub {
  font-size: 10px;
  font-weight: 400;
  color: var(--ck-on-surface-3);
}
.ck-modal-x {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 12px;
  cursor: pointer;
  padding: 2px 4px;
  border-radius: var(--ck-radius-s);
}
.ck-modal-x:hover {
  color: var(--ck-on-surface);
  background: var(--ck-panel-sunken);
}
.ck-modal-body {
  padding: 2px 16px 12px;
  overflow-y: auto;
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.ck-modal-foot {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
  padding: 10px 16px 14px;
  border-top: 1px solid var(--ck-line);
}
</style>
