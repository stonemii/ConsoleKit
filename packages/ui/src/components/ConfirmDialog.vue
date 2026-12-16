<script setup lang="ts">
import { onMounted, onBeforeUnmount } from 'vue'
/**
 * 确认框（F-01）：brief §5.2 —— 必须回显对象与后果，禁止只写"确定吗"。
 * Esc 逐层退出由页面层经 kernel escStack 注册（ui 不依赖 kernel，方案 §5 依赖图）。
 */
const props = defineProps<{
  open: boolean
  title: string
  /** 后果说明（必填语义："将终止 3 个子进程"） */
  description: string
  /** 可选回显清单（PID 列表等，等宽字体） */
  detail?: string[]
  confirmText?: string
  danger?: boolean
  /** 确认后的异步处理中：禁用按钮、禁止关闭（防止重复提交/关掉看不到结果） */
  busy?: boolean
}>()

const emit = defineEmits<{ confirm: []; cancel: [] }>()

// Esc 兜底：栈空时（或 capture 分发未消费时）由组件自行响应 Esc 取消。
// 栈消费时 App.vue 的 capture 分发器会 stopPropagation，此处收不到。
function onDlgKey(e: KeyboardEvent) {
  if (props.open && !props.busy && e.key === 'Escape') {
    emit('cancel')
  }
}
onMounted(() => window.addEventListener('keydown', onDlgKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onDlgKey))
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="ck-confirm-scrim" @click.self="!busy && emit('cancel')">
      <div class="ck-confirm" role="alertdialog" :aria-label="title">
        <div class="head">
          <span class="icon" :class="{ danger }">!</span>
          <div class="titles">
            <div class="title">{{ title }}</div>
            <slot name="subtitle" />
          </div>
        </div>
        <p class="desc">{{ description }}</p>
        <div v-if="detail?.length" class="detail">
          <div v-for="line in detail" :key="line" class="line">{{ line }}</div>
        </div>
        <div class="foot">
          <span class="hint">Enter 确认 · Esc 取消</span>
          <div class="buttons">
            <button class="btn ghost" type="button" :disabled="busy" @click="emit('cancel')">取消</button>
            <button
              class="btn"
              :class="danger ? 'danger' : 'primary'"
              type="button"
              :disabled="busy"
              @click="!busy && emit('confirm')"
            >
              {{ busy ? '处理中…' : (confirmText ?? '确认') }}
            </button>
          </div>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.ck-confirm-scrim {
  animation: ck-fade 0.16s var(--ck-ease) both;
  position: fixed;
  inset: 0;
  background: var(--ck-scrim);
  backdrop-filter: blur(2px);
  display: grid;
  place-items: center;
  z-index: 100;
}
.ck-confirm {
  animation: ck-rise 0.22s var(--ck-ease-emph) both;
  width: 480px;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel); /* 浮层强制不透明（brief §10） */
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 24px;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.head {
  display: flex;
  align-items: center;
  gap: 12px;
}
.icon {
  width: 32px;
  height: 32px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 600;
  box-shadow: 0 0 0 4px color-mix(in srgb, var(--ck-accent) 8%, transparent);
}
.icon.danger {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.titles {
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.title {
  font-size: 15px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.desc {
  margin: 0;
  font-size: 12px;
  line-height: 19px;
  color: var(--ck-on-surface-2);
}
.detail {
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.line {
  font-family: var(--ck-mono);
  font-size: 11px;
  line-height: 16px;
  color: var(--ck-on-surface-2);
}
.foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.buttons {
  display: flex;
  gap: 8px;
}
</style>
