<script setup lang="ts">
/**
 * 截图工具栏下拉选择器（颜色 / 矩形效果）。
 * 用自定义下拉替代平铺色块，避免工具栏过长；样式自包含，
 * 同时兼容主窗编辑器和独立全屏覆盖层窗口。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'

export interface PickerOption {
  id: string
  label: string
  color?: string
  hint?: string
}

const props = defineProps<{
  modelValue: string
  options: PickerOption[]
  kind: 'color' | 'rect-style'
  title?: string
  ariaLabel?: string
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string]
}>()

const open = ref(false)
const dropUp = ref(false)
const rootEl = ref<HTMLElement | null>(null)
const current = computed(() => props.options.find((o) => o.id === props.modelValue))

function toggle() {
  if (!open.value && rootEl.value) {
    const r = rootEl.value.getBoundingClientRect()
    dropUp.value = window.innerHeight - r.bottom < 170 && r.top > 170
  }
  open.value = !open.value
}

function pick(id: string) {
  emit('update:modelValue', id)
  open.value = false
}

function onCustomColor(e: Event) {
  emit('update:modelValue', (e.target as HTMLInputElement).value)
  open.value = false
}

function onDocPointerDown(e: PointerEvent) {
  if (open.value && rootEl.value && !rootEl.value.contains(e.target as Node)) {
    open.value = false
  }
}

function onDocKeyDown(e: KeyboardEvent) {
  if (e.key === 'Escape' && open.value) {
    e.preventDefault()
    e.stopPropagation()
    open.value = false
  }
}

onMounted(() => {
  document.addEventListener('pointerdown', onDocPointerDown, true)
  document.addEventListener('keydown', onDocKeyDown, true)
})
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', onDocPointerDown, true)
  document.removeEventListener('keydown', onDocKeyDown, true)
})
</script>

<template>
  <div ref="rootEl" class="pk-root" @pointerdown.stop>
    <button
      type="button"
      class="pk-trigger"
      :class="{ on: open }"
      :title="title"
      :aria-label="ariaLabel"
      :aria-expanded="open"
      @click.stop="toggle"
    >
      <span v-if="kind === 'color'" class="pk-dot" :style="{ background: modelValue }" />
      <span v-else class="pk-label">{{ current?.label ?? '描边方框' }}</span>
      <svg class="pk-caret" viewBox="0 0 24 24" width="11" height="11" fill="none" stroke="currentColor"
        stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M6 9l6 6 6-6" />
      </svg>
    </button>

    <div v-if="open" class="pk-menu" :class="[`pk-${kind}`, { up: dropUp }]" @pointerdown.stop @click.stop>
      <template v-if="kind === 'color'">
        <div class="pk-grid">
          <button
            v-for="o in options"
            :key="o.id"
            type="button"
            class="pk-color"
            :class="{ active: modelValue.toLowerCase() === o.id.toLowerCase() }"
            :style="{ background: o.color }"
            :title="o.label"
            :aria-label="o.label"
            @click="pick(o.id)"
          />
          <label class="pk-custom" title="自定义颜色">
            <input type="color" :value="modelValue" aria-label="自定义颜色" @input="onCustomColor" />
            <span>＋</span>
          </label>
        </div>
      </template>
      <template v-else>
        <button
          v-for="o in options"
          :key="o.id"
          type="button"
          class="pk-item"
          :class="{ active: modelValue === o.id }"
          :title="o.hint"
          @click="pick(o.id)"
        >
          <span class="pk-preview" :class="`preview-${o.id}`" />
          <span>{{ o.label }}</span>
        </button>
      </template>
    </div>
  </div>
</template>

<style scoped>
.pk-root {
  position: relative;
  display: inline-flex;
  flex: none;
}
.pk-trigger {
  height: 26px;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 0 7px;
  border: 1px solid rgba(255, 255, 255, 0.16);
  border-radius: 5px;
  background: rgba(255, 255, 255, 0.08);
  color: #e8e8ee;
  font-size: 11px;
  font-family: inherit;
  cursor: pointer;
  white-space: nowrap;
}
.pk-trigger:hover,
.pk-trigger.on {
  background: rgba(255, 255, 255, 0.17);
  border-color: #4da3ff;
}
.pk-dot {
  width: 15px;
  height: 15px;
  border-radius: 50%;
  border: 1px solid rgba(255, 255, 255, 0.55);
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
}
.pk-label {
  line-height: 1;
}
.pk-caret {
  opacity: 0.75;
}
.pk-menu {
  position: absolute;
  right: 0;
  top: calc(100% + 6px);
  z-index: 40;
}
.pk-menu.up {
  top: auto;
  bottom: calc(100% + 6px);
  padding: 7px;
  border-radius: 8px;
  border: 1px solid rgba(255, 255, 255, 0.16);
  background: rgba(18, 18, 22, 0.96);
  color: #e8e8ee;
  box-shadow: 0 8px 26px rgba(0, 0, 0, 0.45);
  user-select: none;
}
.pk-grid {
  display: grid;
  grid-template-columns: repeat(4, 20px);
  gap: 6px;
}
.pk-color,
.pk-custom {
  width: 20px;
  height: 20px;
  border-radius: 50%;
  border: 2px solid transparent;
  padding: 0;
  cursor: pointer;
  box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.22);
}
.pk-color.active {
  border-color: #8cc8ff;
  transform: scale(1.12);
}
.pk-custom {
  position: relative;
  display: grid;
  place-items: center;
  border: 1px dashed rgba(255, 255, 255, 0.45);
  color: rgba(232, 232, 238, 0.8);
  font-size: 12px;
  overflow: hidden;
}
.pk-custom input {
  position: absolute;
  inset: 0;
  opacity: 0;
  cursor: pointer;
}
.pk-rect-style {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 112px;
}
.pk-item {
  display: flex;
  align-items: center;
  gap: 7px;
  height: 28px;
  padding: 0 8px;
  border: 1px solid transparent;
  border-radius: 5px;
  background: transparent;
  color: #e8e8ee;
  font-size: 11px;
  font-family: inherit;
  cursor: pointer;
  white-space: nowrap;
}
.pk-item:hover {
  background: rgba(255, 255, 255, 0.12);
}
.pk-item.active {
  border-color: #4da3ff;
  color: #8cc8ff;
  background: rgba(77, 163, 255, 0.18);
}
.pk-preview {
  width: 18px;
  height: 12px;
  flex: none;
  border-radius: 2px;
}
.preview-outline {
  border: 2px solid #8cc8ff;
}
.preview-highlighter {
  background: rgba(245, 197, 24, 0.55);
  border: 1px solid rgba(245, 197, 24, 0.85);
}
</style>
