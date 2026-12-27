<script setup lang="ts">
/**
 * 模块页左侧身份栏（参考启动器游戏页左栏）：
 * 图标瓦片 + 模块名 + 英文小标 + 描述 + 统计 → 底部白色主按钮与齿轮。
 * 内容区只保留各模块自己的操作条，不再重复页面标题（见 App.vue 的 module-mode 规则）。
 */
import { computed } from 'vue'
import { useRouter } from 'vue-router'
import { iconPaths, skinOf } from './moduleThemes'

const props = defineProps<{ moduleId: string; count?: number | null }>()
const router = useRouter()
const skin = computed(() => skinOf(props.moduleId))
const icon = computed(() => iconPaths(props.moduleId))
</script>

<template>
  <aside class="mid" :style="{ '--mod-accent': skin.accent }" :aria-label="`${skin.title} 模块信息`">
    <div class="mid-main">
      <div class="mid-tile" :style="{ background: skin.tile, color: skin.tileInk }" aria-hidden="true">
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round">
          <path v-for="(d, i) in icon" :key="i" :d="d" />
        </svg>
      </div>
      <h1>{{ skin.title }}</h1>
      <div class="mid-en">{{ skin.en }}</div>
      <p class="mid-desc">{{ skin.desc }}</p>
      <div v-if="count !== null && count !== undefined" class="mid-stat">
        <b>{{ count }}</b>
        <span>{{ skin.unit }}</span>
      </div>
    </div>

    <div class="mid-foot">
      <button class="mid-primary" type="button" @click="router.push('/')">返回工作台</button>
      <button class="mid-gear" type="button" title="设置" aria-label="设置" @click="router.push('/settings')">
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
          <path v-for="(d, i) in iconPaths('gear')" :key="i" :d="d" />
        </svg>
      </button>
    </div>
  </aside>
</template>

<style scoped>
.mid {
  flex: none;
  width: 196px;
  min-height: 0;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 16px;
  padding: 14px 10px 16px 24px;
}
.mid-main {
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.mid-tile {
  display: grid;
  place-items: center;
  width: 78px;
  height: 78px;
  border-radius: 20px;
  box-shadow: 0 12px 28px rgba(0, 0, 0, 0.32), inset 0 1px 0 rgba(255, 255, 255, 0.35);
}
.mid-tile svg {
  width: 36px;
  height: 36px;
}
.mid h1 {
  margin: 16px 0 0;
  font-size: 25px;
  line-height: 1.15;
  font-weight: 800;
  letter-spacing: 0.01em;
  color: #fff;
  text-shadow: 0 2px 14px rgba(0, 0, 0, 0.28);
  word-break: break-word;
}
.mid-en {
  margin-top: 6px;
  font-family: var(--ck-mono);
  font-size: 9.5px;
  font-weight: 600;
  letter-spacing: 0.16em;
  text-transform: uppercase;
  color: color-mix(in srgb, var(--mod-accent) 76%, #fff);
  opacity: 0.92;
}
.mid-desc {
  margin: 12px 0 0;
  font-size: 11.5px;
  line-height: 1.7;
  color: rgba(236, 242, 255, 0.66);
}
.mid-stat {
  margin-top: 18px;
  display: flex;
  align-items: baseline;
  gap: 6px;
}
.mid-stat b {
  font-family: var(--ck-mono);
  font-size: 26px;
  line-height: 1;
  font-weight: 700;
  color: #fff;
  letter-spacing: 0.02em;
  font-variant-numeric: tabular-nums;
}
.mid-stat span {
  font-size: 10.5px;
  color: rgba(236, 242, 255, 0.6);
}
.mid-foot {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 10px;
  padding-right: 4px;
}
.mid-primary {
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
  transition: transform 150ms cubic-bezier(0.16, 1, 0.3, 1), background 150ms ease, box-shadow 150ms ease;
}
.mid-primary:hover {
  background: #ffffff;
  transform: translateY(-1px);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.3);
}
.mid-primary:active {
  transform: translateY(0);
}
.mid-gear {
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
.mid-gear:hover {
  background: rgba(255, 255, 255, 0.15);
  color: #fff;
}
.mid-gear svg {
  width: 15px;
  height: 15px;
}
@media (max-width: 1200px) {
  .mid {
    width: 172px;
    padding-left: 18px;
  }
  .mid-tile {
    width: 66px;
    height: 66px;
    border-radius: 17px;
  }
  .mid-tile svg {
    width: 30px;
    height: 30px;
  }
  .mid h1 {
    font-size: 21px;
  }
}
</style>
