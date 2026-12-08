<script setup lang="ts">
/**
 * W-02 命令面板（brief：640×512 居中浮层；↑↓/Enter/Tab/Esc；动作→实体→历史分组；
 * 120ms 防抖；command 实体 Enter 不直接跑——跳转域并选中，防误触）。
 */
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { escStack } from '@ck/kernel'
import { registry } from '../registry'
import { paletteState } from './paletteState'

const router = useRouter()

const query = ref('')
/** 防抖后的检索词：输入框即时回显，结果计算延迟 120ms（brief §9，契约由壳统一做） */
const searchQuery = ref('')
const cursor = ref(0)
const listEl = ref<HTMLElement | null>(null)
let debounceTimer: number | null = null

interface Row {
  group: string
  label: string
  subtitle?: string
  kind?: string
  run: () => void
  complete?: string
}

const SLASH_COMMANDS = [
  { cmd: '/app', label: '打开应用库', run: () => router.push('/app') },
  { cmd: '/skill', label: '打开技能库', run: () => router.push('/skill') },
  { cmd: '/clippings', label: '打开剪藏库', run: () => router.push('/clippings') },
  { cmd: '/run', label: '打开运行中心', run: () => router.push('/command/runs') },
  {
    cmd: '/failed',
    label: '运行中心 · 最近失败',
    run: () => router.push({ path: '/command/runs', query: { tab: 'failed' } }),
  },
  { cmd: '/settings', label: '打开设置', run: () => router.push('/settings') },
]

const STATIC_ACTIONS = [
  { label: '打开工作台', run: () => router.push('/') },
  ...SLASH_COMMANDS,
]

function recordHistory(label: string) {
  try {
    const raw = localStorage.getItem('ck.palette.history') ?? '[]'
    const list: string[] = JSON.parse(raw)
    const next = [label, ...list.filter((x) => x !== label)].slice(0, 5)
    localStorage.setItem('ck.palette.history', JSON.stringify(next))
  } catch {
    // localStorage 不可用则忽略
  }
}

function readHistory(): string[] {
  try {
    return JSON.parse(localStorage.getItem('ck.palette.history') ?? '[]')
  } catch {
    return []
  }
}

const results = computed<Row[]>(() => {
  const q = searchQuery.value.trim()

  // 斜杠命令：过滤前缀
  if (q.startsWith('/')) {
    return SLASH_COMMANDS.filter((c) => c.cmd.startsWith(q.toLowerCase())).map((c) => ({
      // 斜杠命令是静态清单，无需防抖感知延迟
      group: '斜杠命令',
      label: `${c.cmd} — ${c.label}`,
      run: () => {
        recordHistory(c.label)
        c.run()
      },
      complete: c.cmd,
    }))
  }

  const rows: Row[] = []

  // 动作组（brief：必须齐三类——打开应用 / 运行命令 / 打开设置）
  const ql = q.toLowerCase()
  for (const a of STATIC_ACTIONS) {
    if (!ql || a.label.toLowerCase().includes(ql)) {
      rows.push({
        group: '动作',
        label: a.label,
        run: () => {
          recordHistory(a.label)
          a.run()
        },
      })
    }
  }

  // 实体组：registry 聚合三域 palette.search（模块自己做模糊匹配）
  for (const item of registry.paletteSearch(q)) {
    const domainName = ({ app: '应用', skill: '技能', command: '命令', clippings: '剪藏' } as Record<string, string>)[item.domain] ?? item.domain
    rows.push({
      group: '实体',
      label: item.title,
      subtitle: item.subtitle,
      kind: domainName,
      run: () => {
        recordHistory(`${domainName}：${item.title}`)
        const id = item.id.split(':')[1]
        // command 实体不直接跑（brief：防误触，先进域并选中）
        void router.push({ path: `/${item.domain}`, query: { select: id } })
      },
    })
  }

  // 历史组：只做提示，不做再执行（避免悬空引用）
  if (!searchQuery.value.trim()) {
    for (const h of readHistory().slice(0, 3)) {
      rows.push({ group: '最近', label: h, run: () => {} })
    }
  }
  return rows
})

watch(query, (v) => {
  if (debounceTimer !== null) clearTimeout(debounceTimer)
  debounceTimer = window.setTimeout(() => {
    searchQuery.value = v
    cursor.value = 0
  }, 120)
})

watch(results, async () => {
  await nextTick()
  // 高亮项滚入视野
  listEl.value
    ?.querySelector('.row.active')
    ?.scrollIntoView({ block: 'nearest' })
})

function close() {
  paletteState.open = false
}

function onEsc() {
  // brief：Esc 关闭并保留输入；再按 Esc 清空（关闭态由 escStack 层处理）
  if (query.value) {
    query.value = ''
    return true
  }
  close()
  return true
}

watch(
  () => paletteState.open,
  (open) => {
    if (open) {
      escStack.push('search', onEsc)
      cursor.value = 0
    } else {
      escStack.pop('search')
    }
  }
)

onBeforeUnmount(() => {
  if (paletteState.open) escStack.pop('search')
})

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'ArrowDown') {
    e.preventDefault()
    cursor.value = Math.min(cursor.value + 1, results.value.length - 1)
  } else if (e.key === 'ArrowUp') {
    e.preventDefault()
    cursor.value = Math.max(cursor.value - 1, 0)
  } else if (e.key === 'Tab') {
    e.preventDefault()
    const hit = results.value[cursor.value]
    if (hit?.complete) query.value = hit.complete
  } else if (e.key === 'Enter') {
    e.preventDefault()
    const hit = results.value[cursor.value]
    if (hit) {
      close()
      hit.run()
    }
  }
}

function groupLabel(group: string): string {
  return group
}

function isFirstOfGroup(rows: Row[], i: number): boolean {
  return i === 0 || rows[i - 1].group !== rows[i].group
}
</script>

<template>
  <Teleport to="body">
    <div v-if="paletteState.open" class="scrim" @click.self="close">
      <div class="panel" @keydown="onKeydown">
        <input
          v-model="query"
          class="input"
          type="text"
          autofocus
          placeholder="搜索应用 / 技能 / 命令，或输入 / 查看斜杠命令"
          spellcheck="false"
        />
        <div ref="listEl" class="rows">
          <template v-for="(r, i) in results" :key="`${r.group}:${r.label}:${i}`">
            <div v-if="isFirstOfGroup(results, i)" class="group-label">{{ groupLabel(r.group) }}</div>
            <button
              class="row"
              :class="{ active: i === cursor }"
              type="button"
              @click="close(); r.run()"
              @mouseenter="cursor = i"
            >
              <span class="row-label">{{ r.label }}</span>
              <span v-if="r.kind" class="kind-badge">{{ r.kind }}</span>
              <span v-if="r.subtitle" class="row-sub">{{ r.subtitle }}</span>
            </button>
          </template>
          <div v-if="results.length === 0" class="empty">没有匹配项。</div>
        </div>
        <div class="footer">
          <span>↑↓ 选择</span><span>Enter 执行</span><span>Tab 补全</span><span>Esc 关闭</span>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
/* 浮层容器不透明（brief §11：浮层禁半透明容器色） */
.scrim {
  animation: ck-fade 0.14s var(--ck-ease) both;
  position: fixed;
  inset: 0;
  background: var(--ck-scrim);
  z-index: 120;
  display: flex;
  justify-content: center;
  align-items: flex-start;
  padding-top: 124px;
}
.panel {
  animation: ck-rise 0.2s var(--ck-ease-emph) both;
  transform-origin: top center;
  width: 640px;
  height: 512px;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.input {
  height: 48px;
  flex: none;
  border: none;
  border-bottom: 1px solid var(--ck-line);
  outline: none;
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  padding: 0 18px;
  font-size: 14px;
}
.rows {
  flex: 1;
  overflow: auto;
  padding: 6px;
}
.group-label {
  padding: 8px 12px 4px;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  height: 36px;
  padding: 0 12px;
  border: none;
  border-radius: var(--ck-radius-m);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  font-family: var(--ck-font);
}
.row.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.row-label {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.kind-badge {
  flex: none;
  font-size: 10px;
  padding: 1px 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-3);
}
.row-sub {
  flex: 1;
  min-width: 0;
  font-size: 10px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-align: right;
}
.empty {
  padding: 24px;
  text-align: center;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.footer {
  height: 36px;
  flex: none;
  display: flex;
  gap: 16px;
  align-items: center;
  padding: 0 16px;
  border-top: 1px solid var(--ck-line);
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
</style>
