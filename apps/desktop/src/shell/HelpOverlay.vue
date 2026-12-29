<script setup lang="ts">
/**
 * G-02 快捷键帮助浮层（'?' 唤起，escStack 'help' 层）。
 * 内容与设置页「常规」节的清单同源（此处独立渲染，brief 要求帮助为独立浮层）。
 */
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { escStack, usePlatform } from '@ck/kernel'
import { CloseButton } from '@ck/ui'

const open = ref(false)
const { isMac, shortcut } = usePlatform()

const SHORTCUTS = [
  [shortcut('palette'), '命令面板（任何位置）'],
  [isMac ? '⌥ Space' : 'Ctrl + Alt + Space', '命令面板（全局热键）'],
  [shortcut('capture'), '快速截图（全局热键）'],
  ['?', '快捷键帮助（本浮层）'],
  ['Esc', '逐层退出：浮层 → 多选 → 编辑器 → 全屏'],
  [shortcut('back'), '返回工作台'],
  ['↑↓ / Enter', '命令面板选择与执行'],
  [shortcut('save'), '技能编辑器保存'],
  ['双击', '应用卡 / 技能行 / 命令行启动'],
  ['长按 450ms', '应用卡进入多选'],
]

function toggle() {
  if (open.value) {
    escStack.pop('help')
    open.value = false
  } else {
    escStack.push('help', () => {
      open.value = false
      return true
    })
    open.value = true
  }
}

function onKey(e: KeyboardEvent) {
  const el = e.target as HTMLElement | null
  const typing = el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
  if (typing) return
  if (e.key === '?') {
    e.preventDefault()
    toggle()
  }
}

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))

defineExpose({ toggle })
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="scrim" @click.self="toggle">
      <div class="help">
        <div class="head">
          <h2>快捷键</h2>
          <span class="spacer" />
          <span class="hint">按 ? 或 Esc 关闭</span>
          <CloseButton :size="26" @close="toggle" />
        </div>
        <div v-for="[k, d] in SHORTCUTS" :key="k" class="row">
          <span class="key mono">{{ k }}</span>
          <span class="desc">{{ d }}</span>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.scrim {
  position: fixed;
  inset: 0;
  background: var(--ck-scrim);
  z-index: 110;
  display: grid;
  place-items: center;
}
.help {
  width: 480px;
  max-height: 520px;
  overflow: auto;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel-solid, var(--ck-panel));
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 20px;
}
.head {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 12px;
}
.head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 500;
}
.hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.spacer {
  flex: 1;
}
.row {
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 7px 0;
  border-bottom: 1px solid var(--ck-line);
  font-size: 13px;
}
.row:last-child {
  border-bottom: none;
}
.key {
  width: 180px;
  flex: none;
  color: var(--ck-accent);
}
.desc {
  color: var(--ck-on-surface-2);
}
.mono {
  font-family: var(--ck-mono);
}
</style>
