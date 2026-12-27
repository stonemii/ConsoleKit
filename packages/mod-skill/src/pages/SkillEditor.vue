<script setup lang="ts">
/**
 * S-03 技能编辑器（全屏）：48 工具条（返回 / 文件名 / 脏标记 / 生成 meta / 保存 / 预览）+ 左右分栏。
 * 左侧是**目录树**（对齐原版 SkillHub）：按文件夹分组、可折叠、可在任意层新建文件与子文件夹、
 * 可删空文件夹。点文件夹名 = 选中它作为**新建落点**（顶部两个入口落到该目录），
 * 再点一次收起/展开；文件夹行的「＋」就地在该层新建；新建行可一键切「文件 / 文件夹」，
 * 避免在文件夹入口里建出同名目录。
 * ⌘/Ctrl+S 保存（写盘前自动整目录备份，brief S-02/S-03）；未保存离开二次确认；
 * Esc 先退预览再退编辑器（brief §7 Esc 栈顺序）。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ConfirmDialog, CloseButton } from '@ck/ui'
import { escStack, ipc, usePlatform } from '@ck/kernel'
import { useSkillStore } from '../store'
import { renderMarkdown } from '../markdown'

const route = useRoute()
const router = useRouter()
const store = useSkillStore()
const { shortcut } = usePlatform()

const fileId = computed(() => String(route.query.id ?? ''))
const activeFile = ref(String(route.query.file ?? 'SKILL.md'))
const text = ref('')
const savedText = ref('')
const preview = ref(false)
const confirmLeave = ref(false)
/** 数据守卫：详情未就绪时不渲染主体（防白屏） */
const ready = ref(false)

const dirty = computed(() => text.value !== savedText.value)
const isMd = computed(() => activeFile.value.toLowerCase().endsWith('.md'))
const previewHtml = computed(() => renderMarkdown(text.value))

onMounted(async () => {
  await store.init()
  if (!store.detail || store.detail.id !== fileId.value) {
    await store.openDetail(fileId.value)
  }
  const d = store.detail
  if (!d) {
    router.replace('/skill')
    return
  }
  const f = d.files.find((x) => x.name === activeFile.value)
  text.value = f?.content ?? d.content
  savedText.value = text.value
  ready.value = true
  escStack.push('full-editor', () => {
    if (preview.value) {
      preview.value = false
      return true
    }
    confirmLeave.value = dirty.value
    if (!dirty.value) router.replace('/skill')
    return true
  })
})

onUnmounted(() => {
  popRenameLayer()
  escStack.pop('full-editor')
})

// ---------------- 目录树 ----------------
/** 折叠状态：相对目录 → 是否折叠（默认全部展开） */
const collapsed = ref<Record<string, boolean>>({})
/** 当前选中的目录（'' = 技能根）：顶部「新建文件 / 新建文件夹」与右键空白处的落点 */
const activeDir = ref('')
/** 目录操作失败的提示（显示在侧栏底部，不弹窗打断编辑） */
const treeError = ref('')
/** 工具条右上角的一次性提示（保存 / 生成 meta 的反馈） */
const notice = ref('')
let noticeTimer: ReturnType<typeof setTimeout> | null = null
function flash(msg: string) {
  notice.value = msg
  if (noticeTimer) clearTimeout(noticeTimer)
  noticeTimer = setTimeout(() => (notice.value = ''), 2600)
}

const files = computed(() => store.detail?.files ?? [])
const dirs = computed(() => store.detail?.dirs ?? [])
const topFiles = computed(() => files.value.filter((f) => !f.name.includes('/')))
/** 目录层级：用缩进表达父子关系（后端给的是完整相对路径，如 references/drafts） */
function depthOf(d: string): number {
  return d.split('/').length - 1
}
function basename(p: string): string {
  return p.slice(p.lastIndexOf('/') + 1)
}
function parentOf(p: string): string {
  const i = p.lastIndexOf('/')
  return i < 0 ? '' : p.slice(0, i)
}
/** 直接挂在某个目录下的文件（不含更深层）；d='' 即技能根 */
function filesIn(d: string) {
  return files.value.filter((f) => {
    // 根目录不能走 startsWith('/') 判断——那会把 SKILL.md 这类根文件全排除掉，
    // 新建时的重名检测就永远看不到已有文件（会直接覆盖「新建文件.md」）
    const rest = d ? (f.name.startsWith(d + '/') ? f.name.slice(d.length + 1) : null) : f.name
    return rest !== null && !rest.includes('/')
  })
}
/**
 * 可见目录：任何一个祖先被折叠，这一支就整段隐藏。
 * 原来的 v-for 直接遍历 dirs（后端给的是扁平全集），折叠时只藏了文件、子文件夹照旧显示，
 * 看起来就是"收起了但没收干净"。
 */
const visibleDirs = computed(() =>
  dirs.value.filter((d) => {
    const parts = d.split('/')
    for (let i = 1; i < parts.length; i += 1) {
      if (collapsed.value[parts.slice(0, i).join('/')]) return false
    }
    return true
  })
)

/** 有子文件或子文件夹才给展开箭头（空文件夹不该出现可点的三角） */
function hasChildren(d: string): boolean {
  return filesIn(d).length > 0 || dirs.value.some((x) => parentOf(x) === d)
}

function toggleDir(d: string) {
  collapsed.value = { ...collapsed.value, [d]: !collapsed.value[d] }
}

/** 点文件夹名：第一次选中（并展开），已选中时再点收起/展开 */
function selectDir(d: string) {
  if (activeDir.value !== d) {
    activeDir.value = d
    collapsed.value = { ...collapsed.value, [d]: false }
    return
  }
  toggleDir(d)
}

/** 点根目录文件行：落点回到技能根 */
function selectRoot() {
  activeDir.value = ''
}

/** 目录被删 / 详情换了：落点回到技能根，避免指向不存在的路径 */
watch(dirs, (list) => {
  if (activeDir.value && !list.includes(activeDir.value)) activeDir.value = ''
})

// ---------------- 新建 / 重命名（右键菜单 + 建完就地改名） ----------------
/** 正在改名的行：path 为相对技能根的路径；isNew 表示是刚建出来、Esc 要删掉的 */
const renaming = ref<{ path: string; kind: 'file' | 'dir'; draft: string; isNew: boolean } | null>(null)
const renameInput = ref<HTMLInputElement | null>(null)
/**
 * 改名态在 Esc 栈里占一层（'inline-edit'）：壳在 window capture 阶段先弹栈，
 * 不占层的话 Esc 会直接把编辑器退掉，输入框根本收不到按键。
 */
let renameLayer = false
function pushRenameLayer() {
  if (renameLayer) return
  renameLayer = true
  escStack.push('inline-edit', () => {
    renameLayer = false
    cancelRename()
    return true
  })
}
function popRenameLayer() {
  if (!renameLayer) return
  renameLayer = false
  escStack.pop('inline-edit')
}
/** v-for 里的字符串 ref 会收成数组（Vue 3.5），用函数 ref 保证拿到单个元素 */
function bindRenameInput(el: unknown) {
  renameInput.value = (el as HTMLInputElement | null) ?? null
}
/** 右键菜单：parent 是「新建」的落点，target 是右键命中的那一项（空白处为 null） */
const treeMenu = ref<{
  x: number
  y: number
  parent: string
  target: { path: string; kind: 'file' | 'dir' } | null
} | null>(null)

function openTreeMenu(
  e: MouseEvent,
  parent: string,
  target: { path: string; kind: 'file' | 'dir' } | null
) {
  treeMenu.value = {
    x: Math.min(e.clientX, window.innerWidth - 188),
    y: Math.min(e.clientY, window.innerHeight - 172),
    parent,
    target,
  }
}

/** 树里的空白右键：落到当前选中目录（没选中即技能根） */
function onTreeContext(e: MouseEvent) {
  if ((e.target as HTMLElement).closest('.ft-row, .ft-dir-row')) return
  openTreeMenu(e, activeDir.value, null)
}

function closeTreeMenu() {
  treeMenu.value = null
}

/** SKILL.md 是技能主体：右键里禁掉「重命名」 */
const isSkillMd = computed(
  () => (treeMenu.value?.target?.path ?? '').toUpperCase() === 'SKILL.MD'
)

function menuCreate(kind: 'file' | 'dir') {
  const parent = treeMenu.value?.parent ?? ''
  closeTreeMenu()
  void createItem(kind, parent)
}

function menuRename() {
  const t = treeMenu.value?.target
  closeTreeMenu()
  if (t) startRename(t)
}

function menuDelete() {
  const t = treeMenu.value?.target
  closeTreeMenu()
  if (!t) return
  if (t.kind === 'dir') deleteDir(t.path)
  else confirmDeleteFile(t.path)
}

/** 默认名：新建文件.md / 新建文件夹，撞名就加序号（只看同层，忽略大小写） */
function defaultName(kind: 'file' | 'dir', parent: string): string {
  const taken = new Set<string>()
  if (kind === 'file') {
    for (const f of filesIn(parent)) taken.add(basename(f.name).toLowerCase())
  } else {
    for (const d of dirs.value) {
      if (parentOf(d) === parent) taken.add(basename(d).toLowerCase())
    }
  }
  const base = kind === 'file' ? '新建文件' : '新建文件夹'
  const ext = kind === 'file' ? '.md' : ''
  for (let i = 1; i < 100; i++) {
    const name = `${base}${i === 1 ? '' : i}${ext}`
    if (!taken.has(name.toLowerCase())) return name
  }
  return `${base}-${Date.now()}${ext}`
}

/** 建了空实体马上进改名态：类型与落点在右键那一刻已经定了，用户只剩「打字」 */
async function createItem(kind: 'file' | 'dir', parent = '') {
  const d = store.detail
  if (!d) return
  treeError.value = ''
  if (parent && !dirs.value.includes(parent)) parent = ''
  const name = defaultName(kind, parent)
  const full = parent ? `${parent}/${name}` : name
  try {
    if (kind === 'dir') {
      await ipc('skill', 'dir_create', { dir: d.dir, name: full })
      const next = { ...collapsed.value }
      const parts = full.split('/')
      for (let i = 1; i <= parts.length; i++) next[parts.slice(0, i).join('/')] = false
      collapsed.value = next
    } else {
      await ipc('skill', 'save_file', { dir: d.dir, name: full, content: '' })
    }
    await store.openDetail(d.id)
    activeDir.value = kind === 'dir' ? full : parent
    renaming.value = { path: full, kind, draft: name, isNew: true }
    pushRenameLayer()
    void nextTick(() => {
      renameInput.value?.focus()
      renameInput.value?.select()
    })
  } catch (e) {
    treeError.value = errText(e)
  }
}

function startRename(t: { path: string; kind: 'file' | 'dir' }) {
  treeError.value = ''
  renaming.value = { path: t.path, kind: t.kind, draft: basename(t.path), isNew: false }
  pushRenameLayer()
  void nextTick(() => {
    renameInput.value?.focus()
    renameInput.value?.select()
  })
}

/** Esc：新建的删掉，已有的保持原名 */
function cancelRename() {
  const r = renaming.value
  renaming.value = null
  popRenameLayer()
  if (r?.isNew) void dropJustCreated(r)
}

async function dropJustCreated(r: { path: string; kind: 'file' | 'dir' }) {
  const d = store.detail
  if (!d) return
  try {
    if (r.kind === 'dir') await ipc('skill', 'dir_delete', { dir: d.dir, name: r.path })
    else await ipc('skill', 'file_delete', { dir: d.dir, name: r.path })
    await store.openDetail(d.id)
  } catch {
    /* 已经不存在就算了（比如用户手快又点了一次） */
  }
}

/**
 * 回车 / 失焦：改名落盘；名字没动就只是退出编辑态。
 *
 * ⚠ 两个坑都在这里，缺任一条就会报「找不到 新建文件.md」：
 *  1) 必须在 await 之前先退出改名态。`store.openDetail()` 一刷新，被改名那一行就没了，
 *     输入框卸载 → 触发 @blur → 再进一次 commitRename；此时旧名文件已被改走，
 *     第二次 rename 必然失败，于是"改名明明成功却弹了个错"。
 *  2) `renameBusy` 兜住 Enter 与 blur 的并发（同一个 tick 里两者都可能触发）。
 */
let renameBusy = false
async function commitRename() {
  if (renameBusy) return
  const r = renaming.value
  const d = store.detail
  if (!r || !d) return
  const draft = r.draft.trim()
  const current = basename(r.path)
  if (!draft || draft === current) {
    renaming.value = null
    popRenameLayer()
    return
  }
  if (draft.includes('/') || draft.includes('\\') || draft === '.' || draft === '..') {
    treeError.value = '名字里不能带斜杠'
    return
  }
  const parent = parentOf(r.path)
  const target = parent ? `${parent}/${draft}` : draft
  renameBusy = true
  renaming.value = null
  popRenameLayer()
  try {
    await ipc('skill', 'rename', { dir: d.dir, from: r.path, to: target })
    await store.openDetail(d.id)
    if (activeFile.value === r.path) doSwitchFile(target)
  } catch (e) {
    treeError.value = errText(e)
    // 改名失败（重名 / 非法字符）：把输入框还回去让用户接着改，而不是直接丢掉
    renaming.value = { ...r }
    pushRenameLayer()
    void nextTick(() => {
      renameInput.value?.focus()
      renameInput.value?.select()
    })
  } finally {
    renameBusy = false
  }
}

function deleteDir(d: string) {
  const det = store.detail
  if (!det) return
  confirmThen(
    `删除文件夹「${d}」？`,
    '里面的空子文件夹会一起删掉；只要还有文件就不能删（先把文件移走或删掉）。',
    '删除文件夹',
    () => void doDeleteDir(d)
  )
}

async function doDeleteDir(d: string) {
  const det = store.detail
  if (!det) return
  try {
    await ipc('skill', 'dir_delete', { dir: det.dir, name: d })
    await store.openDetail(det.id)
    flash(`已删除文件夹 ${d}`)
  } catch (e) {
    treeError.value = errText(e)
  }
}

function errText(e: unknown): string {
  if (typeof e === 'string') return e
  if (e && typeof e === 'object' && 'message' in e) return String((e as { message: unknown }).message)
  return String(e)
}

// ---------------- 文件切换 / 增删 ----------------
/** 待删除文件（确认后删除） */
const delFile = ref<string | null>(null)
/** 统一确认框（Tauri 下 window.confirm 会走 plugin:dialog|message，ACL 未授权直接报错） */
const ask = ref<{ title: string; description: string; confirmText: string; run: () => void } | null>(null)
function confirmThen(title: string, description: string, confirmText: string, run: () => void) {
  ask.value = { title, description, confirmText, run }
}

/** JSON 文件才显示「格式化」：能解析就美化，不能就把错误位置报出来 */
const canFormat = computed(() => fileKind.value === 'text' && /\.json$/i.test(activeFile.value))

function escapeHtml(src: string): string {
  return src
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
}

/**
 * JSON 语法着色：key / 字符串 / 数字 / true|false|null。
 * 只做高亮，不改内容；非 JSON 文件不启用（见 canFormat）。
 */
const jsonHl = computed(() => {
  const src = text.value
  let html = ''
  let last = 0
  const re = /("(?:\\.|[^"\\])*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b/g
  for (const m of src.matchAll(re)) {
    const at = m.index ?? 0
    html += escapeHtml(src.slice(last, at))
    if (m[1] !== undefined) {
      if (m[2] !== undefined) {
        html += `<span class="hl-key">${escapeHtml(m[1])}</span>${escapeHtml(m[2])}`
      } else {
        html += `<span class="hl-str">${escapeHtml(m[1])}</span>`
      }
    } else if (m[3] !== undefined) {
      html += `<span class="hl-num">${escapeHtml(m[3])}</span>`
    } else {
      html += `<span class="hl-lit">${escapeHtml(m[4])}</span>`
    }
    last = at + m[0].length
  }
  html += escapeHtml(src.slice(last))
  // 末尾补一个换行：最后一行空行时两层高度才一致
  return `${html}\n`
})

function syncHlScroll(e: Event) {
  const ta = e.target as HTMLTextAreaElement
  const pre = ta.previousElementSibling as HTMLElement | null
  if (!pre) return
  pre.scrollTop = ta.scrollTop
  pre.scrollLeft = ta.scrollLeft
}

function formatJson() {
  const raw = text.value
  try {
    const parsed = JSON.parse(raw)
    text.value = `${JSON.stringify(parsed, null, 2)}\n`
    treeError.value = ''
    flash('已格式化 JSON')
  } catch (e) {
    // 不覆盖原文，只把错误抛到侧栏
    treeError.value = `JSON 无效：${errText(e)}`
  }
}

/** 当前文件类型：text 可编辑 / image 可预览 / binary 只能外部打开 */
const activeMeta = computed(() => store.detail?.files.find((f) => f.name === activeFile.value) ?? null)
const fileKind = computed(() => activeMeta.value?.kind ?? 'text')
/** 图片预览的 data URL（按需加载，不进列表载荷） */
const imageUrl = ref<string | null>(null)
const imageError = ref('')

watch(
  [activeFile, () => store.detail?.id, fileKind],
  async () => {
    imageUrl.value = null
    imageError.value = ''
    const d = store.detail
    if (!d || fileKind.value !== 'image') return
    try {
      const r = await ipc<{ dataUrl: string }>('skill', 'file_data_url', {
        dir: d.dir,
        name: activeFile.value,
      })
      imageUrl.value = r.dataUrl
    } catch (e) {
      imageError.value = errText(e)
    }
  },
  { immediate: true }
)

function doSwitchFile(name: string) {
  activeFile.value = name
  const f = store.detail?.files.find((x) => x.name === name)
  text.value = f?.content ?? ''
  savedText.value = text.value
}

function switchFile(name: string) {
  if (name === activeFile.value) return
  if (dirty.value) {
    confirmThen('放弃未保存的修改？', `${activeFile.value} 有未保存的修改，切换文件会丢弃它。`, '丢弃并切换', () =>
      doSwitchFile(name)
    )
    return
  }
  doSwitchFile(name)
}

function confirmDeleteFile(name: string) {
  confirmThen(`删除文件「${name}」？`, '删除前会自动整目录备份，可从备份恢复。', '删除文件', () => {
    delFile.value = name
    void deleteFile()
  })
}

async function deleteFile() {
  const name = delFile.value
  const d = store.detail
  delFile.value = null
  if (!name || !d) return
  await ipc('skill', 'file_delete', { dir: d.dir, name })
  await store.openDetail(d.id)
  if (activeFile.value === name) {
    activeFile.value = 'SKILL.md'
    const f = store.detail?.files.find((x) => x.name === 'SKILL.md')
    text.value = f?.content ?? ''
    savedText.value = text.value
  }
}

async function save() {
  const d = store.detail
  if (!d) return
  await ipc('skill', 'save_file', {
    dir: d.dir,
    name: activeFile.value,
    content: text.value,
  })
  savedText.value = text.value
  flash('已保存')
}

/** 在资源管理器中定位当前文件（没有文件名时打开技能目录） */
async function openInExplorer(mode: 'reveal' | 'open' = 'reveal') {
  const d = store.detail
  if (!d) return
  const rel = activeFile.value
  const path = rel ? `${d.dir}/${rel}`.replace(/\\/g, '/') : d.dir
  try {
    await ipc('app', 'open_path', { path, mode })
  } catch (e) {
    treeError.value = errText(e)
  }
}

// ---------------- 一键生成 meta.json（对齐原版 SkillHub） ----------------
type MetaKind = 'market' | 'user' | 'plugin' | 'generic'
interface MetaFormat {
  id: string
  agent: string
  label: string
  fileName: string
  kind: MetaKind
  agentId?: string
  note: string
}

/**
 * 支持的标记格式。文件名沿用原版实测到的官方标记：
 * `_skillhub_meta.json`（市场/通用）、`_user_meta.json`（用户导入）、`_meta.json`（插件清单）。
 */
const META_FORMATS: MetaFormat[] = [
  {
    id: 'workbuddy-market',
    agent: 'WorkBuddy',
    label: '技能市场安装',
    fileName: '_skillhub_meta.json',
    kind: 'market',
    note: '市场来源 + 版本 + 内容哈希，官方结构',
  },
  {
    id: 'workbuddy-user',
    agent: 'WorkBuddy',
    label: '用户导入（精简）',
    fileName: '_user_meta.json',
    kind: 'user',
    note: '只记名称、安装时间与来源类型',
  },
  {
    id: 'workbuddy-plugin',
    agent: 'WorkBuddy',
    label: '插件清单',
    fileName: '_meta.json',
    kind: 'plugin',
    note: '发布者 / slug / 版本 / 发布时间',
  },
  {
    id: 'claude-generic',
    agent: 'Claude Code',
    label: '通用来源标记',
    fileName: '_skillhub_meta.json',
    kind: 'generic',
    agentId: 'claude',
    note: '该 Agent 无官方标记文件，写通用结构',
  },
  {
    id: 'codex-generic',
    agent: 'Codex',
    label: '通用来源标记',
    fileName: '_skillhub_meta.json',
    kind: 'generic',
    agentId: 'codex',
    note: '该 Agent 无官方标记文件，写通用结构',
  },
]

const metaOpen = ref(false)
const metaBusy = ref(false)

watch(metaOpen, (open) => {
  if (open) escStack.push('confirm', () => (metaOpen.value = false))
  else escStack.pop('confirm')
})

/** 1.0 / v1.2 → 1.0.0 / 1.2.0（与原版 normalizeVersion 同规则） */
function normalizeVersion(v: string | null | undefined): string {
  const s = String(v ?? '').trim().replace(/^v/i, '')
  if (!s) return '1.0.0'
  const parts = s.split('.')
  while (parts.length < 3) parts.push('0')
  return parts.slice(0, 3).join('.')
}

async function sha256(text: string): Promise<string> {
  try {
    const buf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))
    return Array.from(new Uint8Array(buf))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('')
  } catch {
    return ''
  }
}

/** 去掉空值，保持字段顺序（与原版 clean 一致） */
function clean(obj: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(obj)) {
    if (v === undefined || v === null || v === '') continue
    if (Array.isArray(v) && v.length === 0) continue
    out[k] = v
  }
  return out
}

async function buildMeta(fmt: MetaFormat): Promise<Record<string, unknown>> {
  const d = store.detail
  if (!d) return {}
  const name = d.name
  const version = normalizeVersion(d.version)
  const installedAt = Date.now()
  if (fmt.kind === 'user') return { name, installedAt, source: 'userImport' }
  if (fmt.kind === 'plugin') {
    return { ownerId: 'local', slug: name, version, publishedAt: installedAt }
  }
  const hash = await sha256(d.content || '')
  if (fmt.kind === 'market') {
    return clean({
      name,
      installedAt,
      source: 'marketplace',
      version,
      description_zh: d.description,
      installedContentHash: hash ? `sha256:${hash}` : undefined,
    })
  }
  return clean({
    name,
    installedAt,
    source: 'local',
    version,
    description_zh: d.description,
    installedContentHash: hash ? `sha256:${hash}` : undefined,
    generator: 'ConsoleKit',
  })
}

async function addMeta(fmt: MetaFormat) {
  const d = store.detail
  if (!d || metaBusy.value) return
  // 目标文件已存在：别静默覆盖用户手写的 meta
  if (d.files.some((f) => f.name === fmt.fileName)) {
    metaOpen.value = false
    confirmThen(
      `「${fmt.fileName}」已存在`,
      '继续生成会覆盖现有内容（包括你手改过的字段）。',
      '覆盖生成',
      () => void doAddMeta(fmt)
    )
    return
  }
  await doAddMeta(fmt)
}

async function doAddMeta(fmt: MetaFormat) {
  const d = store.detail
  if (!d || metaBusy.value) return
  metaBusy.value = true
  try {
    const data = await buildMeta(fmt)
    const content = `${JSON.stringify(data, null, 2)}\n`
    await ipc('skill', 'save_file', { dir: d.dir, name: fmt.fileName, content })
    await store.openDetail(d.id)
    metaOpen.value = false
    await switchFile(fmt.fileName)
    flash(`已生成 ${fmt.fileName}`)
  } catch (e) {
    treeError.value = errText(e)
  } finally {
    metaBusy.value = false
  }
}


// ---------------- 配置元数据：SKILL.md 头部声明 ----------------
const metaCfgOpen = ref(false)
const fmName = ref('')
const fmDisplay = ref('')
const fmDesc = ref('')
const fmBusy = ref(false)
const fmError = ref('')

watch(metaCfgOpen, (open) => {
  if (open) escStack.push('confirm', () => (metaCfgOpen.value = false))
  else escStack.pop('confirm')
})

/** 当前 active 的是 SKILL.md 且有未保存改动：保存元数据时会顺带把它写盘 */
const fmHasDraftEdits = computed(
  () => activeFile.value.toLowerCase() === 'skill.md' && dirty.value
)

/** 从 SKILL.md 文本里读头部声明的三个字段（与后端 parse_frontmatter 同规则） */
function readHeaderFields(content: string): { name: string; display: string; description: string } {
  const out = { name: '', display: '', description: '' }
  const lines = content.replace(/^\uFEFF/, '').replace(/\r\n/g, '\n').split('\n')
  if ((lines[0] ?? '').trim() !== '---') return out
  const clean = (v: string) => v.trim().replace(/^["']|["']$/g, '')
  for (let i = 1; i < lines.length; i += 1) {
    const t = lines[i].trim()
    if (t === '---') break
    if (t.startsWith('display_name:')) out.display = clean(t.slice('display_name:'.length))
    else if (t.startsWith('name:')) out.name = clean(t.slice('name:'.length))
    else if (t.startsWith('description:')) out.description = clean(t.slice('description:'.length))
  }
  return out
}

async function openMetaConfig() {
  const d = store.detail
  if (!d) return
  const isSkillMd = activeFile.value.toLowerCase() === 'skill.md'
  let base: string
  if (isSkillMd) {
    base = text.value // 用当前编辑文本，别把未保存的改动静默丢掉
  } else {
    await store.openDetail(d.id)
    const f = store.detail?.files.find((x) => x.name.toLowerCase() === 'skill.md')
    base = f?.content ?? store.detail?.content ?? ''
  }
  const h = readHeaderFields(base)
  fmName.value = h.name || store.detail?.name || d.name
  fmDisplay.value = h.display
  fmDesc.value = h.description || store.detail?.description || ''
  fmError.value = ''
  metaCfgOpen.value = true
}

async function submitMetaConfig() {
  const d = store.detail
  if (!d || fmBusy.value) return
  const name = fmName.value.trim()
  if (!name) {
    fmError.value = 'name 不能为空'
    return
  }
  fmBusy.value = true
  fmError.value = ''
  try {
    const isSkillMd = activeFile.value.toLowerCase() === 'skill.md'
    const payload: Record<string, unknown> = {
      dir: d.dir,
      name,
      displayName: fmDisplay.value.trim(),
      description: fmDesc.value.trim(),
    }
    // SKILL.md 是当前文件时，把当前文本一起给后端：未保存的改动与头部声明一起落盘
    if (isSkillMd) payload.content = text.value
    const r = await ipc<{ content: string; name: string; displayName: string; description: string; changed: boolean }>(
      'skill',
      'frontmatter_set',
      payload
    )
    await store.openDetail(d.id)
    if (isSkillMd) {
      text.value = r.content
      savedText.value = r.content
    }
    metaCfgOpen.value = false
    flash(r.changed ? '头部声明已保存' : '头部声明没有变化')
    void store.load()
  } catch (e) {
    fmError.value = errText(e)
  } finally {
    fmBusy.value = false
  }
}

// ---------------- 缩进：Tab / Shift+Tab ----------------
/**
 * 编辑区是裸 textarea，Tab 走浏览器默认行为 = 把焦点移到下一个控件，
 * 在写 Markdown / JSON 时几乎等于"按了没反应"。
 * 这里接管成：Tab 插入两个空格、Shift+Tab 反缩进；多行选区按行整体缩进。
 * ⚠ 只吃「干净的 Tab」——Ctrl/⌘/Alt + Tab 仍交给系统（切窗口/切应用）。
 */
const INDENT = '  '

function indentSelection(el: HTMLTextAreaElement, outdent: boolean) {
  const value = el.value
  const start = el.selectionStart
  const end = el.selectionEnd
  const lineStart = value.lastIndexOf('\n', start - 1) + 1
  const multiline = value.slice(start, end).includes('\n')

  // 单行 + 缩进：光标处插入（有选区就替换掉）
  if (!outdent && !multiline) {
    return {
      next: value.slice(0, start) + INDENT + value.slice(end),
      start: start + INDENT.length,
      end: start + INDENT.length,
    }
  }

  // 涉及到的整行范围
  const nextBreak = value.indexOf('\n', end)
  const blockEnd = multiline || nextBreak === -1 ? (multiline ? end : value.length) : nextBreak
  const lines = value.slice(lineStart, blockEnd).split('\n')

  let removedFirst = 0
  let removedTotal = 0
  const nextLines = lines.map((line, i) => {
    if (!outdent) return INDENT + line
    // 反缩进：优先去掉一个缩进块，其次一个制表符，再次一个空格
    let n = 0
    if (line.startsWith(INDENT)) n = INDENT.length
    else if (line.startsWith('\t')) n = 1
    else if (line.startsWith(' ')) n = 1
    if (i === 0) removedFirst = n
    removedTotal += n
    return line.slice(n)
  })

  const next = value.slice(0, lineStart) + nextLines.join('\n') + value.slice(blockEnd)
  if (!outdent) {
    return { next, start: start + INDENT.length, end: end + INDENT.length * lines.length }
  }
  return {
    next,
    start: Math.max(lineStart, start - removedFirst),
    end: Math.max(lineStart, end - removedTotal),
  }
}

/** 两个 textarea（带高亮的 / 普通的）共用 */
async function onEditorKeydown(e: KeyboardEvent) {
  if (e.key !== 'Tab' || e.ctrlKey || e.metaKey || e.altKey) return
  const el = e.target as HTMLTextAreaElement | null
  if (!el || el.tagName !== 'TEXTAREA') return
  e.preventDefault()
  const { next, start, end } = indentSelection(el, e.shiftKey)
  if (next === el.value) return
  const el2 = el
  text.value = next
  // v-model 会重写 textarea 的值，等一帧再恢复光标/选区
  await nextTick()
  el2.setSelectionRange(start, end)
}

// ---------------- 快捷键 / 离开 ----------------
function onKeydown(e: KeyboardEvent) {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
    e.preventDefault()
    void save()
  }
}

async function leaveEditor() {
  confirmLeave.value = false
  await store.load()
  router.replace('/skill')
}
</script>

<template>
  <div v-if="ready" class="editor-page" tabindex="0" @keydown="onKeydown">
    <div class="toolbar">
      <button
        class="btn"
        type="button"
        @click="dirty ? (confirmLeave = true) : leaveEditor()"
      >
        ‹ 返回
      </button>
      <span class="filename mono">{{ store.detail?.name ?? '' }} / {{ activeFile }}</span>
      <span v-if="dirty" class="dirty-tag">未保存</span>
      <span v-if="notice" class="flash-tag">{{ notice }}</span>
      <span class="spacer" />
      <button class="btn" type="button" title="在资源管理器中打开当前文件所在位置" @click="openInExplorer('reveal')">
        打开目录
      </button>
      <button
        v-if="canFormat"
        class="btn ghost"
        type="button"
        title="校验并格式化当前 JSON（解析失败会把错误写在左侧底部）"
        @click="formatJson"
      >
        格式化
      </button>
      <button class="btn" type="button" title="按 Agent 格式生成 *_meta.json" @click="metaOpen = true">
        生成 meta
      </button>
      <button
        class="btn"
        type="button"
        title="配置 SKILL.md 头部声明：name / display_name / description"
        @click="openMetaConfig"
      >
        配置元数据
      </button>
      <button
        v-if="isMd"
        class="btn"
        :class="{ active: preview }"
        type="button"
        @click="preview = !preview"
      >
        预览
      </button>
      <button class="btn primary" :class="{ dim: !dirty }" type="button" @click="save">
        保存 {{ shortcut('save') }}
      </button>
    </div>

    <div class="editor-body">
      <!-- S2 文件栏：目录树 -->
      <aside class="filetree">
        <div class="ft-head">
          <button
            v-if="activeDir"
            class="ft-head-reset"
            type="button"
            title="右键树空白处会新建到这里；点击回到技能根"
            @click="selectRoot()"
          >
            落点 {{ activeDir }}
          </button>
          <span v-else>文件 {{ files.length }}</span>
          <span class="ft-tools">
            <button
              class="ft-add"
              type="button"
              title="在技能根目录新建文件（想建到某层就用那行右侧的 ＋）"
              @click="createItem('file', '')"
            >
              <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 1.5h5L13 5.5v9h-9z" /></svg>
            </button>
            <button
              class="ft-add"
              type="button"
              title="在技能根目录新建文件夹（想建到某层就用那行右侧的 ＋）"
              @click="createItem('dir', '')"
            >
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <path d="M1.5 4.5h5l1.2 1.4h6.8v7.6h-13z" />
              </svg>
            </button>
          </span>
        </div>

        <div class="ft-list" @contextmenu.prevent="onTreeContext">
          <!-- 根目录文件 -->
          <div
            v-for="f in topFiles"
            :key="f.name"
            class="ft-row root"
            :class="{ active: f.name === activeFile }"
            @contextmenu.prevent.stop="openTreeMenu($event, '', { path: f.name, kind: 'file' })"
          >
            <input
              v-if="renaming?.path === f.name"
              :ref="bindRenameInput"
              v-model="renaming.draft"
              class="ft-rename"
              @keydown.enter="commitRename"
              @keydown.esc.stop="cancelRename"
              @blur="commitRename"
            />
            <button
              v-else
              class="ft-item"
              type="button"
              :title="f.name"
              @click="selectRoot(); switchFile(f.name)"
            >
              <span class="ft-name">{{ f.name }}</span>
            </button>
            <button
              v-if="f.name.toUpperCase() !== 'SKILL.MD'"
              class="ft-act danger"
              type="button"
              title="删除文件"
              @click.stop="confirmDeleteFile(f.name)"
            >
              ✕
            </button>
          </div>

          <!-- 文件夹（含子文件夹，按层级缩进） -->
          <div v-for="d in visibleDirs" :key="d" class="ft-dir">
            <div
              class="ft-dir-row"
              :class="{ selected: activeDir === d }"
              :style="{ paddingLeft: `${6 + depthOf(d) * 12}px` }"
              @contextmenu.prevent.stop="openTreeMenu($event, d, { path: d, kind: 'dir' })"
            >
              <button
                class="ft-toggle"
                :class="{ blank: !hasChildren(d) }"
                type="button"
                :disabled="!hasChildren(d)"
                :title="collapsed[d] ? '展开' : '折叠'"
                @click="toggleDir(d)"
              >
                <svg class="ft-chev" :class="{ collapsed: collapsed[d] }" viewBox="0 0 16 16" aria-hidden="true">
                  <path d="M4.5 6.5 8 10l3.5-3.5" />
                </svg>
              </button>
              <input
                v-if="renaming?.path === d"
                :ref="bindRenameInput"
                v-model="renaming.draft"
                class="ft-rename"
                @keydown.enter="commitRename"
                @keydown.esc.stop="cancelRename"
                @blur="commitRename"
              />
              <button
                v-else
                class="ft-dir-name"
                type="button"
                :title="`选中 ${d}（新建落点）；再点一次折叠`"
                @click="selectDir(d)"
              >
                <svg class="ft-folder" viewBox="0 0 16 16" aria-hidden="true">
                  <path d="M1.5 4.5h5l1.2 1.4h6.8v7.6h-13z" />
                </svg>
                <span class="ft-name">{{ d.slice(d.lastIndexOf('/') + 1) }}</span>
                <span class="ft-count">{{ filesIn(d).length }}</span>
              </button>
              <button
                class="ft-act"
                type="button"
                :title="`在 ${d} 下新建（文件 / 文件夹 / 重命名）`"
                @click.stop="openTreeMenu($event, d, { path: d, kind: 'dir' })"
              >
                ＋
              </button>
              <button class="ft-act danger" type="button" :title="`删除文件夹 ${d}`" @click.stop="deleteDir(d)">
                ✕
              </button>
            </div>
            <template v-if="!collapsed[d]">
              <div
                v-for="f in filesIn(d)"
                :key="f.name"
                class="ft-row"
                :class="{ active: f.name === activeFile }"
                :style="{ paddingLeft: `${32 + depthOf(d) * 12}px` }"
                @contextmenu.prevent.stop="openTreeMenu($event, d, { path: f.name, kind: 'file' })"
              >
                <input
                  v-if="renaming?.path === f.name"
                  :ref="bindRenameInput"
                  v-model="renaming.draft"
                  class="ft-rename"
                  @keydown.enter="commitRename"
                  @keydown.esc.stop="cancelRename"
                  @blur="commitRename"
                />
                <button
                  v-else
                  class="ft-item"
                  type="button"
                  :title="f.name"
                  @click="switchFile(f.name)"
                >
                  <span class="ft-name">{{ f.name.slice(f.name.lastIndexOf('/') + 1) }}</span>
                </button>
                <button class="ft-act danger" type="button" title="删除文件" @click.stop="confirmDeleteFile(f.name)">
                  ✕
                </button>
              </div>
            </template>
          </div>

          <div v-if="!files.length && !dirs.length" class="ft-empty">这个技能还没有文件</div>
        </div>

        <div v-if="treeError" class="ft-error" :title="treeError">{{ treeError }}</div>
      </aside>

      <!-- 目录树右键菜单：新建的落点由右键上下文决定（文件夹行 = 该层，空白 = 当前选中目录） -->
      <Teleport to="body">
        <div v-if="treeMenu" class="tm-scrim" @click="closeTreeMenu" @contextmenu.prevent="closeTreeMenu">
          <div class="tree-menu" :style="{ left: `${treeMenu.x}px`, top: `${treeMenu.y}px` }">
            <button class="tm-item" type="button" @click="menuCreate('file')">新建文件</button>
            <button class="tm-item" type="button" @click="menuCreate('dir')">新建文件夹</button>
            <template v-if="treeMenu.target">
              <div class="tm-sep" />
              <button class="tm-item" type="button" :disabled="isSkillMd" @click="menuRename">重命名</button>
              <button class="tm-item danger" type="button" @click="menuDelete">删除</button>
            </template>
            <div class="tm-hint">
              {{ treeMenu.parent ? `新建到 ${treeMenu.parent}/` : '新建到技能根目录' }}
            </div>
          </div>
        </div>
      </Teleport>

      <div class="split" :class="{ 'preview-mode': preview }">
        <div v-if="fileKind === 'text' && canFormat" class="edit-wrap">
          <!-- 下层是带高亮的只读渲染，上层 textarea 文字透明、只留光标：两层字体/内距完全一致才不错位 -->
          <pre class="edit-hl mono" aria-hidden="true"><code v-html="jsonHl"></code></pre>
          <textarea
            v-model="text"
            class="edit mono"
            spellcheck="false"
            wrap="off"
            @scroll="syncHlScroll"
            @keydown="onEditorKeydown"
          />
        </div>
        <textarea
          v-else-if="fileKind === 'text'"
          v-model="text"
          class="edit mono"
          spellcheck="false"
          :placeholder="`在此编辑 ${activeFile}`"
          @keydown="onEditorKeydown"
        />
        <!-- 图片 / 二进制不在编辑器里硬解：给一句说明 + 用系统默认程序打开 -->
        <div v-else class="non-text">
          <img v-if="fileKind === 'image' && imageUrl" class="nt-img" :src="imageUrl" :alt="activeFile" />
          <div v-else class="nt-icon">{{ fileKind === 'image' ? '🖼' : '📦' }}</div>
          <div class="nt-title">
            {{
              fileKind === 'image'
                ? imageUrl
                  ? '图片预览'
                  : imageError || '正在载入图片…'
                : '这是二进制文件，无法内联编辑'
            }}
          </div>
          <div class="nt-sub mono">{{ activeFile }} · {{ Math.round((activeMeta?.size ?? 0) / 1024) }} KB</div>
          <div class="nt-actions">
            <button class="btn primary" type="button" @click="openInExplorer('open')">用默认程序打开</button>
            <button class="btn ghost" type="button" @click="openInExplorer('reveal')">在文件夹中显示</button>
          </div>
        </div>
        <div v-if="preview && fileKind === 'text'" class="preview md-preview" v-html="previewHtml" />
      </div>
    </div>
  </div>

  <!-- 数据守卫：详情未就绪 -->
  <div v-else class="editor-loading">正在载入技能…</div>

  <!-- 生成 meta：按 Agent 选格式，一键写入技能根目录 -->
  <Teleport to="body">
    <div v-if="metaOpen" class="scrim" @click.self="metaOpen = false">
      <div class="meta-dialog">
        <div class="meta-head">
          <h2>生成元数据文件</h2>
          <span class="spacer" />
          <CloseButton @close="metaOpen = false" />
        </div>
        <p class="meta-sub">按所选 Agent 的格式写入技能根目录；同名文件已存在时会先确认再覆盖。</p>
        <div class="meta-list">
          <button
            v-for="fmt in META_FORMATS"
            :key="fmt.id"
            class="meta-row"
            type="button"
            :disabled="metaBusy"
            @click="addMeta(fmt)"
          >
            <span class="meta-agent">{{ fmt.agent }}</span>
            <span class="meta-label">{{ fmt.label }}</span>
            <span class="meta-file mono">{{ fmt.fileName }}</span>
            <span class="meta-note">{{ fmt.note }}</span>
          </button>
        </div>
      </div>
    </div>
  </Teleport>


  <!-- 配置元数据：SKILL.md 头部声明 -->
  <Teleport to="body">
    <div v-if="metaCfgOpen" class="scrim" @click.self="metaCfgOpen = false">
      <div class="meta-dialog fm-dialog">
        <div class="meta-head">
          <h2>配置元数据</h2>
          <span class="spacer" />
          <CloseButton @close="metaCfgOpen = false" />
        </div>
        <p class="meta-sub">
          写入 SKILL.md 顶部「---」之间的头部声明；其它字段与正文保持原样。
        </p>
        <label class="fm-field">
          <span class="fm-label">name <b class="fm-req">*</b></span>
          <input
            v-model="fmName"
            class="fm-input"
            type="text"
            placeholder="技能标识名（必填）"
            spellcheck="false"
            @keydown.enter.prevent="submitMetaConfig"
          />
        </label>
        <label class="fm-field">
          <span class="fm-label">display_name</span>
          <input
            v-model="fmDisplay"
            class="fm-input"
            type="text"
            placeholder="展示名（留空则用 name 显示）"
            spellcheck="false"
            @keydown.enter.prevent="submitMetaConfig"
          />
        </label>
        <label class="fm-field">
          <span class="fm-label">description</span>
          <textarea
            v-model="fmDesc"
            class="fm-input fm-area"
            rows="3"
            placeholder="一句话说明用途与触发时机"
            spellcheck="false"
          />
        </label>
        <p v-if="fmHasDraftEdits" class="fm-warn">
          当前 SKILL.md 有未保存修改，保存元数据时会一并写入。
        </p>
        <p v-if="fmError" class="fm-error">{{ fmError }}</p>
        <div class="fm-actions">
          <button class="btn ghost" type="button" :disabled="fmBusy" @click="metaCfgOpen = false">取消</button>
          <button class="btn primary" type="button" :disabled="fmBusy" @click="submitMetaConfig">
            {{ fmBusy ? '保存中…' : '保存' }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>

  <ConfirmDialog
    :open="ask !== null"
    :title="ask?.title ?? ''"
    :description="ask?.description ?? ''"
    :confirm-text="ask?.confirmText ?? '确定'"
    danger
    @confirm="ask && ask.run(); ask = null"
    @cancel="ask = null"
  />

  <ConfirmDialog
    :open="confirmLeave"
    :title="`放弃未保存的修改？`"
    :description="`${activeFile} 有未保存的修改。可以保存后再离开，或放弃修改返回技能库。`"
    confirm-text="放弃修改"
    danger
    @confirm="leaveEditor"
    @cancel="confirmLeave = false"
  />
</template>

<style scoped>
.fm-dialog {
  width: 440px;
}
.fm-field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.fm-label {
  font-size: 11px;
  color: var(--ck-on-surface-2);
}
.fm-req {
  color: var(--ck-danger);
  font-weight: 600;
}
.fm-input {
  width: 100%;
  box-sizing: border-box;
  padding: 7px 9px;
  font-size: 12px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.fm-input:focus {
  border-color: var(--ck-accent);
}
.fm-area {
  resize: vertical;
  line-height: 1.6;
  font-family: inherit;
}
.fm-warn {
  margin: 0;
  font-size: 11px;
  color: var(--ck-warning);
}
.fm-error {
  margin: 0;
  font-size: 11px;
  line-height: 1.5;
  color: var(--ck-danger);
}
.fm-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 2px;
}

.editor-loading {
  display: grid;
  place-items: center;
  height: 100%;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.editor-body {
  flex: 1;
  min-height: 0;
  display: flex;
}
/* ===== 左侧目录树 ===== */
.filetree {
  width: 232px;
  flex: none;
  border-right: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  display: flex;
  flex-direction: column;
  padding: 8px 6px;
  gap: 2px;
  min-height: 0;
}
.ft-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  padding: 0 6px 6px;
}
.ft-tools {
  display: inline-flex;
  gap: 2px;
}
/* 顶部左侧：有落点时显示「落点 X」，点一下回技能根 */
.ft-head-reset {
  flex: 1;
  min-width: 0;
  padding: 0;
  border: none;
  background: transparent;
  font-size: 11px;
  color: var(--ck-accent);
  text-align: left;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
}
.ft-head-reset:hover {
  text-decoration: underline;
}
.ft-add {
  width: 22px;
  height: 22px;
  display: grid;
  place-items: center;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-2);
  cursor: pointer;
}
.ft-add:hover {
  background: var(--ck-panel);
  color: var(--ck-accent);
}
.ft-add svg {
  width: 13px;
  height: 13px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.3;
  stroke-linejoin: round;
}
/* 就地改名输入框：只占一行，不再有第二行 meta（类型与落点在右键时已定） */
.ft-rename {
  flex: 1;
  min-width: 0;
  height: 24px;
  margin: 0 2px;
  padding: 0 6px;
  border: 1px solid var(--ck-accent);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  font-size: 11px;
  font-family: var(--ck-mono);
  outline: none;
}
/* 目录树右键菜单 */
.tm-scrim {
  position: fixed;
  inset: 0;
  z-index: 90;
  background: transparent;
}
.tree-menu {
  position: fixed;
  min-width: 168px;
  padding: 4px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
}
.tm-item {
  height: 28px;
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
.tm-item:hover:not(:disabled) {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.tm-item:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.tm-item.danger:hover {
  color: var(--ck-danger);
  background: var(--ck-danger-soft);
}
.tm-sep {
  height: 1px;
  margin: 4px 6px;
  background: var(--ck-line);
}
.tm-hint {
  padding: 4px 10px 2px;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.ft-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 1px;
}
.ft-row {
  display: flex;
  align-items: center;
  gap: 2px;
  border-radius: var(--ck-radius-s);
}
/* 根目录文件与文件夹名左对齐（文件夹前面有折叠箭头的位置） */
.ft-row.root {
  padding-left: 16px;
}
.ft-row:hover,
.ft-dir-row:hover {
  background: var(--ck-panel);
}
.ft-row.active {
  background: var(--ck-accent-soft);
}
/* 选中的文件夹 = 新建落点（放 hover 之后，hover 不覆盖选中态） */
.ft-dir-row.selected {
  background: var(--ck-accent-soft);
}
.ft-dir-row.selected .ft-dir-name,
.ft-dir-row.selected .ft-folder {
  color: var(--ck-accent);
}
.ft-dir-row.selected .ft-folder {
  stroke: var(--ck-accent);
}
.ft-item {
  flex: 1;
  min-width: 0;
  height: 26px;
  padding: 0 4px 0 8px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11px;
  font-family: var(--ck-mono);
  text-align: left;
  cursor: pointer;
}
.ft-row.active .ft-item {
  color: var(--ck-accent);
}
.ft-dir-row {
  display: flex;
  align-items: center;
  gap: 2px;
  height: 26px;
  border-radius: var(--ck-radius-s);
  padding-right: 4px;
}
/* 没有子项的文件夹：箭头留位但不可见，保持同层名字对齐 */
.ft-toggle.blank {
  visibility: hidden;
  pointer-events: none;
}
.ft-toggle {
  width: 16px;
  height: 20px;
  flex: none;
  display: grid;
  place-items: center;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
  font-size: 11px;
}
.ft-chev {
  width: 11px;
  height: 11px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.5;
  stroke-linecap: round;
  stroke-linejoin: round;
  transition: transform 0.12s var(--ck-ease);
}
.ft-chev.collapsed {
  transform: rotate(-90deg);
}
.ft-dir-name {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 5px;
  height: 24px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 11.5px;
  cursor: pointer;
  text-align: left;
}
.ft-folder {
  width: 13px;
  height: 13px;
  flex: none;
  fill: none;
  stroke: color-mix(in srgb, var(--ck-accent) 62%, var(--ck-on-surface-3));
  stroke-width: 1.25;
  stroke-linejoin: round;
}
.ft-count {
  flex: none;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.ft-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ft-act {
  flex: none;
  width: 20px;
  height: 20px;
  display: grid;
  place-items: center;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 11px;
  cursor: pointer;
  opacity: 0;
}
/* 新建入口常显（半透明），否则不 hover 就找不到；删除仍只在 hover 出现 */
.ft-dir-row .ft-act:not(.danger) {
  opacity: 0.5;
}
.ft-row:hover .ft-act,
.ft-dir-row:hover .ft-act,
.ft-act:focus-visible {
  opacity: 1;
}
.ft-act:hover {
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
}
.ft-act.danger:hover {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.ft-empty {
  padding: 14px 8px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  text-align: center;
}
.ft-error {
  padding: 6px 8px;
  font-size: 11px;
  line-height: 15px;
  color: var(--ck-danger);
  background: var(--ck-danger-soft);
  border-radius: var(--ck-radius-s);
  overflow: hidden;
  text-overflow: ellipsis;
}
/* ===== 工具条 / 编辑区 ===== */
.editor-page {
  display: flex;
  flex-direction: column;
  height: 100%;
  outline: none;
}
.toolbar {
  display: flex;
  align-items: center;
  gap: 10px;
  height: 48px;
  flex: none;
  padding: 0 14px;
  border-bottom: 1px solid var(--ck-line);
}
.filename {
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.dirty-tag {
  font-size: 10px;
  padding: 2px 6px;
  border-radius: var(--ck-radius-s);
  background: #de8b2e22;
  color: #de8b2e;
}
.flash-tag {
  font-size: 10px;
  padding: 2px 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.spacer {
  flex: 1;
}
.split {
  flex: 1;
  min-height: 0;
  display: flex;
  gap: 1px;
  background: var(--ck-line);
}
.edit-wrap {
  position: relative;
  flex: 1;
  min-height: 0;
}
/* 两层必须同字体、同内距、同行高，否则光标和高亮会错开 */
.edit-wrap > .edit {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  color: transparent;
  caret-color: var(--ck-on-surface);
  background: transparent;
  white-space: pre;
  overflow: auto;
  z-index: 1;
}
.edit-hl {
  position: absolute;
  inset: 0;
  margin: 0;
  padding: 20px 24px;
  font-size: 13px;
  line-height: 22px;
  white-space: pre;
  overflow: hidden;
  color: var(--ck-on-surface-2);
  background: var(--ck-panel);
  pointer-events: none;
  z-index: 0;
}
:deep(.hl-key) {
  color: var(--ck-accent);
}
:deep(.hl-str) {
  color: color-mix(in srgb, #2f9e6a 78%, var(--ck-on-surface));
}
:deep(.hl-num) {
  color: color-mix(in srgb, #c77a22 82%, var(--ck-on-surface));
}
:deep(.hl-lit) {
  color: color-mix(in srgb, #c2566e 80%, var(--ck-on-surface));
}
.edit {
  flex: 1;
  border: none;
  outline: none;
  resize: none;
  padding: 20px 24px;
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  font-size: 13px;
  line-height: 22px;
}
.preview {
  flex: 1;
  overflow: auto;
  background: var(--ck-panel-sunken);
}
.md-preview {
  padding: 20px 24px;
  font-size: 13px;
  line-height: 22px;
  color: var(--ck-on-surface-2);
}
.md-preview :deep(h1),
.md-preview :deep(h2),
.md-preview :deep(h3) {
  color: var(--ck-on-surface);
  margin: 14px 0 8px;
}
.md-preview :deep(pre) {
  background: #0e1116;
  color: #c9d1d9;
  border-radius: var(--ck-radius-m);
  padding: 12px;
  font-size: 12px;
  overflow: auto;
}
.md-preview :deep(code) {
  font-family: var(--ck-mono);
}
.non-text {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  background: var(--ck-panel);
}
.nt-img {
  max-width: min(560px, 82%);
  max-height: 62%;
  object-fit: contain;
  border-radius: var(--ck-radius-m);
  box-shadow: var(--ck-shadow-e2);
  background: var(--ck-panel-sunken);
}
.nt-icon {
  font-size: 34px;
  opacity: 0.5;
}
.nt-title {
  font-size: 13px;
  color: var(--ck-on-surface);
}
.nt-sub {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.nt-actions {
  display: flex;
  gap: 8px;
  margin-top: 6px;
}
.md-preview :deep(blockquote) {
  border-left: 3px solid var(--ck-line-strong);
  margin: 8px 0;
  padding: 2px 12px;
  color: var(--ck-on-surface-3);
}
.mono {
  font-family: var(--ck-mono);
}
/* ===== 生成 meta 弹窗 ===== */
.scrim {
  position: fixed;
  inset: 0;
  z-index: 90;
  display: grid;
  place-items: center;
  background: var(--ck-scrim);
  animation: ck-fade 0.16s var(--ck-ease) both;
}
.meta-dialog {
  width: 460px;
  max-height: min(72vh, 560px);
  padding: 18px 20px 16px;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.meta-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.meta-head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 500;
}
.meta-sub {
  margin: 0;
  font-size: 11px;
  line-height: 16px;
  color: var(--ck-on-surface-3);
}
.meta-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-height: 0;
  overflow: auto;
  padding: 2px;
}
.meta-row {
  display: grid;
  grid-template-columns: 88px 1fr auto;
  grid-template-areas:
    'agent label file'
    'note note note';
  gap: 2px 8px;
  padding: 8px 10px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  text-align: left;
  cursor: pointer;
}
.meta-row:hover {
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.meta-agent {
  grid-area: agent;
  font-size: 11px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.meta-label {
  grid-area: label;
  font-size: 12px;
  color: var(--ck-on-surface);
}
.meta-file {
  grid-area: file;
  font-size: 10.5px;
  color: var(--ck-on-surface-2);
}
.meta-note {
  grid-area: note;
  font-size: 10.5px;
  color: var(--ck-on-surface-3);
}
</style>
