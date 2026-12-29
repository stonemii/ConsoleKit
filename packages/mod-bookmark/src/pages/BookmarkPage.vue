<script setup lang="ts">
/**
 * S-05 书签库：左栏文件夹树 + 右侧卡片网格 + 顶部连接状态条。
 *
 * 数据来自浏览器扩展推上来的快照；编辑/删除/移动走操作队列，
 * 扩展下一次轮询用 chrome.bookmarks 落盘（浏览器会认作本地修改，云同步不会回滚）。
 */
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { ConfirmDialog, PageHeader, ToastStack } from '@ck/ui'
import { escStack, openUrl, revealPath, shellPickDir, shellPickFile, shellSaveFile } from '@ck/kernel'
import { useBookmarkStore, type ItemRow } from '../store'

const router = useRouter()
const store = useBookmarkStore()
const toasts = ref<InstanceType<typeof ToastStack> | null>(null)

const activeFolder = ref<'all' | string>('all')
const collapsed = ref<Record<string, boolean>>({})
const query = ref('')
const sortBy = ref<'recent' | 'name'>('recent')
const exportOpen = ref(false)

const guideOpen = ref(false)
const editing = ref<{
  mode: 'create' | 'edit'
  id?: string
  title: string
  url: string
  parentId: string
  /** 编辑态下原来的父文件夹：变了才发 move */
  origParentId?: string
} | null>(null)
const folderDlg = ref<{ name: string; parentId: string } | null>(null)
const confirmDel = ref<ItemRow | null>(null)
const ghOpen = ref(false)
const busy = ref(false)
/** 刚导入了操作，提示条上显示「等待扩展执行」 */
const awaiting = ref(false)

let poll: ReturnType<typeof setInterval> | undefined

onMounted(() => {
  void store.load()
  // 扩展每分钟推一次快照，这里 8s 拉一次状态，足够让「待执行 / 已连接」及时更新
  poll = setInterval(() => void store.load(), 8000)
})

onUnmounted(() => {
  if (poll) clearInterval(poll)
})

const folders = computed(() => store.folders)
const items = computed(() => store.items)

/** 永久根下所有后代文件夹 id（选父级时过滤用） */
function descendantIds(id: string): string[] {
  const out: string[] = []
  const walk = (pid: string) => {
    for (const f of folders.value) {
      if (f.parentId === pid) {
        out.push(f.id)
        walk(f.id)
      }
    }
  }
  walk(id)
  return out
}

const scoped = computed(() => {
  if (activeFolder.value === 'all') return items.value
  const ids = new Set<string>([activeFolder.value, ...descendantIds(activeFolder.value)])
  return items.value.filter((i) => ids.has(i.parentId))
})

const visible = computed(() => {
  const q = query.value.trim().toLowerCase()
  let list = scoped.value
  if (q) {
    list = list.filter(
      (i) =>
        i.title.toLowerCase().includes(q) ||
        i.url.toLowerCase().includes(q) ||
        i.domain.toLowerCase().includes(q)
    )
  }
  return sortBy.value === 'name'
    ? [...list].sort((a, b) => a.title.localeCompare(b.title, 'zh'))
    : [...list].sort((a, b) => b.dateAdded - a.dateAdded)
})

const currentName = computed(() =>
  activeFolder.value === 'all'
    ? '全部书签'
    : (folders.value.find((f) => f.id === activeFolder.value)?.name ?? '未命名')
)

const connected = computed(() => store.status?.connected ?? false)
const pending = computed(() => store.status?.pendingOps ?? 0)
const pairToken = computed(() => store.status?.pairToken ?? '')
const port = computed(() => store.status?.port ?? 0)

function timeAgo(ts: number): string {
  if (!ts) return '从未'
  const diff = Date.now() - ts
  if (diff < 60_000) return '刚刚'
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`
  return new Date(ts).toLocaleDateString()
}

/** 域名哈希 → 固定渐变色（离线可用，不依赖外部 favicon 服务） */
function gradient(domain: string): string {
  let h = 0
  for (let i = 0; i < domain.length; i++) h = (h * 31 + domain.charCodeAt(i)) % 360
  return `linear-gradient(135deg, hsl(${h} 62% 56%), hsl(${(h + 42) % 360} 58% 44%))`
}

function defaultParent(): string {
  if (activeFolder.value !== 'all') return activeFolder.value
  return folders.value[0]?.id ?? ''
}

const folderOptions = computed(() =>
  folders.value.map((f) => ({
    id: f.id,
    label: `${'　'.repeat(f.depth)}${f.name}`,
    count: f.count,
  }))
)

// ---------------- 弹窗（Esc 各占一层，避免退出页面） ----------------
function openGuide() {
  guideOpen.value = true
  escStack.push('drawer', () => {
    guideOpen.value = false
    return true
  })
}
function closeGuide() {
  escStack.pop('drawer')
  guideOpen.value = false
}

function startCreate() {
  exportOpen.value = false
  editing.value = { mode: 'create', title: '', url: '', parentId: defaultParent() }
  escStack.push('drawer', () => {
    editing.value = null
    return true
  })
}
function startEdit(item: ItemRow) {
  editing.value = {
    mode: 'edit',
    id: item.id,
    title: item.title,
    url: item.url,
    parentId: item.parentId,
    origParentId: item.parentId,
  }
  escStack.push('drawer', () => {
    editing.value = null
    return true
  })
}
function closeEdit() {
  escStack.pop('drawer')
  editing.value = null
}

function startFolder() {
  folderDlg.value = { name: '', parentId: defaultParent() }
  escStack.push('drawer', () => {
    folderDlg.value = null
    return true
  })
}
function closeFolder() {
  escStack.pop('drawer')
  folderDlg.value = null
}

function openGh() {
  void store.load()
  ghOpen.value = true
  escStack.push('drawer', () => {
    ghOpen.value = false
    return true
  })
}
function closeGh() {
  escStack.pop('drawer')
  ghOpen.value = false
}

// ---------------- 操作 ----------------
async function saveItem() {
  const f = editing.value
  if (!f) return
  const title = f.title.trim()
  if (!title) {
    toasts.value?.pushToast({ tone: 'error', title: '标题不能为空' })
    return
  }
  if (f.mode === 'create') {
    if (!f.url.trim() || !/^https?:\/\//i.test(f.url.trim())) {
      toasts.value?.pushToast({ tone: 'error', title: 'URL 要以 http(s):// 开头' })
      return
    }
    await store.enqueue('create', { parentId: f.parentId, title, url: f.url.trim() })
  } else {
    if (f.parentId && f.parentId !== f.origParentId) {
      await store.enqueue('move', { id: f.id, parentId: f.parentId })
    }
    const patch: Record<string, unknown> = { id: f.id, title }
    if (f.url.trim()) patch.url = f.url.trim()
    await store.enqueue('update', patch)
  }
  closeEdit()
  toasts.value?.pushToast({
    tone: 'success',
    title: f.mode === 'create' ? '已新建书签' : '已提交修改',
    subtitle: '浏览器扩展会在 1 分钟内执行',
  })
}

async function saveFolder() {
  const f = folderDlg.value
  if (!f) return
  const name = f.name.trim()
  if (!name) {
    toasts.value?.pushToast({ tone: 'error', title: '文件夹名不能为空' })
    return
  }
  await store.enqueue('create', { parentId: f.parentId, title: name })
  closeFolder()
  toasts.value?.pushToast({
    tone: 'success',
    title: '已新建文件夹',
    subtitle: '浏览器扩展会在 1 分钟内执行',
  })
}

async function doDelete() {
  const it = confirmDel.value
  confirmDel.value = null
  if (!it) return
  await store.enqueue('remove', { id: it.id })
  toasts.value?.pushToast({
    tone: 'success',
    title: '已提交删除',
    subtitle: '浏览器扩展会在 1 分钟内执行',
  })
}

async function openItem(it: ItemRow) {
  try {
    await openUrl(it.url)
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '打不开链接', subtitle: String(e) })
  }
}

async function doExport(kind: 'html' | 'json') {
  exportOpen.value = false
  try {
    const r = kind === 'html' ? await store.exportHtml() : await store.exportJson()
    const saved = await shellSaveFile(
      kind === 'html' ? '书签（HTML）' : '书签（JSON）',
      kind,
      r.content,
      r.suggestedName
    )
    if (saved) {
      toasts.value?.pushToast({ tone: 'success', title: '已导出', subtitle: saved })
    }
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '导出失败', subtitle: String(e) })
  }
}

/** 打开设置页的「云端仓库」分区（仓库配置统一在那里维护） */
function gotoRemoteSettings() {
  closeGh()
  void router.push('/settings')
}

/**
 * 导入浏览器导出的书签文件（HTML / JSON）。
 *
 * 文件夹层级会保留：整棵树作为一条 create_tree 排队，扩展递归创建。
 * 还没连过扩展也能导入——那时目标用根别名 `__root_bar__`，等扩展连上再落盘。
 */
async function doImport() {
  const path = await shellPickFile('书签文件', 'html,json')
  if (!path) return
  // 目标：当前选中的文件夹；在「全部书签」时落到书签栏根（无快照则用别名）
  const target =
    activeFolder.value !== 'all'
      ? activeFolder.value
      : (store.roots?.bookmark_bar?.id ?? store.roots?.other?.id ?? '__root_bar__')
  try {
    const r = await store.importFile(path, target)
    awaiting.value = r.queued
    if (!r.queued) {
      toasts.value?.pushToast({
        tone: 'info',
        title: '没有新书签',
        subtitle: `解析 ${r.found} 条 · 跳过 ${r.skipped} 条（已存在的不会重复导入）`,
      })
    } else {
      toasts.value?.pushToast({
        tone: 'success',
        title: `已排队 ${r.added} 个书签${r.folders ? ` · ${r.folders} 个文件夹` : ''}`,
        subtitle: r.hasSnapshot
          ? `解析 ${r.found} 条 · 跳过 ${r.skipped} 条；浏览器扩展会在 1 分钟内写入`
          : '还没连上浏览器扩展：操作已排队，扩展连上后会自动写入',
      })
    }
    await store.load()
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '导入失败', subtitle: String(e) })
  }
}

async function doDownloadExtension() {
  const dir = await shellPickDir('选择保存扩展的目录')
  if (!dir) return
  try {
    const r = await store.exportExtension(dir)
    toasts.value?.pushToast({
      tone: 'success',
      title: `扩展已写到 bookmark-bridge/（${r.files} 个文件）`,
      subtitle: '去浏览器扩展页「加载已解压的扩展程序」选这个目录',
    })
    await revealPath(r.dir)
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '导出扩展失败', subtitle: String(e) })
  }
}

async function doBackup() {
  busy.value = true
  try {
    const r = await store.backupRemote()
    toasts.value?.pushToast({
      tone: 'success',
      title: `已备份到 ${r.platform === 'github' ? 'GitHub' : 'Gitee'}`,
      subtitle: `${r.target} · ${(r.bytes / 1024).toFixed(0)} KB`,
    })
    await store.load()
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '备份失败', subtitle: String(e) })
  } finally {
    busy.value = false
  }
}

async function copyPair() {
  try {
    await navigator.clipboard.writeText(pairToken.value)
    toasts.value?.pushToast({ tone: 'success', title: '配对码已复制' })
  } catch {
    toasts.value?.pushToast({ tone: 'error', title: '复制失败', subtitle: '手动选中复制上面的配对码' })
  }
}

async function unbind() {
  await store.unbindClient()
  toasts.value?.pushToast({
    tone: 'info',
    title: '已断开浏览器绑定',
    subtitle: '在另一个浏览器的扩展弹窗里点「连接并同步」即可切换',
  })
  await store.load()
}

async function resetPair() {
  await store.resetPair()
  toasts.value?.pushToast({
    tone: 'info',
    title: '配对码已更新',
    subtitle: '记得在扩展弹窗里换成新的',
  })
}

function toggleFolder(id: string) {
  collapsed.value = { ...collapsed.value, [id]: !collapsed.value[id] }
}

/** 树只渲染未折叠父级的子项 */
function folderVisible(f: { depth: number; parentId: string | null }, path: { id: string; parentId: string | null }[]): boolean {
  let pid = f.parentId
  while (pid) {
    if (collapsed.value[pid]) return false
    pid = path.find((x) => x.id === pid)?.parentId ?? null
  }
  return true
}
</script>

<template>
  <div class="bm-page">
    <PageHeader
      title="书签"
      :count="`${store.itemCount} 个书签`"
      back-label="工作台"
      @back="router.push('/')"
    >
      <template #actions>
        <button class="btn ghost" type="button" @click="startFolder">
          <svg viewBox="0 0 16 16" class="ico" aria-hidden="true">
            <path d="M1.5 4.5h5l1.2 1.4h6.8v7.6h-13z" />
          </svg>
          新建文件夹
        </button>
        <button class="btn primary" type="button" @click="startCreate">
          <svg viewBox="0 0 16 16" class="ico" aria-hidden="true"><path d="M8 3.5v9M3.5 8h9" /></svg>
          新建书签
        </button>
        <div class="menu-wrap">
          <button class="btn ghost" type="button" @click="exportOpen = !exportOpen">
            导出
            <svg viewBox="0 0 16 16" class="ico" aria-hidden="true"><path d="M4.5 6.5 8 10l3.5-3.5" /></svg>
          </button>
          <div v-if="exportOpen" class="pop">
            <button type="button" @click="doExport('html')">导出为 HTML（可导入浏览器）</button>
            <button type="button" @click="doExport('json')">导出为 JSON（备份/迁移）</button>
          </div>
        </div>
        <button class="btn ghost" type="button" @click="doImport">导入书签</button>
        <button class="btn ghost" type="button" :disabled="busy" @click="openGh">云端备份</button>
        <button class="btn ghost" type="button" title="把内置扩展写到本地目录" @click="doDownloadExtension">
          下载扩展
        </button>
      </template>
    </PageHeader>

    <!-- 连接状态条 -->
    <div class="bridge" :class="{ ok: connected }">
      <span class="dot" />
      <div class="bridge-main">
        <template v-if="connected">
          <b>浏览器扩展已连接</b>
          <template v-if="store.status?.boundClientName">
            <span class="sep">·</span>
            <span class="browser">{{ store.status.boundClientName }}</span>
          </template>
          <span class="sep">·</span>
          <span>端口 {{ port }}</span>
          <span class="sep">·</span>
          <span>快照 {{ timeAgo(store.snapshotAt) }}</span>
          <span v-if="pending" class="pill warn">待执行 {{ pending }} 条</span>
        </template>
        <template v-else-if="store.status?.hasSnapshot">
          <b>扩展未连接</b>
          <span class="sep">·</span>
          <span>正在看 {{ timeAgo(store.snapshotAt) }}的快照，改动暂时无法写回浏览器</span>
        </template>
        <template v-else>
          <b>还没连上浏览器</b>
          <span class="sep">·</span>
          <span>装一个扩展就能双向同步（书签文件被 Chromium 加密，只能走扩展）</span>
        </template>
      </div>
      <code class="token" :title="pairToken" @click="copyPair">{{ pairToken || '——' }}</code>
      <button class="mini" type="button" @click="copyPair">复制配对码</button>
      <button v-if="connected" class="mini" type="button" title="重新生成配对码" @click="resetPair">换一个</button>
      <button
        v-if="store.status?.boundClientId"
        class="mini"
        type="button"
        title="断开当前浏览器，换另一个 Chromium 浏览器连接"
        @click="unbind"
      >
        断开
      </button>
      <button class="mini primary" type="button" @click="openGuide">连接步骤</button>
    </div>

    <!-- 主体：树 + 卡片 -->
    <div class="body">
      <aside class="tree">
        <button
          class="tree-row root"
          :class="{ active: activeFolder === 'all' }"
          type="button"
          @click="activeFolder = 'all'"
        >
          <svg viewBox="0 0 16 16" class="ico" aria-hidden="true">
            <path d="M2 3.5h5.2l1.3 1.5H14v7.5H2z" />
          </svg>
          <span class="name">全部书签</span>
          <span class="count">{{ store.itemCount }}</span>
        </button>

        <template v-for="f in folders" :key="f.id">
          <button
            v-if="folderVisible(f, folders)"
            class="tree-row"
            :class="{ active: activeFolder === f.id }"
            :style="{ paddingLeft: `${10 + f.depth * 14}px` }"
            type="button"
            @click="activeFolder = f.id"
          >
            <span class="chev" @click.stop="toggleFolder(f.id)">
              <svg v-if="folders.some((x) => x.parentId === f.id)" viewBox="0 0 16 16" class="ico" :class="{ collapsed: collapsed[f.id] }" aria-hidden="true">
                <path d="M4.5 6.5 8 10l3.5-3.5" />
              </svg>
            </span>
            <svg viewBox="0 0 16 16" class="ico folder" aria-hidden="true">
              <path d="M1.5 4h4.8l1.2 1.4h7v7.6h-13z" />
            </svg>
            <span class="name">{{ f.name }}</span>
            <span class="count">{{ f.count }}</span>
          </button>
        </template>

        <div v-if="!folders.length" class="tree-empty">还没有文件夹</div>
      </aside>

      <section class="content">
        <div class="toolbar">
          <div class="search">
            <svg viewBox="0 0 16 16" class="ico" aria-hidden="true">
              <circle cx="7" cy="7" r="4.2" />
              <path d="M10.2 10.2 14 14" />
            </svg>
            <input v-model="query" placeholder="搜索标题、网址或域名" />
          </div>
          <div class="seg">
            <button type="button" :class="{ active: sortBy === 'recent' }" @click="sortBy = 'recent'">最近</button>
            <button type="button" :class="{ active: sortBy === 'name' }" @click="sortBy = 'name'">名称</button>
          </div>
          <span class="hint">{{ currentName }} · {{ visible.length }}</span>
        </div>

        <!-- 未连接且无快照：整块引导 -->
        <div v-if="!store.status?.hasSnapshot" class="onboard">
          <div class="onboard-inner">
            <div class="onboard-badge">
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M6 3h9l4 4v14H6z" />
                <path d="M15 3v4h4" />
              </svg>
            </div>
            <h3>把一个扩展装进浏览器，书签就能双向同步</h3>
            <p>
              Chromium 现在默认加密保存书签，外部程序直接改文件会被忽略或覆盖。所以 ConsoleKit 走浏览器自己的
              <code>chrome.bookmarks</code> 接口：扩展负责读写，这边负责浏览、整理、导出与备份。
            </p>
            <ol>
              <li>打开 <code>chrome://extensions</code>（Edge 是 <code>edge://extensions</code>），开启「开发者模式」</li>
              <li>「加载已解压的扩展」，选仓库里的 <code>extensions/bookmark-bridge</code></li>
              <li>点扩展图标，粘贴上方状态条里的端口与配对码，点「连接并同步」</li>
            </ol>
            <div class="onboard-actions">
              <button class="btn primary" type="button" @click="openGuide">查看图文步骤</button>
              <button class="btn ghost" type="button" @click="copyPair">复制配对码</button>
            </div>
          </div>
        </div>

        <div v-else-if="!visible.length" class="empty">
          <div class="empty-title">{{ query ? '没找到匹配的书签' : '这个文件夹还是空的' }}</div>
          <div class="empty-sub">{{ query ? '换个关键词试试' : '可以在右上角新建书签，或从别的文件夹移过来' }}</div>
        </div>

        <div v-else class="grid">
          <article v-for="it in visible" :key="it.id" class="bm-card" @click="openItem(it)">
            <span class="badge" :style="{ background: gradient(it.domain) }">
              {{ (it.domain[0] || '?').toUpperCase() }}
            </span>
            <div class="meta">
              <div class="title" :title="it.title">{{ it.title }}</div>
              <div class="domain" :title="it.url">{{ it.domain }}</div>
            </div>
            <div class="acts" @click.stop>
              <button type="button" title="编辑" @click="startEdit(it)">
                <svg viewBox="0 0 16 16" aria-hidden="true">
                  <path d="M11.3 2.7 13.3 4.7 5.6 12.4 3 13l.6-2.6z" />
                </svg>
              </button>
              <button type="button" title="删除" class="danger" @click="confirmDel = it">
                <svg viewBox="0 0 16 16" aria-hidden="true">
                  <path d="M3.5 5h9M6.5 5V3.6h3V5M5 5l.6 8h4.8L11 5" />
                </svg>
              </button>
            </div>
            <span class="folder-tag">{{ it.folderPath }}</span>
          </article>
        </div>
      </section>
    </div>

    <!-- 连接步骤 -->
    <Teleport to="body">
      <div v-if="guideOpen" class="scrim" @click.self="closeGuide">
        <div class="dlg">
          <div class="dlg-head">
            <h2>连接浏览器扩展</h2>
            <button class="x" type="button" @click="closeGuide">
              <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
            </button>
          </div>
          <ol class="steps">
            <li>
              <b>加载扩展</b>
              <p>
                打开 <code>chrome://extensions</code>（Edge：<code>edge://extensions</code>）→ 打开右上角「开发者模式」→
                「加载已解压的扩展」→ 选中 <code>extensions/bookmark-bridge</code> 目录。
              </p>
            </li>
            <li>
              <b>填端口与配对码</b>
              <p>
                点浏览器工具栏里的「ConsoleKit 书签桥」→ 端口填 <code>{{ port || 47821 }}</code>，配对码粘贴
                <code>{{ pairToken || '（上方状态条里复制）' }}</code>，点「连接并同步」。
              </p>
            </li>
            <li>
              <b>完成</b>
              <p>扩展每 1 分钟同步一次；这边的新建/改名/删除会排队，扩展执行后自动回推最新书签。</p>
            </li>
          </ol>
          <div class="dlg-foot">
            <button class="btn ghost" type="button" @click="copyPair">复制配对码</button>
            <button class="btn primary" type="button" @click="closeGuide">知道了</button>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- 新建 / 编辑书签 -->
    <Teleport to="body">
      <div v-if="editing" class="scrim" @click.self="closeEdit">
        <div class="dlg">
          <div class="dlg-head">
            <h2>{{ editing.mode === 'create' ? '新建书签' : '编辑书签' }}</h2>
            <button class="x" type="button" @click="closeEdit">
              <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
            </button>
          </div>
          <label class="field">
            <span>标题</span>
            <input v-model="editing.title" placeholder="例如：Rust 官方文档" @keydown.enter="saveItem" />
          </label>
          <label class="field">
            <span>网址</span>
            <input v-model="editing.url" placeholder="https://" @keydown.enter="saveItem" />
          </label>
          <label class="field">
            <span>所在文件夹</span>
            <select v-model="editing.parentId">
              <option v-for="o in folderOptions" :key="o.id" :value="o.id">
                {{ o.label }}（{{ o.count }}）
              </option>
            </select>
          </label>
          <div class="dlg-foot">
            <button class="btn ghost" type="button" @click="closeEdit">取消</button>
            <button class="btn primary" type="button" @click="saveItem">
              {{ editing.mode === 'create' ? '创建' : '保存' }}
            </button>
          </div>
          <p class="dlg-hint">改动会排队，由浏览器扩展在 1 分钟内写入书签。</p>
        </div>
      </div>
    </Teleport>

    <!-- 新建文件夹 -->
    <Teleport to="body">
      <div v-if="folderDlg" class="scrim" @click.self="closeFolder">
        <div class="dlg">
          <div class="dlg-head">
            <h2>新建文件夹</h2>
            <button class="x" type="button" @click="closeFolder">
              <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
            </button>
          </div>
          <label class="field">
            <span>名称</span>
            <input v-model="folderDlg.name" placeholder="例如：设计素材" @keydown.enter="saveFolder" />
          </label>
          <label class="field">
            <span>父文件夹</span>
            <select v-model="folderDlg.parentId">
              <option v-for="o in folderOptions" :key="o.id" :value="o.id">{{ o.label }}</option>
            </select>
          </label>
          <div class="dlg-foot">
            <button class="btn ghost" type="button" @click="closeFolder">取消</button>
            <button class="btn primary" type="button" @click="saveFolder">创建</button>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- GitHub 备份配置 -->
    <Teleport to="body">
      <div v-if="ghOpen" class="scrim" @click.self="closeGh">
        <div class="dlg">
          <div class="dlg-head">
            <h2>云端备份</h2>
            <button class="x" type="button" @click="closeGh">
              <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
            </button>
          </div>

          <template v-if="store.remote.configured">
            <div class="kv-row">
              <span class="kv-k">仓库</span>
              <span class="kv-v mono">{{ store.remote.repoLabel }}</span>
            </div>
            <div class="kv-row">
              <span class="kv-k">文件</span>
              <span class="kv-v mono">{{ store.remote.path }}</span>
            </div>
            <div class="kv-row">
              <span class="kv-k">令牌</span>
              <span class="kv-v">{{ store.remote.hasToken ? '已配置' : '未配置（备份会失败）' }}</span>
            </div>
            <p class="dlg-hint">
              仓库与令牌在「设置 → 云端仓库」统一维护，书签与剪藏共用同一份配置。
              把当前快照整份覆盖到上面的文件；浏览器里已有的书签不会被改动。
            </p>
            <div class="dlg-foot">
              <button class="btn ghost" type="button" @click="gotoRemoteSettings">去设置修改</button>
              <button
                class="btn primary"
                type="button"
                :disabled="busy || !store.remote.hasToken"
                title="把当前快照推到云端仓库"
                @click="doBackup"
              >
                {{ busy ? '备份中…' : '立即备份' }}
              </button>
            </div>
          </template>

          <template v-else>
            <p class="dlg-hint">
              还没有配置云端仓库。去「设置 → 云端仓库」填 Gitee 或 GitHub 的
              用户名 / 仓库 / 令牌，书签与剪藏都会用这一份配置。
            </p>
            <div class="dlg-foot">
              <button class="btn ghost" type="button" @click="closeGh">取消</button>
              <button class="btn primary" type="button" @click="gotoRemoteSettings">去设置</button>
            </div>
          </template>
        </div>
      </div>
    </Teleport>

    <ConfirmDialog
      :open="confirmDel !== null"
      :title="`删除「${confirmDel?.title ?? ''}」？`"
      description="浏览器扩展执行后才会真正删除，删除的是整条书签（文件夹会连同里面的内容一起删）。"
      confirm-text="删除"
      danger
      @confirm="doDelete"
      @cancel="confirmDel = null"
    />

    <ToastStack ref="toasts" />
  </div>
</template>

<style scoped>
.bm-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  height: 100%;
  min-height: 0;
}

/* ---------- 连接状态条 ---------- */
.bridge {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.bridge.ok {
  border-color: color-mix(in srgb, #1f9d62 40%, var(--ck-line));
  background: color-mix(in srgb, #1f9d62 8%, var(--ck-panel-sunken));
}
.dot {
  width: 7px;
  height: 7px;
  flex: none;
  border-radius: 999px;
  background: #d69b2d;
  box-shadow: 0 0 0 3px color-mix(in srgb, #d69b2d 18%, transparent);
}
.bridge.ok .dot {
  background: #1f9d62;
  box-shadow: 0 0 0 3px color-mix(in srgb, #1f9d62 20%, transparent);
}
.bridge-main {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.bridge-main b {
  color: var(--ck-on-surface);
  font-weight: 600;
}
.sep {
  color: var(--ck-on-surface-3);
}
.browser {
  font-weight: 600;
  color: var(--ck-accent);
}
.pill {
  padding: 1px 7px;
  border-radius: 999px;
  font-size: 11px;
}
.pill.warn {
  background: color-mix(in srgb, #d69b2d 18%, transparent);
  color: #9a6a12;
}
.token {
  font-family: var(--ck-mono);
  font-size: 11px;
  padding: 3px 7px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel);
  border: 1px dashed var(--ck-line-strong);
  cursor: pointer;
  white-space: nowrap;
}
.mini {
  height: 24px;
  padding: 0 9px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11px;
  font-family: var(--ck-font);
  cursor: pointer;
  white-space: nowrap;
}
.mini:hover {
  color: var(--ck-accent);
  border-color: var(--ck-accent);
}
.mini.primary {
  background: var(--ck-accent);
  border-color: var(--ck-accent);
  color: var(--ck-accent-contrast);
}

/* ---------- 主体 ---------- */
.body {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: 216px minmax(0, 1fr);
  gap: 12px;
}
.tree {
  min-height: 0;
  overflow-y: auto;
  padding: 6px;
  border-radius: var(--ck-radius-l);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  display: flex;
  flex-direction: column;
  gap: 1px;
}
.tree-row {
  display: flex;
  align-items: center;
  gap: 5px;
  height: 28px;
  padding: 0 8px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 12px;
  font-family: var(--ck-font);
  text-align: left;
  cursor: pointer;
}
.tree-row:hover {
  background: var(--ck-panel-hover);
  color: var(--ck-on-surface);
}
.tree-row.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.tree-row.root {
  margin-bottom: 4px;
}
.chev {
  width: 12px;
  flex: none;
  display: grid;
  place-items: center;
}
.ico {
  width: 13px;
  height: 13px;
  flex: none;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.4;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.ico.collapsed {
  transform: rotate(-90deg);
}
.name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.count {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  font-variant-numeric: tabular-nums;
}
.tree-empty {
  padding: 12px 8px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}

/* ---------- 内容区 ---------- */
.content {
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.toolbar {
  display: flex;
  align-items: center;
  gap: 8px;
}
.search {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  height: 30px;
  padding: 0 10px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  color: var(--ck-on-surface-3);
}
.search:focus-within {
  border-color: var(--ck-accent);
}
.search input {
  flex: 1;
  min-width: 0;
  border: none;
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12px;
  font-family: var(--ck-font);
  outline: none;
}
.seg {
  display: inline-flex;
  padding: 2px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
}
.seg button {
  height: 24px;
  padding: 0 10px;
  border: none;
  border-radius: 999px;
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 11px;
  font-family: var(--ck-font);
  cursor: pointer;
}
.seg button.active {
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  box-shadow: var(--ck-shadow-e1);
}
.hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}

.grid {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(212px, 1fr));
  align-content: start;
  gap: 10px;
  padding: 2px;
}
.bm-card {
  position: relative;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border-radius: 14px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  cursor: pointer;
  transition: transform 0.16s var(--ck-ease), border-color 0.16s var(--ck-ease),
    box-shadow 0.2s var(--ck-ease);
}
.bm-card:hover {
  transform: translateY(-2px);
  border-color: color-mix(in srgb, var(--ck-accent) 45%, var(--ck-line));
  box-shadow: var(--ck-shadow-e2, 0 6px 18px rgba(0, 0, 0, 0.08));
}
.badge {
  width: 34px;
  height: 34px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 10px;
  color: #fff;
  font-size: 15px;
  font-weight: 600;
  letter-spacing: 0.02em;
}
.meta {
  min-width: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.title {
  font-size: 12.5px;
  font-weight: 550;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.domain {
  font-size: 11px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.folder-tag {
  position: absolute;
  right: 10px;
  bottom: 7px;
  max-width: 45%;
  font-size: 9.5px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  opacity: 0.5;
  transition: opacity 0.15s var(--ck-ease);
}
.bm-card:hover .folder-tag {
  opacity: 0.9;
}
.acts {
  position: absolute;
  top: 6px;
  right: 6px;
  display: flex;
  gap: 2px;
  opacity: 0;
  transition: opacity 0.15s var(--ck-ease);
}
.bm-card:hover .acts {
  opacity: 1;
}
.acts button {
  width: 22px;
  height: 22px;
  display: grid;
  place-items: center;
  border: 1px solid var(--ck-line);
  border-radius: 7px;
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  cursor: pointer;
}
.acts button:hover {
  color: var(--ck-accent);
  border-color: var(--ck-accent);
}
.acts button.danger:hover {
  color: var(--ck-danger);
  border-color: var(--ck-danger);
}
.acts svg {
  width: 12px;
  height: 12px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.3;
  stroke-linecap: round;
  stroke-linejoin: round;
}

/* ---------- 空态 / 引导 ---------- */
.empty,
.onboard {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 28px;
  border-radius: var(--ck-radius-l);
  border: 1px dashed var(--ck-line-strong);
  background: var(--ck-panel-sunken);
  text-align: center;
}
.empty-title {
  font-size: 13px;
  color: var(--ck-on-surface);
}
.empty-sub {
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.onboard {
  justify-content: center;
  text-align: left;
  overflow-y: auto;
}
.onboard-inner {
  width: 100%;
  max-width: 560px;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 12px;
}
.onboard-badge {
  width: 40px;
  height: 40px;
  display: grid;
  place-items: center;
  border-radius: 12px;
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.onboard-badge svg {
  width: 20px;
  height: 20px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.5;
  stroke-linejoin: round;
}
.onboard h3 {
  margin: 0;
  font-size: 14px;
  color: var(--ck-on-surface);
}
.onboard p,
.onboard li {
  font-size: 12px;
  line-height: 1.75;
  color: var(--ck-on-surface-2);
}
.onboard ol {
  margin: 0;
  padding-left: 18px;
}
.onboard-actions {
  display: flex;
  gap: 8px;
  margin-top: 4px;
}
code {
  font-family: var(--ck-mono);
  font-size: 11px;
  padding: 1px 5px;
  border-radius: 5px;
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
}

/* ---------- 弹窗 ---------- */
.scrim {
  position: fixed;
  inset: 0;
  z-index: 80;
  display: grid;
  place-items: center;
  background: var(--ck-scrim, rgba(16, 18, 24, 0.42));
}
.dlg {
  width: 460px;
  max-height: min(80vh, 640px);
  overflow-y: auto;
  padding: 18px;
  border-radius: var(--ck-radius-xl, 18px);
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel);
  box-shadow: var(--ck-shadow-e3, 0 18px 48px rgba(0, 0, 0, 0.22));
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.dlg-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.dlg-head h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.x {
  width: 26px;
  height: 26px;
  display: grid;
  place-items: center;
  border: none;
  border-radius: 8px;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
}
.x:hover {
  background: var(--ck-panel-hover);
  color: var(--ck-on-surface);
}
.x svg {
  width: 13px;
  height: 13px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.5;
  stroke-linecap: round;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 5px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.field input,
.field select {
  height: 32px;
  padding: 0 9px;
  border: 1px solid var(--ck-line-strong);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  font-family: var(--ck-font);
  outline: none;
}
.field input:focus,
.field select:focus {
  border-color: var(--ck-accent);
}
.dlg-foot {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 2px;
}
/* 云端备份面板里的只读摘要行（原来直接用了不存在的类名，标签和值会粘在一起） */
.kv-row {
  display: flex;
  align-items: baseline;
  gap: 10px;
  font-size: 12px;
  line-height: 1.9;
}
.kv-row .kv-k {
  flex: none;
  width: 46px;
  color: var(--ck-on-surface-3);
  font-size: 11px;
}
.kv-row .kv-v {
  flex: 1;
  min-width: 0;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.dlg-hint {
  margin: 0;
  font-size: 11px;
  line-height: 1.6;
  color: var(--ck-on-surface-3);
}
.steps {
  margin: 0;
  padding-left: 18px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.steps li {
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.steps b {
  display: block;
  margin-bottom: 3px;
  color: var(--ck-on-surface);
  font-weight: 600;
}
.steps p {
  margin: 0;
  line-height: 1.75;
}

/* 导出菜单 */
.menu-wrap {
  position: relative;
}
.pop {
  position: absolute;
  right: 0;
  top: calc(100% + 6px);
  min-width: 210px;
  padding: 4px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel-solid, var(--ck-panel));
  box-shadow: var(--ck-shadow-e3, 0 12px 32px rgba(0, 0, 0, 0.18));
  display: flex;
  flex-direction: column;
  z-index: 20;
}
.pop button {
  height: 30px;
  padding: 0 10px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12px;
  font-family: var(--ck-font);
  text-align: left;
  cursor: pointer;
}
.pop button:hover {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
</style>
