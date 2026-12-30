<script setup lang="ts">
/**
 * M-01 MOD 管理（v1 首版：赛博朋克 2077）。
 *
 * 列表顺序只是整理/展示（拖拽、上移下移），不参与部署胜负；
 * 冲突时由「覆盖规则」决定谁覆盖谁（没有规则按 MOD 名兜底）。
 * 安装 → 部署 → 冲突 → 卸载都走同一份「部署计划」，UI 里的覆盖计数与冲突数不是估的。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ConfirmDialog, Modal, Skeleton } from '@ck/ui'
import {
  deepLinkRegister,
  deepLinkStatus,
  ipc,
  listenTopic,
  type NxmHandlerStatus,
  onDragDrop,
  openUrl,
  revealPath,
  shellPickFile,
  shellPickFiles,
  shellSaveFile,
  usePlatform,
} from '@ck/kernel'
import {
  useModsStore,
  type Conflicts,
  type DownloadRow,
  type OverrideRow,
  type DriftResult,
  type FrameworkItem,
  type InstallPreview,
  type LoadOrder,
  type LabelRow,
  type ModRow,
  type NexusRequirementsPayload,
  type NexusRequirementRow,
  type ProfileRow,
} from '../store'

const router = useRouter()
const route = useRoute()
const store = useModsStore()
const { shortcut } = usePlatform()
/** 本次会话是否已尝试回填旧 MOD 版本号（只做一次，后台静默） */
let versionFillTried = false

/** 分类筛选（多选；'' 表示未分类；空数组 = 全部） */
const activeCats = ref<string[]>([])
/** 左侧分类栏宽度（可拖动，持久化到本地） */
const LEFT_W_KEY = 'ck.mods.leftPaneWidth'
const LEFT_W_DEFAULT = 208
function clampLeftW(w: number): number {
  return Math.min(440, Math.max(168, Math.round(w)))
}
const leftPaneW = ref(LEFT_W_DEFAULT)
try {
  const savedW = Number(localStorage.getItem(LEFT_W_KEY))
  if (Number.isFinite(savedW) && savedW > 0) leftPaneW.value = clampLeftW(savedW)
} catch {
  /* 忽略存储异常 */
}
function startLeftResize(e: PointerEvent) {
  if (e.button !== 0) return
  e.preventDefault()
  const startX = e.clientX
  const startW = leftPaneW.value
  const onMove = (ev: PointerEvent) => {
    leftPaneW.value = clampLeftW(startW + ev.clientX - startX)
  }
  const onUp = () => {
    window.removeEventListener('pointermove', onMove)
    window.removeEventListener('pointerup', onUp)
    try {
      localStorage.setItem(LEFT_W_KEY, String(leftPaneW.value))
    } catch {
      /* 持久化失败不影响本次拖动 */
    }
  }
  window.addEventListener('pointermove', onMove)
  window.addEventListener('pointerup', onUp)
}
function resetLeftWidth() {
  leftPaneW.value = LEFT_W_DEFAULT
  try {
    localStorage.setItem(LEFT_W_KEY, String(LEFT_W_DEFAULT))
  } catch {
    /* ignore */
  }
}
function toggleIn(arr: string[], id: string): string[] {
  return arr.includes(id) ? arr.filter((x) => x !== id) : [...arr, id]
}
function toggleCat(id: string) {
  activeCats.value = toggleIn(activeCats.value, id)
}
function toggleTagFilter(id: string) {
  tagFilters.value = toggleIn(tagFilters.value, id)
}
function toggleLabelFilter(id: string) {
  labelFilters.value = toggleIn(labelFilters.value, id)
}
const selectedId = ref('')
const settingsOpen = ref(false)
const form = ref({
  gameDir: '',
  modsDir: '',
  installKind: 'hardlink' as 'hardlink' | 'copy',
  downloadConcurrency: 5,
})
const newEmptyName = ref('')
const emptyOpen = ref(false)
const catDraft = ref('')
/** 侧栏「标签」页的新建输入框（标签，不是 MOD 组） */
const sidebarTagDraft = ref('')
/** 侧栏「MOD组」页的新建输入框 */
const sidebarGroupDraft = ref('')
/** 左侧栏管理页签：分类 / 标签 / MOD组（与列表三列一一对应） */
const sideTab = ref<'cat' | 'tags' | 'groups'>('cat')
/** 分类行内重命名（双击或点 ✎） */
const renamingCat = ref('')
const renameDraft = ref('')
/** 列表分割线弹窗（新增/改名） */
const dividerOpen = ref(false)
const dividerEdit = ref<ModRow | null>(null)
const dividerTitle = ref('')
const dividerAfter = ref<string | null>(null)
const dividerSaving = ref(false)
/** 新建分割线时选择的一级分割线（空 = 一级；非空 = 在它下面建二级） */
const dividerParent = ref('')
/** 分割线/分类折叠状态：按游戏存 localStorage（分类 id 列表） */
const collapsedCats = ref<string[]>([])
function collapseKey(): string {
  return `ck.mods.collapsedCats.${store.settings?.gameId ?? ''}`
}
function loadCollapsed() {
  try {
    const raw = localStorage.getItem(collapseKey())
    const arr = raw ? JSON.parse(raw) : []
    collapsedCats.value = Array.isArray(arr) ? arr.map(String) : []
  } catch {
    collapsedCats.value = []
  }
}
function saveCollapsed() {
  try {
    localStorage.setItem(collapseKey(), JSON.stringify(collapsedCats.value))
  } catch {
    /* 存不了就只在本次会话生效 */
  }
}
function isCollapsed(catId: string | null | undefined): boolean {
  return !!catId && collapsedCats.value.includes(catId)
}
function toggleCollapse(it: ModRow) {
  const id = it.categoryId
  if (!id) return
  collapsedCats.value = isCollapsed(id)
    ? collapsedCats.value.filter((x) => x !== id)
    : [...collapsedCats.value, id]
  saveCollapsed()
}
/** 成员勾选弹窗：MOD 组 与 标签 共用同一套交互，用 kind 区分（两套数据互不混用） */
const memberOpen = ref(false)
const memberKind = ref<'group' | 'label'>('group')
const memberEdit = ref<{ id: string; name: string; color: number } | null>(null)
const memberName = ref('')
const memberPick = ref<string[]>([])
const memberQ = ref('')
const memberSaving = ref(false)
const memberNoun = computed(() => (memberKind.value === 'group' ? 'MOD 组' : '标签'))
/** N 网依赖拉取弹窗 */
const nxReqOpen = ref(false)
const nxReqLoading = ref(false)
const nxReqError = ref('')
const nxReqData = ref<NexusRequirementsPayload | null>(null)
const nxReqPicked = ref<string[]>([])
const nxReqTarget = ref<ModRow | null>(null)
/** 依赖行里正在执行下载/安装的键（m<modId> 或 f<框架名>） */
const nxReqBusyKey = ref('')

/** 安装流程：先预览再确认 */

/** 待安装队列（支持一次多个包；每个包独立状态，坏的不会拖累好的） */
interface PendItem {
  path: string
  name: string
  status: 'inspecting' | 'ok' | 'error'
  error?: string
  preview?: InstallPreview
  /** 与现有 MOD 同名（装完会出现两条同名记录） */
  dup?: string
  checked: boolean
}
const pending = ref<PendItem[]>([])
const installCat = ref<string | null>(null)
const installingAll = ref(false)
const installingText = ref('')
/** 拖文件进窗口时的整屏提示 */
const dropHover = ref(false)
/** 多选模式：开启后点行 = 勾选，而不是选中看详情 */
const selMode = ref(false)
const picked = ref<string[]>([])
let lastPickIdx = -1
/** 部署中心当前页签：部署 / 库维护 */
const centerTab = ref<'deploy' | 'maint'>('deploy')
/** 顶栏「安装 MOD」下拉菜单 */
const installOpen = ref(false)
/** 批量安装进度与取消（取消 = 当前这个装完就停，已装的保留） */
const installCancel = ref(false)
const installDone = ref(0)
/** 当前正在安装第几个 / 共几个包，以及当前包的解压文件进度（后端 mods.install.progress 事件驱动） */
const installIndex = ref(0)
const installTotal = ref(0)
const installFile = ref<{ done: number; total: number } | null>(null)
/** 多选模式下不在详情里显示单条（避免误以为操作的是它） */

/** 部署历史 / 重复检测 */
const histOpen = ref(false)
const hist = ref<Array<{ id: number; at: number; kind: string; ok: boolean; detail: string; mods: number; enabled: number; rollbackable: boolean }>>([])
const rollingBack = ref(0)
const dupOpen = ref(false)
const dupResult = ref<Awaited<ReturnType<typeof store.findDuplicates>> | null>(null)

function fmtTime(ts: number) {
  const d = new Date(ts)
  const p = (n: number) => String(n).padStart(2, '0')
  return d.getMonth() + 1 + '-' + p(d.getDate()) + ' ' + p(d.getHours()) + ':' + p(d.getMinutes())
}

async function openHistory() {
  try {
    hist.value = (await store.deployHistory()).items
    histOpen.value = true
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function doRollback(id: number) {
  rollingBack.value = id
  try {
    const r = await store.deployRollback(id)
    drift.value = null
    store.flash(
      'info',
      '已回到那次部署 · 恢复 ' + r.applied + ' 个' + (r.missing ? ' · ' + r.missing + ' 个已卸载跳过' : '')
    )
    hist.value = (await store.deployHistory()).items
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    rollingBack.value = 0
  }
}

async function openDuplicates() {
  try {
    dupResult.value = await store.findDuplicates()
    dupOpen.value = true
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 依赖声明 */
const requires = ref<Array<{ name: string; inLibrary: boolean; enabled: boolean }>>([])
const reqOpen = ref(false)
/** 依赖选择：库里勾选的 + 历史遗留的"库里没有"的名字（只可移除，不可新增） */
const reqQ = ref('')
/** 依赖候选项的分类过滤：'' = 全部，'none' = 未分类，其余为分类 id */
const reqCat = ref('')
const reqPicked = ref<string[]>([])
const reqExternal = ref<string[]>([])
/** 下拉面板状态与定位（fixed 定位，避免被弹窗 body 裁掉） */
const reqDropOpen = ref(false)
const reqAnchor = ref<{ left: number; top: number; width: number } | null>(null)
const reqSearchEl = ref<HTMLInputElement | null>(null)

function isReqPicked(name: string): boolean {
  return reqPicked.value.some((p) => p.toLowerCase() === name.toLowerCase())
}

async function toggleReqDrop(e: MouseEvent) {
  if (reqDropOpen.value) {
    reqDropOpen.value = false
    return
  }
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
  reqAnchor.value = { left: r.left, top: r.bottom + 4, width: Math.max(r.width, 280) }
  reqQ.value = ''
  reqCat.value = ''
  reqDropOpen.value = true
  await nextTick()
  reqSearchEl.value?.focus()
}

function closeRequire() {
  reqDropOpen.value = false
  reqOpen.value = false
}
/** 依赖候选：当前库里除自己外的 MOD，按搜索词过滤（名字/作者） */
const reqCandidates = computed(() => {
  const self = selected.value?.id ?? ''
  const kw = reqQ.value.trim().toLowerCase()
  return store.mods
    .filter((m) => m.id !== self)
    // 已选的不再出现在下拉里——下拉是"可添加的"，列表是"已选的"
    .filter((m) => !isReqPicked(m.name))
    .filter((m) => {
      if (!reqCat.value) return true
      if (reqCat.value === 'none') return !m.categoryId
      return m.categoryId === reqCat.value
    })
    .filter(
      (m) =>
        !kw ||
        m.name.toLowerCase().includes(kw) ||
        (m.author ?? '').toLowerCase().includes(kw)
    )
})

/** 已选名字在库里是否启用（用于列表行状态） */
function isEnabledName(name: string): boolean {
  return !!store.mods.find((m) => m.name.toLowerCase() === name.toLowerCase())?.enabled
}
/** 依赖体检 / 更新检查结果 */
const reqIssues = ref<Awaited<ReturnType<typeof store.checkRequires>> | null>(null)
const reqIssueOpen = ref(false)
const updOpen = ref(false)
const updBusy = ref(false)
const updResult = ref<Awaited<ReturnType<typeof store.checkUpdates>> | null>(null)
/** nxm 下载来源：安装时要带进 MOD 记录，更新检查靠它 */
const nexusByPath = new Map<string, { game: string; modId: number; fileId: number }>()

/** 元数据编辑 */
const editOpen = ref(false)
const editForm = ref({ name: '', alias: '', version: '', author: '', sourceUrl: '', notes: '' })
/** 磁盘重扫结果 */
const scanOpen = ref(false)
const scanBusy = ref(false)
const scanResult = ref<{
  orphans: Array<{ dir: string; path: string; files: number; bytes: number }>
  missing: Array<{ id: string; name: string }>
  adopted: number
} | null>(null)
/** 删除孤儿目录确认框 */
const orphanDelOpen = ref(false)
const orphanDelAll = ref(false)
const orphanDelTarget = ref<{ dir: string; path: string; files: number; bytes: number } | null>(
  null
)
const orphanDeleting = ref(false)
/** 虚拟滚动：超过阈值才启用，小库没必要上 */
const rowsEl = ref<HTMLElement | null>(null)
const scrollTop = ref(0)
const viewH = ref(600)
const ROW_H = 54
// 分割线分组后行高不再统一（分组底框/二级标题/折叠），虚拟滚动改为一律渲染；
// 保留 vStart/vEnd 等名字只为模板里的 v-pad 分支不报错（virtualOn 恒 false）。
const virtualOn = computed(() => false)
const vStart = computed(() => 0)
const vEnd = computed(() => displayRows.value.length)

/** 部署进度（后端按 25 个一批推） */
const deployProgress = ref<{ done: number; total: number } | null>(null)
const deployPct = computed(() => {
  const p = deployProgress.value
  if (!p || !p.total) return 0
  return Math.min(100, Math.round((p.done / p.total) * 100))
})
/** 部署状态：部署中 > 最近一次失败 > 漂移 > 待部署改动 > 后端清单比对结果 */
const deployState = computed<{ tone: 'ok' | 'busy' | 'warn' | 'err'; text: string }>(() => {
  if (deploying.value) return { tone: 'busy', text: `部署中 ${deployPct.value}%` }
  if (deployIssue.value) return { tone: 'err', text: deployIssue.value }
  if (drift.value && drift.value.drifted > 0) {
    return { tone: 'warn', text: `有 ${drift.value.drifted} 个文件漂移，需重新部署` }
  }
  const done = store.deployedFiles
  const total = store.deployFiles
  if (store.deployStatus === 'none') return { tone: 'ok', text: '无待部署文件' }
  // 库里有改动还没点「部署」：哪怕文件数刚好一致也算未完成，必须点部署才算全部生效
  if (store.deployPending) {
    if (done === 0) return { tone: 'warn', text: `未部署（待部署 ${total} 个文件）` }
    if (total === 0) return { tone: 'warn', text: `待清除部署（已部署 ${done} 个文件）` }
    return { tone: 'warn', text: `有改动待部署（已部署 ${done}/${total}）` }
  }
  switch (store.deployStatus) {
    case 'deployed':
      return { tone: 'ok', text: `已全部部署 ${done}/${total}` }
    case 'partial':
      return { tone: 'warn', text: `部分部署 ${done}/${total}，需重新部署` }
    case 'undeployed':
      return { tone: 'warn', text: `未部署（待部署 ${total} 个）` }
    default:
      return { tone: 'ok', text: '无待部署文件' }
  }
})
/** 文件清单折叠态：默认只显示"共 N 个文件 · 含冲突 M 个"，点开看明细 */
const treeOpen = ref(false)
/** 冲突面板是否只看某个 MOD 相关的（从列表冲突列点进来） */
const confFocusMod = ref('')
/** 详情里的文件搜索（冲突跳转也会用它定位） */
const treeQ = ref('')
/** 冲突跳转时高亮的那个文件 */
const treeFocus = ref('')
/** 批量操作的"归类/加组"目标 */
const bulkCat = ref<string>('')
const bulkGroup = ref<string>('')
/** N 网下载：nxm 链接统一进入后端下载队列，进度与状态都在「下载列表」里看 */
const nxmOpen = ref(false)
const nxmUrl = ref('')
const nxmError = ref('')
/** N 网/下载当前实际走的网络出口（系统代理 / 环境变量 / 直连） */
const nxmNet = ref<Awaited<ReturnType<typeof store.nexusNetworkInfo>> | null>(null)
async function refreshNexusNetwork() {
  try {
    nxmNet.value = await store.nexusNetworkInfo()
  } catch {
    nxmNet.value = null
  }
}
const nxmBusy = ref(false)
/** 下载中 / 排队中的实时进度（key = 下载记录 id） */
const dlProgress = ref<Record<number, { done: number; total: number | null }>>({})
const dlActiveCount = computed(
  () => store.downloads.filter((d) => d.status === 'queued' || d.status === 'downloading').length
)
/** 移除下载记录的确认框：只删记录还是连文件一起删 */
const dlRemoveTarget = ref<DownloadRow | null>(null)
const dlRemoveBusy = ref(false)
/** 设置里的 N 网 key 草稿 */
const keyDraft = ref('')
/** nxm:// 协议关联自检状态 */
const downloadsOpen = ref(false)
const nxmStatus = ref<NxmHandlerStatus | null>(null)
const nxmRegBusy = ref(false)

/** 当前详情里被别的 MOD 也提供的文件（用来在文件树里打标） */
const conflictedRels = computed(() => {
  const set = new Set<string>()
  for (const c of conflicts.value?.pathLevel.items ?? []) set.add(c.rel)
  return set
})

/** 多选里启用的数量 */
const pickedOn = computed(
  () => store.mods.filter((m) => picked.value.includes(m.id) && m.enabled).length
)

/** 当前详情里被别的 MOD 也提供的文件数（列表冲突列/树头用） */
const conflictInSel = computed(() =>
  tree.value.filter((f) => conflictedRels.value.has(f.rel)).length
)

/** 关系视图：依赖 / 冲突两个页签 + 直观汇总 */
type RelTab = 'deps' | 'conflicts'
const relTab = ref<RelTab>('deps')

/** MOD 组标签配色：给组内 color 序号一个稳定的色相，列表里更容易区分 */
const TAG_HUES = [42, 168, 198, 275, 328, 20]
function tagStyle(t: { color?: number }): Record<string, string> {
  const i = Math.abs(t.color ?? 0) % TAG_HUES.length
  return { '--tg': String(TAG_HUES[i]) }
}

interface DepLink {
  modId: string
  mod: string
  modEnabled: boolean
  require: string
  state: 'ok' | 'missing' | 'disabled'
  targetId?: string
}
/** 全库依赖边：直接来自 mod_list 带回的 requires（名字匹配，大小写不敏感） */
const depLinks = computed<DepLink[]>(() => {
  const mods = store.mods
  const byName = new Map(mods.map((m) => [m.name.toLowerCase(), m]))
  const out: DepLink[] = []
  for (const m of mods) {
    for (const req of m.requires ?? []) {
      const t = byName.get(req.toLowerCase())
      out.push({
        modId: m.id,
        mod: m.name,
        modEnabled: m.enabled,
        require: req,
        state: !t ? 'missing' : t.enabled ? 'ok' : 'disabled',
        targetId: t?.id,
      })
    }
  }
  return out
})
/** 只统计「启用中 MOD」的缺失/被停用依赖，与后端依赖体检口径一致 */
const depIssueLinks = computed(() =>
  depLinks.value.filter((l) => l.modEnabled && l.state !== 'ok')
)
const depIssueCount = computed(() => depIssueLinks.value.length)
/** 依赖关系表：有声明或被人依赖的 MOD，问题行排前面 */
const depRows = computed(() => {
  const rows = store.mods.map((m) => {
    const needs = depLinks.value.filter((l) => l.modId === m.id)
    const usedBy = store.mods.filter((x) =>
      (x.requires ?? []).some((r) => r.toLowerCase() === m.name.toLowerCase())
    )
    const bad = m.enabled ? needs.filter((n) => n.state !== 'ok').length : 0
    return { mod: m, needs, usedBy, bad }
  })
  return rows
    .filter((r) => r.needs.length > 0 || r.usedBy.length > 0)
    .sort(
      (a, b) =>
        b.bad - a.bad ||
        Number(b.mod.enabled) - Number(a.mod.enabled) ||
        a.mod.name.localeCompare(b.mod.name, 'zh-Hans-CN')
    )
})

interface ConfPair {
  winnerId: string
  winner: string
  loserId: string
  loser: string
  count: number
  byRule: boolean
}
/** 覆盖关系：把同路径冲突按「赢家 → 输家」汇总，一眼看出谁压了谁 */
const confPairs = computed<ConfPair[]>(() => {
  const map = new Map<string, ConfPair>()
  for (const c of conflicts.value?.pathLevel.items ?? []) {
    const w = c.chain[0]
    if (!w) continue
    for (const l of c.chain.slice(1)) {
      const key = `${w.modId}>${l.modId}`
      const hit = map.get(key)
      if (hit) {
        hit.count++
        if (c.byRule) hit.byRule = true
      } else {
        map.set(key, {
          winnerId: w.modId,
          winner: w.name,
          loserId: l.modId,
          loser: l.name,
          count: 1,
          byRule: c.byRule,
        })
      }
    }
  }
  return Array.from(map.values()).sort((a, b) => b.count - a.count)
})

/** 冲突面板展示的覆盖对：从某行点进来时只看与它相关的 */
const confShownPairs = computed(() => {
  if (!confFocusMod.value) return confPairs.value
  return confPairs.value.filter(
    (p) => p.winnerId === confFocusMod.value || p.loserId === confFocusMod.value
  )
})

/** 选定一对 MOD（A 胜出 / B 被覆盖）时，两边同路径冲突的文件集合 */
const cmpConflictRels = computed(() => {
  const a = cmpA.value?.id ?? ''
  const b = cmpB.value?.id ?? ''
  const set = new Set<string>()
  if (!a || !b) return set
  for (const c of conflicts.value?.pathLevel.items ?? []) {
    const ia = c.chain.findIndex((m) => m.modId === a)
    if (ia < 0) continue
    const ib = c.chain.findIndex((m) => m.modId === b)
    // A 排在 B 前面 = A 覆盖 B
    if (ib >= 0 && ia < ib) set.add(c.rel)
  }
  return set
})

interface CmpRow {
  rel: string
  hasA: boolean
  hasB: boolean
  conflict: boolean
  sizeA: number
  sizeB: number
}

/** 冲突对比表：左右两列按同一个文件对齐，冲突文件排前面 */
const cmpRows = computed<CmpRow[]>(() => {
  const ma = new Map(cmpFilesA.value.map((f) => [f.rel, f.size]))
  const mb = new Map(cmpFilesB.value.map((f) => [f.rel, f.size]))
  const rels = new Set<string>([...ma.keys(), ...mb.keys()])
  const rows: CmpRow[] = Array.from(rels).map((rel) => ({
    rel,
    hasA: ma.has(rel),
    hasB: mb.has(rel),
    conflict: cmpConflictRels.value.has(rel),
    sizeA: ma.get(rel) ?? 0,
    sizeB: mb.get(rel) ?? 0,
  }))
  rows.sort(
    (x, y) => Number(y.conflict) - Number(x.conflict) || x.rel.localeCompare(y.rel)
  )
  return cmpOnlyConf.value ? rows.filter((r) => r.conflict) : rows
})

/** 打开冲突对比：左 MOD A（胜出） / 右 MOD B（被覆盖） */
async function openConflictCompare(p: ConfPair) {
  const toSide = (id: string, fallback: string) => {
    const hit = store.items.find((m) => m.id === id)
    return hit
      ? { id: hit.id, name: hit.name, alias: hit.alias ?? '' }
      : { id, name: fallback, alias: '' }
  }
  cmpA.value = toSide(p.winnerId, p.winner)
  cmpB.value = toSide(p.loserId, p.loser)
  cmpOnlyConf.value = true
  cmpError.value = ''
  cmpFilesA.value = []
  cmpFilesB.value = []
  cmpLoading.value = true
  cmpOpen.value = true
  try {
    const [fa, fb] = await Promise.all([
      store.fileTree(p.winnerId),
      store.fileTree(p.loserId),
    ])
    cmpFilesA.value = fa
    cmpFilesB.value = fb
  } catch (e) {
    cmpError.value = String((e as { message?: string })?.message ?? e)
  } finally {
    cmpLoading.value = false
  }
}

interface RelMod {
  modId: string
  name: string
  count: number
}
/** 当前选中 MOD 的冲突关系（我覆盖谁 / 被谁覆盖），详情里直接列名字可跳转 */
const selRelations = computed<{ covers: RelMod[]; coveredBy: RelMod[] }>(() => {
  const id = selected.value?.id ?? ''
  const covers = new Map<string, RelMod>()
  const coveredBy = new Map<string, RelMod>()
  if (!id) return { covers: [], coveredBy: [] }
  for (const c of conflicts.value?.pathLevel.items ?? []) {
    const idx = c.chain.findIndex((m) => m.modId === id)
    if (idx < 0) continue
    if (idx === 0) {
      for (const o of c.chain.slice(1)) {
        const hit = covers.get(o.modId)
        if (hit) hit.count++
        else covers.set(o.modId, { modId: o.modId, name: o.name, count: 1 })
      }
    } else {
      const w = c.chain[0]
      const hit = coveredBy.get(w.modId)
      if (hit) hit.count++
      else coveredBy.set(w.modId, { modId: w.modId, name: w.name, count: 1 })
    }
  }
  const byCount = (a: RelMod, b: RelMod) => b.count - a.count
  return {
    covers: Array.from(covers.values()).sort(byCount),
    coveredBy: Array.from(coveredBy.values()).sort(byCount),
  }
})
/** 当前选中 MOD 被哪些 MOD 声明为依赖 */
const selUsedBy = computed(() => {
  const name = selected.value?.name.toLowerCase() ?? ''
  if (!name) return []
  return store.mods.filter((m) => (m.requires ?? []).some((r) => r.toLowerCase() === name))
})

const treeShown = computed(() => {
  const q = treeQ.value.trim().toLowerCase()
  if (!q) return tree.value
  return tree.value.filter((f) => f.rel.toLowerCase().includes(q))
})

const pendingOk = computed(() => pending.value.filter((p) => p.status === 'ok'))
const pendingChecked = computed(() => pendingOk.value.filter((p) => p.checked))
/** 批量安装的真实进度：已安装包数 + 当前包解压文件进度 */
const installPct = computed(() => {
  if (!installingAll.value) return 0
  const total = installTotal.value || pendingChecked.value.length || 1
  const f = installFile.value
  const frac = f && f.total > 0 ? Math.min(1, f.done / f.total) : 0
  return Math.min(100, Math.round(((installIndex.value + frac) / total) * 100))
})
const deploying = ref(false)
/** 最近一次部署的异常（失败 / 取消），用于在状态条上持续可见，直到下次部署成功 */
const deployIssue = ref('')
const drift = ref<DriftResult | null>(null)
const conflicts = ref<Conflicts | null>(null)
const conflictsOpen = ref(false)
/** 冲突对比弹窗：左 MOD A（胜出） / 右 MOD B（被覆盖） */
const cmpOpen = ref(false)
const cmpLoading = ref(false)
const cmpError = ref('')
/** 只看冲突文件（默认开：只列两边同路径冲突的文件） */
const cmpOnlyConf = ref(true)
const cmpA = ref<{ id: string; name: string; alias?: string } | null>(null)
const cmpB = ref<{ id: string; name: string; alias?: string } | null>(null)
const cmpFilesA = ref<Array<{ rel: string; size: number }>>([])
const cmpFilesB = ref<Array<{ rel: string; size: number }>>([])

/** 列表/详情里统一使用的展示名：有别名就用别名，否则原名 */
function shownName(it: { alias?: string; name: string }): string {
  const a = (it?.alias ?? '').trim()
  return a || (it?.name ?? '')
}

/** 冲突对比里两边的显示名 */
function sideLabel(side: { name: string; alias?: string } | null): string {
  if (!side) return ''
  const a = (side.alias ?? '').trim()
  return a || side.name
}
const centerOpen = ref(false)
const loadOrder = ref<LoadOrder | null>(null)
const frameworks = ref<{ game: string; items: FrameworkItem[]; warnings: string[]; notes: string } | null>(
  null
)
/** 前置框架自动下载任务状态（按框架名） */
interface FwTask {
  state: 'idle' | 'queued' | 'downloading' | 'installing' | 'done' | 'error'
  done?: number
  total?: number
  error?: string
}
const fwTasks = ref<Record<string, FwTask>>({})
const fwBusy = ref(false)
const fwActiveName = ref('')
const missingFrameworks = computed(() => (frameworks.value?.items ?? []).filter((f) => !f.present))
const downloadableFrameworks = computed(() => missingFrameworks.value.filter((f) => f.canDownload))
const fwErrors = computed(() =>
  Object.entries(fwTasks.value)
    .filter(([, t]) => t.state === 'error')
    .map(([n, t]) => `${n}：${t.error || '下载失败'}`)
)
function fwTask(name: string): FwTask {
  return fwTasks.value[name] ?? { state: 'idle' }
}
function fwPct(t: FwTask): number {
  if (!t.total || t.total <= 0) return 0
  return Math.min(100, Math.round(((t.done ?? 0) / t.total) * 100))
}
const profiles = ref<ProfileRow[]>([])
const profDraft = ref('')
const tree = ref<Array<{ rel: string; size: number }>>([])
const busy = ref('')
const q = ref('')
/** 正在拖动的行 id（按 id 而不是下标：排序视图切换 / 滚动刷新都不会错位） */
const dragId = ref<string | null>(null)
const dragging = ref(false)
const confirmUninstallOpen = ref(false)
/** MOD 组筛选（多选；对应 store.tags / mods_tag；空数组 = 全部） */
const tagFilters = ref<string[]>([])
/** 标签筛选（多选；对应 store.labels / mods_label，与 MOD 组完全独立） */
const labelFilters = ref<string[]>([])
/**
 * 排序只是看的方式，不改任何数据：
 * - 'order' = 手动顺序（列表顺序，可拖拽/上移下移，只在内存库里作为展示顺序）
 * - 名称 / 安装时间 = 临时视图排序
 * 冲突谁覆盖谁由「覆盖规则」控制，与这里的顺序无关。
 */
type SortMode = 'order' | 'name' | 'name-desc' | 'time-desc' | 'time-asc'
const SORT_KEY = 'ck.mods.sortMode'
const savedSort = localStorage.getItem(SORT_KEY)
const sortMode = ref<SortMode>(
  savedSort && savedSort !== 'priority' && savedSort !== '' ? (savedSort as SortMode) : 'order'
)
const sortingByLoadOrder = computed(() => sortMode.value === 'order')

function setSortMode(mode: SortMode) {
  sortMode.value = mode
  localStorage.setItem(SORT_KEY, mode)
}

/** 右键菜单：位置 + 作用对象（mod 为 null 表示空白处右键） */
const ctx = ref<{ x: number; y: number; mod: ModRow | null } | null>(null)
/** 覆盖设置对话框 */
const ovOpen = ref(false)
const ovMod = ref<ModRow | null>(null)
const ovRows = ref<OverrideRow[]>([])
const ovPicked = ref<string[]>([])
const ovSaving = ref(false)
/** 覆盖选项：只看有同路径冲突的 MOD */
const ovOnlyConflicts = ref(false)
const ovConflictCount = computed(() => ovRows.value.filter((r) => r.sharedFiles > 0).length)
const ovShown = computed(() => {
  if (!ovOnlyConflicts.value) return ovRows.value
  // 已勾选的规则即使暂时没有同路径冲突也保留，避免保存时被「看不见」地清掉
  return ovRows.value.filter(
    (r) => r.sharedFiles > 0 || ovPicked.value.includes(r.id) || r.coversMe
  )
})

const selected = computed<ModRow | null>(
  () => store.items.find((it) => it.id === selectedId.value) ?? null
)

/** 模板里在箭头函数内部读 selected 会丢空值收窄，先算好 */
const selectedFileCount = computed(() => selected.value?.fileCount ?? 0)

const filtered = computed(() => {
  const kw = q.value.trim().toLowerCase()
  const onlyMods = (items: ModRow[]) => items.filter((it) => it.kind === 'mod')
  // 分割线只在「手动顺序 + 无筛选/搜索」时显示，避免干扰过滤结果
  const hideDividers =
    sortMode.value !== 'order' ||
    activeCats.value.length > 0 ||
    tagFilters.value.length > 0 ||
    labelFilters.value.length > 0 ||
    !!kw
  let list = store.items
  if (activeCats.value.length) {
    // 选了一级分类时连带它下面的二级分类；选「未分类」匹配没有分类的 MOD
    const want = new Set<string>()
    for (const id of activeCats.value) {
      want.add(id)
      for (const c of store.categories) {
        if (c.parentId === id) want.add(c.id)
      }
    }
    list = list.filter(
      (it) =>
        it.kind === 'mod' &&
        (it.categoryId ? want.has(it.categoryId) : activeCats.value.includes(''))
    )
  }
  if (tagFilters.value.length) {
    const sel = new Set(tagFilters.value)
    list = list.filter((it) => it.kind === 'mod' && it.tags.some((t) => sel.has(t.id)))
  }
  if (labelFilters.value.length) {
    const sel = new Set(labelFilters.value)
    list = list.filter((it) => it.kind === 'mod' && it.labels.some((l) => sel.has(l.id)))
  }
  if (kw) {
    list = list.filter(
      (it) =>
        it.kind === 'mod' &&
        (it.name.toLowerCase().includes(kw) ||
          (it.alias ?? '').toLowerCase().includes(kw) ||
          it.author.toLowerCase().includes(kw) ||
          it.notes.toLowerCase().includes(kw))
    )
  }
  if (hideDividers) list = onlyMods(list)
  // 视图排序：只影响"看到什么顺序"；默认直接用后端按 sortOrder 排好的列表
  const byName = (a: ModRow, b: ModRow) =>
    shownName(a).localeCompare(shownName(b), 'zh-Hans-CN')
  const byTime = (a: ModRow, b: ModRow) => a.createdAt - b.createdAt
  switch (sortMode.value) {
    case 'name':
      return [...list].sort(byName)
    case 'name-desc':
      return [...list].sort((a, b) => byName(b, a))
    case 'time-desc':
      return [...list].sort((a, b) => byTime(b, a))
    case 'time-asc':
      return [...list].sort(byTime)
    default:
      return list
  }
})

/**
 * 分割线 = 分类（统一模型）：
 * - 每条分割线绑定一个分类（二级分割线绑定二级分类），分割线下的 MOD 归该分类（后端按顺序同步）；
 * - 分组视图下每段用分类颜色的底框框住 MOD；分割线可折叠（隐藏本段直到下一条同级/上级分割线）。
 */
type ModRowView = ModRow & {
  /** 在 filtered 里的原始下标（拖拽落点用） */
  _idx: number
  /** 分割线/组头额外信息 */
  _divider?: boolean
  _level?: 1 | 2
  _color?: number
  _collapsed?: boolean
  _sec?: { level: 1 | 2; color: number; first: boolean; last: boolean }
}

const catMap = computed(() => new Map(store.categories.map((c) => [c.id, c])))
const topCategories = computed(() => store.categories.filter((c) => !c.parentId))
function childrenOf(parentId: string): typeof store.categories {
  return store.categories.filter((c) => c.parentId === parentId)
}
/** 侧栏分类树：一级分类 + 其下挂的二级分类（无父级/父级丢失的当一级处理） */
const sideTree = computed(() => {
  const tops = store.categories.filter((c) => !c.parentId || !catMap.value.has(c.parentId))
  return tops.map((c) => ({ c, children: childrenOf(c.id) }))
})
function catLabel(catId: string | null | undefined): string {
  if (!catId) return '未分类'
  const c = catMap.value.get(catId)
  if (!c) return '未分类'
  if (c.fullName) return c.fullName
  if (c.parentId) {
    const p = catMap.value.get(c.parentId)
    return p ? `${p.name}>${c.name}` : c.name
  }
  return c.name
}
/** 分类配色：给「底框」一个稳定的色相（与分类 color 序号对应） */
const SEC_HUES = [42, 168, 198, 275, 328, 20, 110, 232]
function secStyle(color?: number): Record<string, string> {
  const i = Math.abs(color ?? 0) % SEC_HUES.length
  return { '--sec-h': String(SEC_HUES[i]) }
}

/** 分组视图：手动顺序 + 无筛选时才显示分割线与底框 */
const grouped = computed(
  () =>
    sortMode.value === 'order' &&
    activeCats.value.length === 0 &&
    tagFilters.value.length === 0 &&
    labelFilters.value.length === 0 &&
    !q.value.trim()
)
const displayRows = computed<ModRowView[]>(() => {
  const list = filtered.value
  if (!grouped.value) return list.map((it, i) => ({ ...it, _idx: i }))
  const out: ModRowView[] = []
  let topId: string | null = null
  let topCollapsed = false
  let subId: string | null = null
  let subCollapsed = false
  for (let i = 0; i < list.length; i++) {
    const it = list[i]
    if (it.kind === 'divider') {
      const cid = it.categoryId
      const info = cid ? catMap.value.get(cid) : undefined
      const level: 1 | 2 = info?.parentId ? 2 : 1
      if (level === 1) {
        topId = cid ?? null
        topCollapsed = isCollapsed(topId)
        subId = null
        subCollapsed = false
        out.push({
          ...it,
          _idx: i,
          _divider: true,
          _level: 1,
          _color: info?.color ?? 0,
          _collapsed: topCollapsed,
        })
      } else {
        if (topCollapsed) continue // 一级折叠：二级分割线也一起收起
        subId = cid ?? null
        subCollapsed = isCollapsed(subId)
        out.push({
          ...it,
          _idx: i,
          _divider: true,
          _level: 2,
          _color: info?.color ?? 0,
          _collapsed: subCollapsed,
        })
      }
      continue
    }
    // MOD 行：被折叠的段落隐藏
    if (topCollapsed) continue
    if (subId && subCollapsed) continue
    const secCat = subId ?? topId
    if (!secCat) {
      out.push({ ...it, _idx: i })
      continue
    }
    const info = catMap.value.get(secCat)
    out.push({
      ...it,
      _idx: i,
      _level: subId ? 2 : 1,
      _color: info?.color ?? 0,
    })
  }
  // 标记每段底框的首/尾行
  for (let i = 0; i < out.length; i++) {
    const r = out[i]
    if (r._divider || r._level === undefined) continue
    const prev = out[i - 1]
    const next = out[i + 1]
    const same = (x?: ModRowView) =>
      !!x && !x._divider && x._level === r._level && x.categoryId === r.categoryId
    r._sec = {
      level: r._level,
      color: r._color ?? 0,
      first: !same(prev),
      last: !same(next),
    }
  }
  return out
})
const shownRows = computed(() => displayRows.value)

/** —— N 网真实缩略图：只懒加载当前可见行；命中磁盘缓存不耗 API 配额 —— */
const thumbTried = ref<Record<string, boolean>>({})
const thumbPending = new Set<string>()
let thumbRun = false

const thumbTargets = computed(() => {
  const list = filtered.value.filter((x) => x.kind === 'mod')
  if (!list.length) return [] as string[]
  if (virtualOn.value) return list.slice(vStart.value, vEnd.value).map((x) => x.id)
  const start = Math.max(0, Math.floor(scrollTop.value / ROW_H) - 1)
  const end = Math.min(
    list.length,
    Math.ceil((scrollTop.value + Math.max(viewH.value, 320)) / ROW_H) + 2
  )
  return list.slice(start, end).map((x) => x.id)
})

/** 已拿到的真实缩略图（data URL）；空串表示继续用程序化封面 */
function thumbOf(id: string): string {
  return store.thumbs[id] ?? ''
}

async function ensureThumbs(ids: string[], refresh = false) {
  const want = ids.filter((id) => (refresh || !store.thumbs[id]) && (refresh || !thumbTried.value[id]))
  if (!want.length) return
  for (const id of want) {
    if (!refresh) thumbTried.value[id] = true
    thumbPending.add(id)
  }
  if (thumbRun) return
  thumbRun = true
  try {
    while (thumbPending.size) {
      const batch = Array.from(thumbPending).slice(0, 8)
      for (const id of batch) thumbPending.delete(id)
      try {
        await store.thumbsFor(batch, refresh)
      } catch {
        /* 无 key / 网络失败：保留程序化封面，不打断页面 */
      }
    }
  } finally {
    thumbRun = false
  }
}

watch(thumbTargets, (ids) => void ensureThumbs(ids), { immediate: true })
watch(selectedId, (id) => {
  if (id) void ensureThumbs([id])
})

onMounted(async () => {
  await store.load()
  loadCollapsed()
  void store.loadDownloads().catch(() => {})
  // 旧 MOD 补版本号：库里已有 N 网来源但缺 version 的，按 N 网元数据回填（像 GitHub 前置一样显示 vX.Y.Z）
  if (store.nexus.hasKey && !versionFillTried) {
    versionFillTried = true
    void store
      .fillVersions()
      .then((r) => {
        if (r.updated > 0) void store.refreshModsLight()
      })
      .catch(() => {})
  }
  // 路由里带着游戏（/mods/games/<id>）：以它为准，直接进那款
  const gid = String(route.params.gameId ?? '')
  if (gid && gid !== store.settings?.gameId && store.games.some((g) => g.id === gid)) {
    await store.setGame(gid)
  }
  if (store.mods.length) selectedId.value = store.mods[0].id
  syncForm()
  if (selectedId.value) void loadTree(selectedId.value)
  void setupDrop()
  // 深链带来的 nxm 链接：页面就绪（游戏已切好）后自动下载
  void consumeDeepLink()
  if (rowsEl.value) viewH.value = rowsEl.value.clientHeight
  window.addEventListener('resize', () => {
    if (rowsEl.value) viewH.value = rowsEl.value.clientHeight
  })

})

// 已在 MOD 页时又来一条深链（App 会把 nxm 挂到 query 上）：同样自动下载
watch(
  () => route.query.nxm,
  (v) => {
    if (v) void consumeDeepLink()
  }
)

// 冲突数据懒加载：列表内容真的变了才拉（防抖），不再一进页面就查全库
watch(
  () =>
    store.items
      .map((m) => `${m.id}:${m.kind}:${m.sortOrder}:${m.overwrites}:${m.overwrittenBy}:${m.enabled}`)
      .join(','),
  (sig) => {
    if (sig) scheduleConflictsRefresh()
  }
)

watch(selectedId, (id) => {
  if (!id) {
    requires.value = []
    return
  }
  void loadTree(id)
  if (!conflicts.value) scheduleConflictsRefresh()
  void store
    .requireList(id)
    .then((r) => (requires.value = r))
    .catch(() => (requires.value = []))
})

const currentGameNotes = computed(() => {
  const g = store.games.find((x) => x.id === store.settings?.gameId)
  return g?.notes ?? ''
})

/** 切游戏：立刻保存并重新拉这一款的数据，再把表单同步成它的目录 */
async function switchGame(e: Event) {
  const id = (e.target as HTMLSelectElement).value
  try {
    await store.setGame(id)
    await router.replace(`/mods/games/${id}`)
    loadCollapsed()
    syncForm()
    selectedId.value = store.mods[0]?.id ?? ''
    tree.value = []
    loadOrder.value = null
    frameworks.value = null
    drift.value = null
    store.flash('info', `已切换到 ${store.settings?.gameName}`)
  } catch (err) {
    store.flash('error', String(err))
  }
}

function syncForm() {
  const s = store.settings
  form.value = {
    gameDir: s?.gameDir ?? '',
    modsDir: s?.modsDir ?? '',
    installKind: s?.installKind ?? 'hardlink',
    downloadConcurrency: s?.downloadConcurrency ?? 5,
  }
}

function openSettings() {
  syncForm()
  settingsOpen.value = true
  void refreshNxmStatus()
  void refreshNexusNetwork()
}

async function refreshNxmStatus() {
  try {
    nxmStatus.value = await deepLinkStatus()
  } catch {
    nxmStatus.value = null
  }
}

async function registerNxmHandler() {
  nxmRegBusy.value = true
  try {
    const r = await deepLinkRegister()
    nxmStatus.value = r
    if (r.error) {
      store.flash('error', r.error)
    } else if (r.matches || r.ok) {
      store.flash('info', 'nxm:// 已重新注册到当前 ConsoleKit，重启浏览器后生效')
    } else {
      store.flash('error', r.advice || 'nxm:// 注册未完成')
    }
  } catch (e) {
    store.flash('error', `注册 nxm:// 失败：${String(e)}`)
  } finally {
    nxmRegBusy.value = false
  }
}

async function saveSettings() {
  try {
    await store.saveSettings({ ...form.value })
    settingsOpen.value = false
    store.flash('info', '设置已保存')
  } catch (e) {
    store.flash('error', String(e))
  }
}

function openEmptyDialog() {
  closeCtx()
  newEmptyName.value = ''
  emptyOpen.value = true
}

async function createEmpty() {
  const name = newEmptyName.value.trim()
  if (!name) return
  try {
    const r = await store.createEmpty(
      name,
      activeCats.value.length === 1 && activeCats.value[0] !== '' ? activeCats.value[0] : null
    )
    newEmptyName.value = ''
    emptyOpen.value = false
    selectedId.value = r.id
    store.flash('info', '已创建空 MOD（0 文件，用于占位）')
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** —— 分割线弹窗 —— */
function openDividerDialog(after?: ModRow | null, parentId = '') {
  closeCtx()
  dividerEdit.value = null
  dividerTitle.value = ''
  dividerAfter.value = after?.id ?? null
  dividerParent.value = parentId
  dividerOpen.value = true
}

/** 从侧栏某个一级分类上直接建二级分割线 */
function openSubDivider(catId: string) {
  openDividerDialog(null, catId)
}

function openDividerRename(it: ModRow) {
  closeCtx()
  dividerEdit.value = it
  // 二级分割线行里存的是「一级>二级」显示名，改名时只编辑分类本名，父级部分由后端自动拼回
  const raw = it.categoryId ? catMap.value.get(it.categoryId)?.name : ''
  dividerTitle.value = raw || it.name
  dividerAfter.value = null
  dividerParent.value = ''
  dividerOpen.value = true
}

async function saveDivider() {
  const title = dividerTitle.value.trim()
  if (!title) {
    store.flash('error', '分割线标题不能为空')
    return
  }
  dividerSaving.value = true
  try {
    if (dividerEdit.value) {
      await store.updateMod(dividerEdit.value.id, { name: title })
    } else {
      await store.addDivider(title, dividerAfter.value, dividerParent.value || null)
    }
    dividerOpen.value = false
    store.flash('info', dividerEdit.value ? '已重命名分割线' : `已添加分割线「${title}」`)
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    dividerSaving.value = false
  }
}

async function removeDivider(it: ModRow) {
  closeCtx()
  try {
    await store.remove(it.id)
    // 被删分类（含它的二级）如果还在筛选里，移出
    if (activeCats.value.length) {
      activeCats.value = activeCats.value.filter(
        (x) => x === '' || store.categories.some((c) => c.id === x)
      )
    }
    store.flash('info', `已删除分割线「${it.name}」`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** —— MOD 组 / 标签 管理弹窗：勾选一批 MOD 加入/移出 —— */
function openMemberDialog(kind: 'group' | 'label', item: { id: string; name: string; color: number } | null) {
  memberKind.value = kind
  memberEdit.value = item
  memberName.value = item?.name ?? ''
  memberQ.value = ''
  memberPick.value = item
    ? store.mods
        .filter((m) =>
          kind === 'group'
            ? m.tags.some((t) => t.id === item.id)
            : m.labels.some((l) => l.id === item.id)
        )
        .map((m) => m.id)
    : []
  memberOpen.value = true
}

const memberCandidates = computed(() => {
  const kw = memberQ.value.trim().toLowerCase()
  if (!kw) return store.mods
  return store.mods.filter(
    (m) =>
      m.name.toLowerCase().includes(kw) ||
      (m.author ?? '').toLowerCase().includes(kw) ||
      (m.notes ?? '').toLowerCase().includes(kw)
  )
})

function toggleMemberPick(id: string) {
  memberPick.value = memberPick.value.includes(id)
    ? memberPick.value.filter((x) => x !== id)
    : [...memberPick.value, id]
}

function memberPickAll() {
  memberPick.value = memberCandidates.value.map((m) => m.id)
}

async function saveMemberDialog() {
  const name = memberName.value.trim()
  if (!name) {
    store.flash('error', `${memberNoun.value}名不能为空`)
    return
  }
  memberSaving.value = true
  try {
    let id = memberEdit.value?.id ?? ''
    if (memberKind.value === 'group') {
      if (!id) {
        const r = await store.saveTag({ name })
        id = r.id
      } else if (memberEdit.value && memberEdit.value.name !== name) {
        await store.saveTag({ id, name })
      }
      const r = await store.setGroupMembers(id, memberPick.value)
      memberOpen.value = false
      store.flash('info', `MOD 组「${name}」已更新 · ${r.count} 个 MOD`)
    } else {
      if (!id) {
        const r = await store.saveLabel({ name })
        id = r.id
      } else if (memberEdit.value && memberEdit.value.name !== name) {
        await store.saveLabel({ id, name })
      }
      const r = await store.setLabelMembers(id, memberPick.value)
      memberOpen.value = false
      store.flash('info', `标签「${name}」已更新 · ${r.count} 个 MOD`)
    }
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    memberSaving.value = false
  }
}

async function deleteMemberDialog() {
  const it = memberEdit.value
  if (!it) return
  try {
    if (memberKind.value === 'group') {
      await store.removeTag(it.id)
      if (tagFilters.value.includes(it.id)) tagFilters.value = tagFilters.value.filter((x) => x !== it.id)
      store.flash('info', `已删除 MOD 组「${it.name}」`)
    } else {
      await store.removeLabel(it.id)
      if (labelFilters.value.includes(it.id)) labelFilters.value = labelFilters.value.filter((x) => x !== it.id)
      store.flash('info', `已删除标签「${it.name}」`)
    }
    memberOpen.value = false
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function createCategory() {
  const name = catDraft.value.trim()
  if (!name) return
  try {
    await store.saveCategory({ name })
    catDraft.value = ''
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function removeCategory(id: string) {
  try {
    const r = await store.removeCategory(id)
    // 被删分类（及其二级）如果正被筛选，一并移出
    activeCats.value = activeCats.value.filter(
      (x) => x !== id && catMap.value.get(x)?.parentId !== id
    )
    store.flash('info', `分类已删除，${r.movedToUncategorized} 个 MOD 移到未分类`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 分类行内重命名：双击分类或点 ✎，回车/失焦保存，Esc 取消 */
async function startRenameCategory(c: { id: string; name: string }) {
  renamingCat.value = c.id
  renameDraft.value = c.name
  await nextTick()
  const el = document.querySelector<HTMLInputElement>('.cat-rename')
  el?.focus()
  el?.select()
}

function cancelRenameCategory() {
  renamingCat.value = ''
  renameDraft.value = ''
}

async function commitRenameCategory(c: { id: string; name: string }) {
  if (renamingCat.value !== c.id) return
  const name = renameDraft.value.trim()
  // 先退出编辑态，避免回车后失焦又提交一次
  renamingCat.value = ''
  renameDraft.value = ''
  if (!name || name === c.name) return
  try {
    await store.saveCategory({ id: c.id, name })
    store.flash('info', `分类已重命名为「${name}」`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/**
 * 拖拽排序：整行都能拖（不用非得抓那个小把手），按下后移动超过 4px 才算开始，
 * 这样"点一下选中"不会被误判成拖动。
 *
 * 视图不是「手动顺序」时，拖动意图很明确（就是想整理列表），所以直接切到手动顺序再继续拖。
 * 落点统一用行 id 记录（不用下标）：视图切换、列表刷新都不会把落点对错行；
 * 拖回自己身上 = 不改顺序（之前会误算成"放到最后"）。
 */
const dragArm = ref<{ id: string; y: number; started: boolean } | null>(null)
/** 落点：在目标 id 行上方还是下方 */
const dropTarget = ref<{ id: string; after: boolean } | null>(null)
let dragRaf = 0
let dragPoint = { x: 0, y: 0 }
/** 拖动结束后短暂抑制 click，避免松手时误选中别的行 */
let suppressClickUntil = 0

function onRowPointerDown(e: PointerEvent, it: ModRow | ModRowView) {
  if (e.button !== 0) return
  const t = e.target as HTMLElement
  // 开关、按钮、输入框上的操作不能被拖动劫持
  if (t.closest('button, input, select, textarea, .switch')) return
  if (filtered.value.length < 2) return
  dragArm.value = { id: it.id, y: e.clientY, started: false }
  window.addEventListener('pointermove', onRowPointerMove)
  window.addEventListener('pointerup', onRowPointerUp, { once: true })
  window.addEventListener('pointercancel', onRowPointerUp, { once: true })
}

function onRowPointerMove(e: PointerEvent) {
  const arm = dragArm.value
  if (!arm) return
  if (!arm.started) {
    if (Math.abs(e.clientY - arm.y) < 4) return
    arm.started = true
    dragging.value = true
    dragId.value = arm.id
    // 其它视图下拖动 = 明确要整理列表：自动切回手动顺序
    if (!sortingByLoadOrder.value) {
      setSortMode('order')
      store.flash('info', '已切到「手动顺序」，继续拖动即可调整列表顺序')
    }
  }
  dragPoint = { x: e.clientX, y: e.clientY }
  // 每帧最多算一次落点：避免 pointermove 高频触发整表重渲染造成卡顿
  if (!dragRaf) dragRaf = requestAnimationFrame(updateDropTarget)
}

function updateDropTarget() {
  dragRaf = 0
  const arm = dragArm.value
  if (!arm?.started || !dragging.value) return
  const { x, y } = dragPoint
  // 用命中的行元素取 id（虚拟滚动/过滤后 DOM 顺序不等于列表顺序）
  const el = (document.elementFromPoint(x, y) as HTMLElement | null)?.closest(
    '.row'
  ) as HTMLElement | null
  const overId = el?.dataset.id ?? ''
  if (!overId || overId === arm.id) {
    // 拖回自己身上：不显示插入线，松手也是 no-op
    if (dropTarget.value) dropTarget.value = null
  } else {
    const b = el!.getBoundingClientRect()
    const after = y > b.top + b.height / 2
    const cur = dropTarget.value
    if (!cur || cur.id !== overId || cur.after !== after) {
      dropTarget.value = { id: overId, after }
    }
  }
  // 拖到列表上下边缘时自动滚动
  const sc = rowsEl.value
  if (sc) {
    const sb = sc.getBoundingClientRect()
    if (y < sb.top + 34) sc.scrollTop -= 16
    else if (y > sb.bottom - 34) sc.scrollTop += 16
  }
}

function resetDrag() {
  window.removeEventListener('pointermove', onRowPointerMove)
  window.removeEventListener('pointerup', onRowPointerUp)
  window.removeEventListener('pointercancel', onRowPointerUp)
  if (dragRaf) {
    cancelAnimationFrame(dragRaf)
    dragRaf = 0
  }
  dragArm.value = null
  dropTarget.value = null
  dragging.value = false
  dragId.value = null
}

function onRowPointerUp() {
  const arm = dragArm.value
  const armId = arm?.id ?? ''
  if (arm?.started) suppressClickUntil = Date.now() + 300
  const drop = dropTarget.value
  const wasDragging = !!arm?.started
  resetDrag()
  if (!wasDragging || !armId || !drop) return
  const list = filtered.value
  const moving = list.find((x) => x.id === armId)
  const overRow = list.find((x) => x.id === drop.id)
  if (!moving || !overRow || overRow.id === moving.id) return
  // 目标位置 = 在「去掉自己后的列表」里，落到目标行之前或之后
  const rest = list.filter((x) => x.id !== moving.id).map((x) => x.id)
  const overPos = rest.indexOf(overRow.id)
  if (overPos < 0) return
  const pos = drop.after ? overPos + 1 : overPos
  const beforeId = rest[pos] ?? null
  void store.moveMod(moving.id, beforeId).catch((e) => store.flash('error', String(e)))
}

/**
 * 组的"开关"是按成员状态**推算**出来的：全开 / 全关 / 部分。
 * 点一下：全开就全关，否则全开（部分状态视为"补齐到全开"）。
 */
function groupState(t: { count: number; enabledCount: number }): 'on' | 'off' | 'mixed' {
  if (t.count === 0) return 'off'
  if (t.enabledCount === 0) return 'off'
  if (t.enabledCount === t.count) return 'on'
  return 'mixed'
}

async function switchGroup(t: { id: string; name: string; count: number; enabledCount: number }) {
  const turnOn = groupState(t) !== 'on'
  try {
    const r = await store.groupSetEnabled(t.id, turnOn)
    store.flash(
      'info',
      `MOD组「${t.name}」已${turnOn ? '全部启用' : '全部停用'}（${r.affected} 个 MOD）· 待部署，点「部署」生效`
    )
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 右键：打开菜单（位置夹到视口内，避免超出屏幕） */
function openCtx(e: MouseEvent, it: ModRow) {
  if (it.kind === 'mod') selectedId.value = it.id
  ctx.value = {
    x: Math.min(e.clientX, window.innerWidth - 210),
    y: Math.min(e.clientY, window.innerHeight - 280),
    mod: it,
  }
}

/** 列表空白处右键：新建空 MOD / 添加分割线 */
function openBgCtx(e: MouseEvent) {
  ctx.value = {
    x: Math.min(e.clientX, window.innerWidth - 210),
    y: Math.min(e.clientY, window.innerHeight - 160),
    mod: null,
  }
}

function closeCtx() {
  ctx.value = null
}

/** 右键菜单动作（模板里不用直接访问可空的 ctx.mod，避免类型收窄问题） */
function ctxToggleEnable() {
  const m = ctx.value?.mod
  closeCtx()
  if (m && m.kind === 'mod') void toggle(m)
}
function ctxOpenOverride() {
  const m = ctx.value?.mod
  if (m && m.kind === 'mod') void openOverride(m)
}
function ctxOpenNexusReq() {
  const m = ctx.value?.mod
  if (m && m.kind === 'mod') void openNexusReq(m)
}
function ctxOpenModDir() {
  const m = ctx.value?.mod
  closeCtx()
  if (m && m.kind === 'mod') void openModDir(m)
}
function ctxAskUninstall() {
  const m = ctx.value?.mod
  closeCtx()
  if (m && m.kind === 'mod') {
    selectedId.value = m.id
    askUninstall()
  }
}
function ctxRenameDivider() {
  const m = ctx.value?.mod
  if (m && m.kind === 'divider') openDividerRename(m)
}
function ctxDeleteDivider() {
  const m = ctx.value?.mod
  if (m && m.kind === 'divider') void removeDivider(m)
}
function ctxAddDivider() {
  const m = ctx.value?.mod
  openDividerDialog(m && m.kind === 'mod' ? m : null)
}

/** 有没有 N 网来源（用于显示「从 N 网获取依赖」） */
function hasNexusSource(it: ModRow | null): boolean {
  if (!it) return false
  return !!it.nexusSource || /nexusmods\.com\//i.test(it.sourceUrl ?? '')
}

/** N 网 MOD 下载页地址（有解析出的 game + modId 就用它，否则从来源链接兜底解析） */
function nexusModPageOf(it: ModRow | null): string {
  if (!it) return ''
  const g = (it.nexusGame ?? '').trim()
  const id = Number(it.nexusModId ?? 0)
  if (g && id > 0) return `https://www.nexusmods.com/${g}/mods/${id}?tab=files`
  const m = /nexusmods\.com\/(?:games\/)?([^/?#]+)\/mods\/(\d+)/i.exec(it.sourceUrl ?? '')
  if (m) return `https://www.nexusmods.com/${m[1]}/mods/${m[2]}?tab=files`
  return ''
}

/** 右键菜单：在浏览器打开 N 网 MOD 下载页 */
function ctxOpenNexusPage() {
  const m = ctx.value?.mod
  const url = nexusModPageOf(m ?? null)
  closeCtx()
  if (url) openUrl(url)
}

/** —— 从 N 网拉取依赖列表 —— */
async function openNexusReq(it?: ModRow | null) {
  const target = it ?? selected.value
  if (!target) return
  closeCtx()
  nxReqTarget.value = target
  nxReqData.value = null
  nxReqError.value = ''
  nxReqPicked.value = []
  nxReqOpen.value = true
  nxReqLoading.value = true
  try {
    const r = await store.nexusRequirements(target.id)
    nxReqData.value = r
    nxReqPicked.value = r.items.map((x) => x.name)
  } catch (e) {
    nxReqError.value = String(e)
      .replace(/^.*?mods__nexus_requirements failed:\s*/, '')
      .replace(/^module error:\s*/, '')
  } finally {
    nxReqLoading.value = false
  }
}

function toggleNxReqPick(name: string) {
  nxReqPicked.value = nxReqPicked.value.includes(name)
    ? nxReqPicked.value.filter((x) => x !== name)
    : [...nxReqPicked.value, name]
}

async function saveNexusReq() {
  const target = nxReqTarget.value
  if (!target || !nxReqData.value) return
  let base: string[] = []
  if (selected.value?.id === target.id && requires.value.length) {
    base = requires.value.map((r) => r.name)
  } else {
    try {
      base = (await store.requireList(target.id)).map((r) => r.name)
    } catch {
      base = []
    }
  }
  const merged = [...base]
  for (const name of nxReqPicked.value) {
    if (!merged.some((x) => x.toLowerCase() === name.toLowerCase())) merged.push(name)
  }
  try {
    const r = await store.requireSet(target.id, merged)
    if (selected.value?.id === target.id) requires.value = await store.requireList(target.id)
    nxReqOpen.value = false
    store.flash('info', `已写入 ${r.count} 个依赖（勾选 ${nxReqPicked.value.length} 个）`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 依赖项在下载列表里的最新记录（按当前游戏 + N 网 modId 匹配） */
function depDownloadRow(it: NexusRequirementRow): DownloadRow | null {
  if (it.modId == null || !nxReqData.value) return null
  const game = nxReqData.value.game
  return (
    store.downloads.find(
      (d) => String(d.game).toLowerCase() === game.toLowerCase() && d.modId === it.modId
    ) ?? null
  )
}

function depDlText(it: NexusRequirementRow): string {
  const d = depDownloadRow(it)
  if (!d) return ''
  if (d.status === 'queued') return '排队中'
  if (d.status === 'downloading') return '下载中'
  if (d.status === 'done') return '已下载'
  return '下载失败'
}

/** 刷新 N 网依赖列表但不重置勾选（下载/安装完依赖后标出「已在库」） */
async function refreshNexusReqQuiet() {
  const t = nxReqTarget.value
  if (!t) return
  try {
    nxReqData.value = await store.nexusRequirements(t.id)
  } catch {
    /* 静默：保留旧列表即可 */
  }
}

/** 依赖行：把 N 网依赖直接加入下载队列 */
async function queueNexusDep(it: NexusRequirementRow) {
  const data = nxReqData.value
  if (!data || it.modId == null) return
  const key = `m${it.modId}`
  if (nxReqBusyKey.value) return
  nxReqBusyKey.value = key
  try {
    const row = depDownloadRow(it)
    if (row && (row.status === 'queued' || row.status === 'downloading')) {
      store.flash('info', `「${it.name}」已经在下载队列中`)
      return
    }
    if (row && row.status === 'done' && row.fileExists) {
      store.flash('info', `「${it.name}」已下载过，可直接在下载列表里安装`)
      return
    }
    await store.enqueueNexusMod(data.game, it.modId)
    await store.loadDownloads().catch(() => {})
    store.flash('info', `「${it.name}」已加入下载列表`)
  } catch (e) {
    store.flash('error', cleanIpcError(e))
  } finally {
    nxReqBusyKey.value = ''
  }
}

/** 依赖行：从 N 网下载安装对应的前置框架（RED4ext / CET 等；Premium 可应用内直连） */
async function queueNxFramework(it: NexusRequirementRow) {
  if (!it.framework) return
  const key = `f${it.framework}`
  if (nxReqBusyKey.value) return
  nxReqBusyKey.value = key
  try {
    if (!frameworks.value) await refreshCenter()
    await autoDownloadFrameworks([it.framework])
    await refreshNexusReqQuiet()
  } finally {
    nxReqBusyKey.value = ''
  }
}

/** 依赖行：打开 N 网 / 外链页面（免费账号手动点 Mod Manager Download） */
function openReqPage(it: NexusRequirementRow) {
  if (it.pageUrl) openUrl(it.pageUrl)
}

/** 打开「覆盖设置」：拉候选 + 已有规则 */
async function openOverride(it: ModRow) {
  closeCtx()
  ovMod.value = it
  ovOpen.value = true
  ovRows.value = []
  ovPicked.value = []
  ovOnlyConflicts.value = false
  try {
    const rows = await store.overrideList(it.id)
    ovRows.value = rows
    ovPicked.value = rows.filter((r) => r.iCover).map((r) => r.id)
  } catch (e) {
    store.flash('error', String(e))
  }
}

function toggleOvPick(r: OverrideRow) {
  if (r.coversMe) {
    store.flash('error', '它会覆盖当前 MOD，再加反向规则会成环')
    return
  }
  const has = ovPicked.value.includes(r.id)
  ovPicked.value = has ? ovPicked.value.filter((x) => x !== r.id) : [...ovPicked.value, r.id]
}

async function saveOverride() {
  const it = ovMod.value
  if (!it) return
  ovSaving.value = true
  try {
    const r = await store.overrideSet(it.id, ovPicked.value)
    store.flash('info', `已保存 ${r.count} 条覆盖规则 · 待部署，点「部署」生效`)
    ovOpen.value = false
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    ovSaving.value = false
  }
}

/** 把当前 MOD 加进 / 移出 MOD 组 */
async function toggleModTag(tagId: string) {
  const it = selected.value
  if (!it) return
  const has = it.tags.some((t) => t.id === tagId)
  const next = has ? it.tags.filter((t) => t.id !== tagId).map((t) => t.id) : [...it.tags.map((t) => t.id), tagId]
  try {
    await store.setModTags(it.id, next)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 给当前 MOD 增删标签（标签与 MOD 组无关） */
async function toggleModLabel(labelId: string) {
  const it = selected.value
  if (!it) return
  const has = it.labels.some((l) => l.id === labelId)
  const next = has
    ? it.labels.filter((l) => l.id !== labelId).map((l) => l.id)
    : [...it.labels.map((l) => l.id), labelId]
  try {
    await store.setModLabels(it.id, next)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 列头的管理入口：把左侧栏切到对应页签并滚回顶部 */
function openTagManager(tab: 'tags' | 'groups' = 'tags') {
  sideTab.value = tab
  void nextTick(() => {
    document.querySelector<HTMLElement>('.cat-pane')?.scrollTo({ top: 0, behavior: 'smooth' })
  })
}

/** 侧栏新建标签：建完直接打开成员管理弹窗，可顺手勾选成员 / 改名 / 删除 */
async function createSidebarTag() {
  const name = sidebarTagDraft.value.trim()
  if (!name) return
  try {
    const r = await store.saveLabel({ name })
    sidebarTagDraft.value = ''
    const tag =
      store.labels.find((t) => t.id === r.id) ??
      ({ id: r.id, name, color: 0, count: 0 } as LabelRow)
    if (r.existing) {
      labelFilters.value = [tag.id]
      store.flash('info', `标签「${name}」已存在，点行尾 ✎ 可管理成员`)
    } else {
      openMemberDialog('label', tag)
    }
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 侧栏新建 MOD 组：建完直接打开成员管理弹窗 */
async function createSidebarGroup() {
  const name = sidebarGroupDraft.value.trim()
  if (!name) return
  try {
    const r = await store.saveTag({ name })
    sidebarGroupDraft.value = ''
    const group =
      store.tags.find((t) => t.id === r.id) ??
      ({ id: r.id, name, color: 0, count: 0, enabledCount: 0 } as {
        id: string
        name: string
        color: number
      })
    if (r.existing) {
      tagFilters.value = [group.id]
      store.flash('info', `MOD 组「${name}」已存在，点行尾 ✎ 可管理成员`)
    } else {
      openMemberDialog('group', group)
    }
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 归类：空串 = 未分类 */
async function changeCategory(e: Event) {
  const it = selected.value
  if (!it) return
  const val = (e.target as HTMLSelectElement).value
  try {
    await store.updateMod(it.id, { categoryId: val })
  } catch (err) {
    store.flash('error', String(err))
  }
}

/** 上移/下移：只调整列表展示顺序（不参与部署胜负），与拖动共用 mod_move */
async function move(id: string, dir: -1 | 1) {
  if (sortMode.value !== 'order') setSortMode('order')
  const list = store.items
  const i = list.findIndex((it) => it.id === id)
  if (i < 0) return
  // 目标位置在「去掉自己后的列表」里的下标
  const target = dir === -1 ? i - 1 : i + 1
  const rest = list.filter((x) => x.id !== id)
  if (target < 0 || target > rest.length) return
  const beforeId = rest[target]?.id ?? null
  try {
    await store.moveMod(id, beforeId)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function toggle(it: ModRow) {
  const next = !it.enabled
  try {
    await store.setEnabled(it.id, next)
    store.flash(
      'info',
      next ? `已启用「${it.name}」· 待部署，点「部署」生效` : `已停用「${it.name}」· 待部署，点「部署」生效`,
      {
        label: '撤销',
        run: async () => {
          await store.setEnabled(it.id, !next)
          store.flash('info', `已撤销：${it.name} 恢复${next ? '停用' : '启用'}`)
        },
      }
    )
    // 启用后顺手检查依赖：缺前置时进游戏才崩，代价太大
    if (next) {
      const chk = await store.checkRequires().catch(() => null)
      if (chk) {
        const bad = [...chk.missing, ...chk.disabled].filter((x) => x.modId === it.id)
        if (bad.length) {
          store.flash(
            'error',
            `「${it.name}」缺 ${bad.length} 个前置：${bad.map((b) => b.require).join('、')}`
          )
        }
      }
    }
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function remove(it: ModRow | null) {
  if (!it) return
  try {
    await store.remove(it.id)
    if (selectedId.value === it.id) selectedId.value = store.mods[0]?.id ?? ''
    store.flash('info', '已删除')
  } catch (e) {
    store.flash('error', String(e))
  }
}

/**
 * 安装入口：一次可以选多个包（也可以直接把文件拖进窗口）。
 * 每个包先做只读预览，坏包只标记自己、不影响别的包；确认后统一落盘。
 */
async function pickZips() {
  // 安装只是解压进 MOD 库，不要求先配置游戏目录（部署才需要）
  try {
    const paths = await shellPickFiles('MOD 压缩包（可多选）', 'zip,7z,rar')
    if (!paths?.length) return
    await addPaths(paths)
  } catch (e) {
    store.flash('error', String(e))
  }
}

function baseName(path: string): string {
  const seg = path.split(/[\\/]/).pop() ?? path
  return seg.replace(/\.(zip|7z|rar)$/i, '')
}

/** 把一批路径加入队列并逐个预览 */
async function addPaths(paths: string[]) {
  // 不要求先配置游戏目录：拖入/导入只进入预览队列，部署阶段才校验游戏目录
  // 不按扩展名预判：统一交给后端按魔数识别（N 网下载的文件名可能不带后缀，或后缀与内容不符）
  const added: PendItem[] = paths.map((path) => ({
    path,
    name: baseName(path),
    status: 'inspecting',
    checked: false,
  }))
  pending.value = [...pending.value.filter((p) => p.status !== 'error'), ...added]
  if (installCat.value === null) {
    installCat.value =
      activeCats.value.length === 1 && activeCats.value[0] !== '' ? activeCats.value[0] : null
  }
  await Promise.all(
    pending.value
      .filter((p) => p.status === 'inspecting')
      .map(async (item) => {
        try {
          const preview = await store.inspectZip(item.path)
          item.preview = preview
          item.status = 'ok'
          // 同名检测：装完会出现两条同名记录，提醒用户
          const hit = store.items.find((m) => m.name.toLowerCase() === item.name.toLowerCase())
          if (hit) item.dup = hit.name
        } catch (e) {
          item.status = 'error'
          const msg = String(e)
          item.error = /zip|压缩/i.test(msg) ? `读不了这个包：${msg}` : msg
        }
      })
  )
  // 队列里自己重名的，也标出来
  const seen = new Map<string, number>()
  for (const it of pending.value) {
    if (it.status !== 'ok') continue
    const k = it.name.toLowerCase()
    seen.set(k, (seen.get(k) ?? 0) + 1)
  }
  for (const it of pending.value) {
    if (it.status === 'ok' && (seen.get(it.name.toLowerCase()) ?? 0) > 1 && !it.dup) {
      it.dup = '(本批里有同名)'
    }
  }
}

async function confirmInstallAll() {
  const list = pendingChecked.value
  if (!list.length) return
  installingAll.value = true
  installCancel.value = false
  installDone.value = 0
  installTotal.value = list.length
  installIndex.value = 0
  installFile.value = null
  let ok = 0
  let fail = 0
  let lastId = ''
  const errors: string[] = []
  try {
    for (const [i, item] of list.entries()) {
      if (installCancel.value) {
        store.flash('error', `已取消安装 · 已完成 ${ok} 个，剩余 ${list.length - ok} 个未装`)
        break
      }
      installIndex.value = i
      installFile.value = null
      installingText.value = `安装中 ${i + 1}/${list.length} · ${item.name}`
      try {
        const r = await store.installZip(
          item.path,
          item.name,
          installCat.value,
          nexusByPath.get(item.path)
        )
        lastId = r.id
        ok++
        installDone.value = ok
      } catch (e) {
        fail++
        errors.push(`${item.name}：${String((e as { message?: string })?.message ?? e)}`)
      }
    }
    if (lastId) selectedId.value = lastId
    pending.value = []
    // 安装完刷新下载列表：下载记录的「已安装」标识要立刻反映出来
    void store.loadDownloads().catch(() => {})
    // 失败原因当场亮出来，别让用户以为「点完没反应/卡死」
    if (errors.length) {
      store.flash('error', `${errors[0]}${errors.length > 1 ? `（另有 ${errors.length - 1} 个失败）` : ''}`)
    }
    // 安装只入库：不自动部署，由用户点右上角「部署」后才写入游戏目录
    if (ok) {
      if (store.settings?.gameDirExists) {
        store.flash(
          'info',
          `已安装 ${ok} 个${fail ? `（失败 ${fail}）` : ''} 到 MOD 库 · 点右上角「部署」生效`
        )
      } else {
        store.flash(
          'info',
          `已安装 ${ok} 个${fail ? `（失败 ${fail}）` : ''} 到 MOD 库；配置游戏目录后点「部署」即可生效`
        )
      }
    } else if (!errors.length) {
      store.flash('error', '没有可安装的 MOD')
    }
  } finally {
    installingAll.value = false
    installingText.value = ''
    installCancel.value = false
    installIndex.value = 0
    installTotal.value = 0
    installFile.value = null
  }
}

function closeInstall() {
  if (installingAll.value) return
  pending.value = []
}

function enterSelMode() {
  selMode.value = true
  // 不预勾当前选中行：否则用户的"第一次点击"看起来像取消勾选
  picked.value = []
  lastPickIdx = -1
}

function exitSelMode() {
  selMode.value = false
  picked.value = []
  lastPickIdx = -1
}

/** 点行：多选模式下切换勾选，支持 Shift 连选 */
function onRowPick(it: ModRow, idx: number, e: MouseEvent) {
  if (it.kind === 'divider') return
  // 刚拖完松手的 click 不算点选
  if (Date.now() < suppressClickUntil) return
  if (!selMode.value) {
    selectedId.value = it.id
    return
  }
  const list = filtered.value
  if (e.shiftKey && lastPickIdx >= 0) {
    const [a, b] = [lastPickIdx, idx].sort((x, y) => x - y)
    const range = list
      .slice(a, b + 1)
      .filter((x) => x.kind === 'mod')
      .map((x) => x.id)
    picked.value = [...new Set([...picked.value, ...range])]
  } else {
    picked.value = picked.value.includes(it.id)
      ? picked.value.filter((x) => x !== it.id)
      : [...picked.value, it.id]
  }
  lastPickIdx = idx
}

async function bulkToggle(enabled: boolean) {
  if (!picked.value.length) return
  try {
    const r = await store.bulkSetEnabled(picked.value, enabled)
    store.flash(
      'info',
      `已${enabled ? '启用' : '停用'} ${r.affected} 个 MOD · 待部署，点「部署」生效`,
      {
        label: '撤销',
        run: async () => {
          await store.bulkSetEnabled(picked.value, !enabled)
          store.flash('info', `已撤销：这 ${r.affected} 个 MOD 恢复${enabled ? '停用' : '启用'}`)
        },
      }
    )
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function bulkApplyCategory() {
  if (!picked.value.length) return
  // 先记下每个人原来的分类，撤销时才能放回原处（而不是全丢到未分类）
  const prev = picked.value
    .map((id) => ({ id, cat: store.items.find((x) => x.id === id)?.categoryId ?? null }))
    .filter((x) => store.items.some((m) => m.id === x.id))
  const target = bulkCat.value || null
  try {
    const r = await store.bulkSetCategory(picked.value, target)
    store.flash('info', `已把 ${r.affected} 个 MOD 归到${target ? '指定分类' : '未分类'}`, {
      label: '撤销',
      run: async () => {
        const byCat = new Map<string | null, string[]>()
        for (const p of prev) {
          const k = p.cat
          byCat.set(k, [...(byCat.get(k) ?? []), p.id])
        }
        for (const [cat, ids] of byCat) await store.bulkSetCategory(ids, cat)
        store.flash('info', '已撤销归类')
      },
    })
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function bulkApplyGroup() {
  if (!picked.value.length || !bulkGroup.value) return
  const groupId = bulkGroup.value
  const groupName = store.tags.find((t) => t.id === groupId)?.name ?? '该组'
  // 只把原来不在组里的记下来，撤销时只移这些（别把原本就在组里的踢出去）
  const added = picked.value.filter((id) => {
    const it = store.items.find((x) => x.id === id)
    return it && !it.tags.some((t) => t.id === groupId)
  })
  try {
    const r = await store.bulkAddGroup(picked.value, groupId)
    store.flash('info', `已把 ${r.affected} 个 MOD 加进「${groupName}」`, {
      label: '撤销',
      run: async () => {
        for (const id of added) {
          const it = store.items.find((x) => x.id === id)
          if (!it) continue
          await store.setModTags(
            id,
            it.tags.map((t) => t.id).filter((t) => t !== groupId)
          )
        }
        store.flash('info', `已撤销：从「${groupName}」移出`)
      },
    })
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function openRequire() {
  const it = selected.value
  if (!it) return
  // 拆成两类：库里有的按勾选回显；库里没有的（老数据/手动写的）单独列，只能移除
  const inLib = requires.value.filter((r) => r.inLibrary).map((r) => r.name)
  reqPicked.value = inLib
  reqExternal.value = requires.value.filter((r) => !r.inLibrary).map((r) => r.name)
  reqQ.value = ''
  reqDropOpen.value = false
  reqOpen.value = true
}

function toggleReqPick(name: string) {
  reqPicked.value = reqPicked.value.some((x) => x.toLowerCase() === name.toLowerCase())
    ? reqPicked.value.filter((x) => x.toLowerCase() !== name.toLowerCase())
    : [...reqPicked.value, name]
}

async function saveRequire() {
  const it = selected.value
  if (!it) return
  // 保存顺序：先库里勾选的（按库里顺序），再遗留的外部名字
  const pickedNames = store.mods
    .filter((m) => reqPicked.value.some((p) => p.toLowerCase() === m.name.toLowerCase()))
    .map((m) => m.name)
  const names = [...pickedNames, ...reqExternal.value]
  try {
    await store.requireSet(it.id, names)
    requires.value = await store.requireList(it.id)
    reqOpen.value = false
    store.flash('info', names.length ? `已记录 ${names.length} 个依赖` : '已清空依赖')
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function runRequireCheck() {
  try {
    reqIssues.value = await store.checkRequires()
    reqIssueOpen.value = true
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function runUpdateCheck() {
  updBusy.value = true
  try {
    updResult.value = await store.checkUpdates()
    updOpen.value = true
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    updBusy.value = false
  }
}

/** 在系统文件管理器中直达该 MOD 的库目录（stagingDir），避免在一堆文件夹里找 */
async function openModDir(it: ModRow | null) {
  if (!it?.stagingDir) return
  try {
    await revealPath(it.stagingDir)
  } catch (e) {
    store.flash('error', `打开库目录失败：${String((e as { message?: string })?.message ?? e)}`)
  }
}

function openEdit() {
  const it = selected.value
  if (!it) return
  editForm.value = {
    name: it.name,
    alias: it.alias ?? '',
    version: it.version ?? '',
    author: it.author ?? '',
    sourceUrl: it.sourceUrl ?? '',
    notes: it.notes ?? '',
  }
  editOpen.value = true
}

async function saveEdit() {
  const it = selected.value
  if (!it) return
  const f = editForm.value
  if (!f.name.trim()) {
    store.flash('error', '名字不能为空')
    return
  }
  try {
    await store.updateMod(it.id, {
      name: f.name.trim(),
      alias: f.alias.trim(),
      version: f.version,
      author: f.author,
      sourceUrl: f.sourceUrl,
      notes: f.notes,
    })
    editOpen.value = false
    store.flash('info', '已保存 MOD 信息')
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function runRescan(adopt = false) {
  scanBusy.value = true
  try {
    scanResult.value = await store.rescan(adopt)
    scanOpen.value = true
    if (adopt && scanResult.value.adopted) {
      store.flash('info', `已收编 ${scanResult.value.adopted} 个目录`)
    }
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    scanBusy.value = false
  }
}

/** 删除单个孤儿目录：先弹确认框（删除不可恢复） */
function askDeleteOrphan(o: { dir: string; path: string; files: number; bytes: number }) {
  orphanDelAll.value = false
  orphanDelTarget.value = o
  orphanDelOpen.value = true
}

/** 一键删除当前扫出的全部孤儿目录 */
function askDeleteAllOrphans() {
  if (!scanResult.value?.orphans.length) return
  orphanDelAll.value = true
  orphanDelTarget.value = null
  orphanDelOpen.value = true
}

async function confirmDeleteOrphans() {
  if (orphanDeleting.value) return
  const targets = orphanDelAll.value
    ? [...(scanResult.value?.orphans ?? [])]
    : orphanDelTarget.value
      ? [orphanDelTarget.value]
      : []
  if (!targets.length) {
    orphanDelOpen.value = false
    return
  }
  orphanDeleting.value = true
  let done = 0
  let failed = 0
  let lastErr = ''
  try {
    for (const o of targets) {
      try {
        await store.deleteOrphan(o.path)
        done++
        if (scanResult.value) {
          scanResult.value = {
            ...scanResult.value,
            orphans: scanResult.value.orphans.filter((x) => x.path !== o.path),
          }
        }
      } catch (e) {
        failed++
        lastErr = String(e).replace('module error:', '').trim()
      }
    }
    orphanDelOpen.value = false
    if (failed) {
      store.flash('error', `孤儿目录已删除 ${done} 个，失败 ${failed} 个：${lastErr}`)
    } else {
      store.flash('info', `已删除 ${done} 个孤儿目录`)
    }
  } finally {
    orphanDeleting.value = false
  }
}

async function exportManifest() {
  try {
    const doc = await store.exportManifest()
    const text = JSON.stringify(doc, null, 2)
    const name = `mods-${store.settings?.gameId ?? 'manifest'}.json`
    const saved = await shellSaveFile('导出 MOD 清单', 'json', text, name)
    if (saved) store.flash('info', `清单已导出到 ${saved}`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function importManifest() {
  try {
    const path = await shellPickFile('选择 MOD 清单', 'json')
    if (!path) return
    const r = await store.importManifest(path)
    const miss = r.missing.length ? ` · ${r.missing.length} 个未匹配` : ''
    store.flash(
      'info',
      `已恢复 ${r.matched} 个 MOD 的配置${miss} · 新建分类 ${r.categoriesCreated} / 组 ${r.groupsCreated} / 标签 ${r.labelsCreated ?? 0}`
    )
  } catch (e) {
    store.flash('error', String(e))
  }
}

function onRowsScroll(e: Event) {
  const el = e.target as HTMLElement
  scrollTop.value = el.scrollTop
  if (el.clientHeight) viewH.value = el.clientHeight
}

/** 键盘：↑↓ 选中、空格切开关、Delete 卸载、Ctrl+A 全选、Esc 退出多选/清搜索（跳过分割线） */
function onListKey(e: KeyboardEvent) {
  const list = filtered.value
  const mods = list.filter((x) => x.kind === 'mod')
  if (!mods.length) return
  const curMod = Math.max(0, mods.findIndex((x) => x.id === selectedId.value))
  const mod = e.metaKey || e.ctrlKey
  if (mod && e.key.toLowerCase() === 'a') {
    e.preventDefault()
    if (!selMode.value) enterSelMode()
    picked.value = mods.map((x) => x.id)
    return
  }
  if (e.key === 'Escape') {
    if (selMode.value) exitSelMode()
    else if (q.value) q.value = ''
    return
  }
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault()
    const next = Math.min(mods.length - 1, Math.max(0, curMod + (e.key === 'ArrowDown' ? 1 : -1)))
    const target = mods[next]
    selectedId.value = target.id
    const fullIdx = list.findIndex((x) => x.id === target.id)
    if (fullIdx >= 0) scrollRowIntoView(fullIdx)
    return
  }
  if (e.key === ' ') {
    e.preventDefault()
    const it = mods[curMod]
    if (it) void toggle(it)
    return
  }
  if (e.key === 'Delete' || e.key === 'Backspace') {
    e.preventDefault()
    if (selected.value) askUninstall()
  }
}

/** 让第 idx 行进入可视区（虚拟滚动时按行高算，不依赖 DOM 是否存在） */
function scrollRowIntoView(idx: number) {
  const el = rowsEl.value
  if (!el) return
  const list = filtered.value
  const target = list[idx]
  if (target) {
    const dom = el.querySelector<HTMLElement>(`#mod-row-${CSS.escape(target.id)}`)
    if (dom) {
      dom.scrollIntoView({ block: 'nearest' })
      return
    }
  }
  const top = idx * ROW_H
  const bottom = top + ROW_H
  if (top < el.scrollTop) el.scrollTop = top
  else if (bottom > el.scrollTop + el.clientHeight) el.scrollTop = bottom - el.clientHeight
}

/** 打开「从 N 网下载」（手动粘贴 nxm 链接） */
function openNxm(url = '') {
  nxmUrl.value = url
  nxmError.value = ''
  nxmOpen.value = true
  void refreshNexusNetwork()
  void store.loadDownloads().catch(() => {})
  // 刚从网页复制了链接的话直接读剪贴板填上（读不到就算了，不打扰）
  if (!url) {
    void navigator.clipboard
      ?.readText?.()
      .then((t) => {
        const v = (t ?? '').trim().replace(/^「|」$/g, '')
        if (!nxmUrl.value && v.startsWith('nxm://')) nxmUrl.value = v
      })
      .catch(() => {})
  }
}

/** N 网游戏页（引导用户去点 Mod Manager Download） */
function nexusPageOf(game: string) {
  return `https://www.nexusmods.com/${game || store.settings?.gameId || ''}/mods`
}

function cleanIpcError(e: unknown): string {
  return String((e as { message?: string })?.message ?? e)
    .replace(/^.*?mods__[a-z_]+ failed:\s*/, '')
    .replace(/^module error:\s*/, '')
}

/**
 * 把一条 nxm 链接加入后端下载队列（NMM 自动回调 / 手动粘贴共用）。
 * 下载本身在后台串行执行，状态（排队中 / 下载中 / 已完成 / 失败）统一在「下载列表」里展示。
 */
async function startNxmDownload(rawUrl: string): Promise<boolean> {
  const url = rawUrl.trim()
  if (!url) return false
  nxmError.value = ''
  if (!store.nexus.hasKey) {
    nxmError.value = '还没填 N 网 API key（设置 → N 网），填好后重试'
    nxmOpen.value = true
    return false
  }
  const linkGame = /^nxm:\/\/([^/?#]+)\//.exec(url)?.[1] ?? ''
  if (linkGame && store.games.length && !store.games.some((g) => g.id === linkGame)) {
    nxmError.value = `这个链接属于「${linkGame}」，当前没有管理这款游戏（先在设置里切换游戏）`
    nxmOpen.value = true
    return false
  }
  nxmBusy.value = true
  try {
    await store.enqueueNxm(url)
    if (nxmUrl.value.trim() === url) nxmUrl.value = ''
    await store.loadDownloads()
    return true
  } catch (e) {
    nxmError.value = cleanIpcError(e)
    store.flash('error', nxmError.value)
    return false
  } finally {
    nxmBusy.value = false
  }
}

/** 手动粘贴链接：加入下载队列后关掉粘贴窗，直接看下载列表里的状态 */
async function doNxmDownload() {
  const ok = await startNxmDownload(nxmUrl.value)
  if (ok) {
    nxmOpen.value = false
    openDownloads()
  }
}

/** 打开下载列表并刷新后端记录（下载中 / 已完成 / 失败都在这里） */
function openDownloads() {
  downloadsOpen.value = true
  void store.loadDownloads().catch((e: unknown) => store.flash('error', String(e)))
}

/** 从下载记录直接进入安装队列 */
async function installFromDownload(d: DownloadRow) {
  if (!d.fileExists) {
    store.flash('error', '文件已不在磁盘上，无法安装')
    return
  }
  if (d.modId) {
    nexusByPath.set(d.path, { game: d.game, modId: d.modId, fileId: d.fileId ?? 0 })
  }
  downloadsOpen.value = false
  await addPaths([d.path])
}

/** 移除确认：只删记录，或连同磁盘压缩包一起删 */
function askRemoveDownload(d: DownloadRow) {
  dlRemoveTarget.value = d
}

async function doRemoveDownload(deleteFile: boolean) {
  const d = dlRemoveTarget.value
  if (!d) return
  dlRemoveBusy.value = true
  try {
    const r = await store.removeDownload(d.id, deleteFile)
    store.flash(
      'info',
      deleteFile && r.fileDeleted ? `已删除记录与文件：${d.name || d.path}` : '已移除记录（保留磁盘文件）'
    )
    dlRemoveTarget.value = null
  } catch (e) {
    store.flash('error', cleanIpcError(e))
  } finally {
    dlRemoveBusy.value = false
  }
}

async function clearDownloadRecords() {
  try {
    await store.clearDownloads()
    store.flash('info', '已清空下载记录（磁盘上的文件保留）')
  } catch (e) {
    store.flash('error', cleanIpcError(e))
  }
}

function dlStatusText(d: DownloadRow): string {
  if (d.status === 'queued') return '排队中'
  if (d.status === 'downloading') return '下载中'
  if (d.status === 'done') return '已完成'
  return '下载失败'
}

function dlPercent(d: DownloadRow): number {
  const p = dlProgress.value[d.id]
  if (!p || !p.total) return 0
  return Math.min(100, Math.round((p.done / p.total) * 100))
}

function dlBytesText(d: DownloadRow): string {
  const p = dlProgress.value[d.id]
  if ((d.status === 'downloading' || d.status === 'queued') && p) {
    return p.total ? `${kb(p.done)} / ${kb(p.total)}` : kb(p.done)
  }
  return d.bytes ? kb(d.bytes) : ''
}

function dlTitle(d: DownloadRow): string {
  if (d.name) return d.name
  if (d.modId) return `${d.game || 'MOD'} · MOD #${d.modId}${d.fileId ? ` / 文件 #${d.fileId}` : ''}`
  return 'N 网 MOD'
}

function dlTime(ts: number): string {
  if (!ts) return ''
  const d = new Date(ts)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

/**
 * 深链 / 路由带入的 nxm 链接：自动开始下载（不再只是把链接填进弹窗等用户点）。
 * 支持一次带入多条（query.nxm 可能是数组）；每条独立启动，不 await 下载本身——
 * 某一条卡住或失败不会挡住后面的链接入队。处理完立刻清掉 query，刷新不会重复下载。
 */
let deepLinkReading = false
async function consumeDeepLink() {
  if (deepLinkReading) return
  const raw = route.query.nxm
  if (!raw) return
  const urls = (Array.isArray(raw) ? raw : [raw])
    .map((u) => String(u ?? ''))
    .filter((u) => u.startsWith('nxm://'))
  if (!urls.length) return
  deepLinkReading = true
  try {
    const q = { ...route.query }
    delete q.nxm
    await router.replace({ path: route.path, query: q })
    let opened = false
    // 深链自动下载 = 自动加入下载队列：先把队列状态拉下来，避免重复入队
    await store.loadDownloads().catch(() => {})
    for (const url of urls) {
      const m = /^nxm:\/\/([^/?#]+)\/mods\/(\d+)\/files\/(\d+)/.exec(url)
      if (
        m &&
        store.downloads.some(
          (d) =>
            (d.status === 'queued' || d.status === 'downloading') &&
            d.modId === Number(m[2]) &&
            d.fileId === Number(m[3])
        )
      ) {
        continue
      }
      const ok = await startNxmDownload(url)
      if (ok) opened = true
    }
    // 自动回调进来的链接直接把下载列表打开，能立刻看到排队 / 下载状态
    if (opened) openDownloads()
  } finally {
    deepLinkReading = false
    // replace 期间若又来了新的深链，watcher 可能被吞掉，这里补一次检查
    if (route.query.nxm) void consumeDeepLink()
  }
}

async function saveNexusKey() {
  try {
    await store.setNexusKey(keyDraft.value)
    keyDraft.value = ''
    if (store.nexus.hasKey) {
      // 之前没 key 时「已尝试」的缩略图要允许重来
      thumbTried.value = {}
      void ensureThumbs(thumbTargets.value)
    }
    store.flash('info', store.nexus.hasKey ? 'N 网 key 已保存' : 'N 网 key 已清除')
  } catch (e) {
    store.flash('error', String(e))
  }
}

/**
 * 拖文件进窗口 → 安装队列（nxm:// 深链由壳 App.vue 统一接，经路由 query 交给本页自动下载）。
 * 浏览器预览环境下内核都会降级成 no-op。
 */
let offDrop: (() => void) | null = null
let offDeploy: (() => void) | null = null
let offFw: (() => void) | null = null
let offInstallProgress: (() => void) | null = null
let offDlProgress: (() => void) | null = null
let offDlChanged: (() => void) | null = null
let offDlDone: (() => void) | null = null

async function setupDrop() {
  if (offDrop) return
  offDrop = await onDragDrop((e) => {
    dropHover.value = e.type === 'enter' || e.type === 'over'
    if (e.type === 'drop' && e.paths?.length) void addPaths(e.paths)
  })
  offDeploy = await listenTopic<{ done: number; total: number }>('mods.deploy.progress', (p) => {
    deployProgress.value = p
    if (p.total > 0 && p.done >= p.total) {
      // 结束后留 1.2 秒让用户看到 100%，再收起
      setTimeout(() => {
        deployProgress.value = null
      }, 1200)
    }
  })
  offFw = await listenTopic<{
    name: string
    phase: string
    done: number
    total: number
  }>('mods.framework.progress', (p) => {
    if (!p?.name) return
    const cur = fwTasks.value[p.name] ?? { state: 'idle' as const }
    if (p.phase === 'downloading') {
      fwTasks.value = {
        ...fwTasks.value,
        [p.name]: { ...cur, state: 'downloading', done: p.done, total: p.total },
      }
    } else if (p.phase === 'installing') {
      fwTasks.value = { ...fwTasks.value, [p.name]: { ...cur, state: 'installing' } }
    }
  })
  offInstallProgress = await listenTopic<{ done: number; total: number }>(
    'mods.install.progress',
    (p) => {
      if (!installingAll.value || !p) return
      installFile.value = { done: p.done ?? 0, total: p.total ?? 0 }
    }
  )
  offDlProgress = await listenTopic<{ id: number; done: number; total: number | null }>(
    'mods.download.progress',
    (p) => {
      if (!p || typeof p.id !== 'number') return
      dlProgress.value = {
        ...dlProgress.value,
        [p.id]: { done: p.done ?? 0, total: p.total ?? null },
      }
    }
  )
  offDlChanged = await listenTopic<{ id: number; status?: string }>('mods.download.changed', () => {
    void store.loadDownloads().catch(() => {})
  })
  offDlDone = await listenTopic<{
    id: number
    ok: boolean
    name?: string
    error?: string
    md5Ok?: boolean | null
  }>('mods.download.done', (p) => {
    if (!p) return
    const next = { ...dlProgress.value }
    delete next[p.id]
    dlProgress.value = next
    void store.loadDownloads().catch(() => {})
    if (p.ok) {
      if (p.md5Ok === false) {
        store.flash('error', `下载完成但 MD5 不匹配：${p.name ?? ''}（建议重新下载）`)
      } else {
        store.flash('info', `下载完成：${p.name ?? ''} · 可在下载列表安装`)
      }
    } else {
      const msg = String(p.error ?? '').replace(/^module error:\s*/, '')
      store.flash('error', `下载失败：${msg}`)
    }
  })
  onUnmounted(() => {
    offDrop?.()
    offDeploy?.()
    offFw?.()
    offInstallProgress?.()
    offDlProgress?.()
    offDlChanged?.()
    offDlDone?.()
    offDrop = null
    offDeploy = null
    offFw = null
    offInstallProgress = null
    offDlProgress = null
    offDlChanged = null
    offDlDone = null
  })
}

/** 统一部署入口：只由用户点「部署」触发，带状态、进度、取消与失败提示 */
async function runDeploy(prefix: string) {
  deploying.value = true
  deployIssue.value = ''
  deployProgress.value = { done: 0, total: 0 }
  try {
    const r = await store.deploy()
    drift.value = null
    if (r.cancelled) {
      const msg = `部署已取消 · 已完成 ${r.done}/${r.total} 个文件`
      deployIssue.value = msg
      store.flash('error', msg)
      return
    }
    const detail = `链接 ${r.linked} · 复制 ${r.copied}${
      r.downgraded ? `（其中 ${r.downgraded} 个跨盘降级）` : ''
    } · 备份 ${r.backedUp}`
    if (r.failed) {
      const msg = `部署有 ${r.failed} 个文件失败`
      deployIssue.value = msg
      store.flash('error', `${prefix} · ${detail} · ${msg}`)
    } else {
      store.flash('info', `${prefix} · ${detail}`)
    }
  } catch (e) {
    const msg = `部署失败：${String((e as { message?: string })?.message ?? e)}`
    deployIssue.value = msg
    store.flash('error', `${prefix} · ${msg}`)
  } finally {
    deploying.value = false
  }
}

async function doDeploy() {
  if (!store.settings?.gameDir || !store.settings.gameDirExists) {
    store.flash(
      'error',
      store.settings?.gameDir ? '游戏目录不存在，先到设置里改' : '先到设置里填游戏目录，再部署生效'
    )
    openSettings()
    return
  }
  await runDeploy('已部署')
}

async function doUndeploy() {
  try {
    const r = await store.undeploy()
    drift.value = null
    deployIssue.value = ''
    store.flash('info', `已清除部署 · 删 ${r.removed} · 还原 ${r.restored}`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function checkDrift() {
  if (!store.settings?.gameDirExists) {
    drift.value = null
    return
  }
  try {
    drift.value = await store.drift()
    if (!drift.value.drifted) store.flash('info', '部署状态正常，没有漂移')
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function openCenter() {
  centerOpen.value = true
  if (!fwBusy.value) fwTasks.value = {}
  await Promise.all([refreshCenter(), store.settings?.gameDirExists ? checkDrift() : Promise.resolve()])
}

async function refreshCenter() {
  try {
    const [lo, fw, pl] = await Promise.all([
      store.loadOrder(),
      store.frameworks(),
      ipc<{ items: ProfileRow[] }>('mods', 'profile_list'),
    ])
    loadOrder.value = lo
    frameworks.value = fw
    profiles.value = pl.items ?? []
  } catch (e) {
    store.flash('error', String(e))
  }
}

/**
 * 自动补齐缺失前置：逐个调用后端 `framework_download`（N 网 MAIN 文件 → 下载 → 入库 → 启用；
 * 应用内直连需要 N 网 Premium API key，免费账号请点「N 网页面」手动下载）。
 * 每完成一个就刷新列表与体检，进度通过 mods.framework.progress 事件更新。
 */
async function autoDownloadFrameworks(names?: string[]) {
  if (fwBusy.value) return
  const all = frameworks.value?.items ?? []
  const targets = (names?.length ? names : downloadableFrameworks.value.map((f) => f.name)).filter(
    (n) => {
      const f = all.find((x) => x.name === n)
      return !!f && !f.present && !!f.canDownload
    }
  )
  if (!targets.length) {
    if (missingFrameworks.value.length) {
      store.flash(
        'info',
        '缺失的前置没有可自动下载的安装包（REDmod 随游戏附带，请用游戏启动器校验文件完整性）'
      )
    } else {
      store.flash('info', '前置框架已齐全')
    }
    return
  }
  fwBusy.value = true
  const next: Record<string, FwTask> = { ...fwTasks.value }
  for (const n of targets) next[n] = { state: 'queued' }
  fwTasks.value = next
  const ok: string[] = []
  const failed: string[] = []
  for (const name of targets) {
    fwActiveName.value = name
    fwTasks.value = { ...fwTasks.value, [name]: { state: 'downloading', done: 0, total: 0 } }
    try {
      const r = await store.frameworkDownload(name)
      fwTasks.value = { ...fwTasks.value, [name]: { state: 'done' } }
      ok.push(r.version ? `${name} v${r.version}` : name)
    } catch (e) {
      const msg = String(e)
        .replace(/^.*?mods__framework_download failed:\s*/, '')
        .replace(/^module error:\s*/, '')
      fwTasks.value = { ...fwTasks.value, [name]: { state: 'error', error: msg } }
      failed.push(name)
    }
    await store.load().catch(() => {})
    await refreshCenter()
  }
  fwBusy.value = false
  fwActiveName.value = ''
  if (ok.length) {
    store.flash('info', `已下载并安装 ${ok.length} 个前置框架：${ok.join('、')} · 点「部署」生效`)
  }
  if (failed.length) store.flash('error', `${failed.length} 个前置框架下载失败：${failed.join('、')}`)
}

async function saveProfile() {
  const name = profDraft.value.trim()
  if (!name) return
  try {
    await store.profileSave(name)
    profDraft.value = ''
    await refreshCenter()
    store.flash('info', `已保存 Profile：${name}`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function applyProfile(id: string) {
  try {
    await store.profileApply(id)
    await refreshCenter()
    store.flash('info', '已应用 Profile · 待部署，点「部署」生效')
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function removeProfile(id: string) {
  try {
    await store.profileRemove(id)
    await refreshCenter()
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function openConflicts(modId = '', tab: RelTab = 'conflicts') {
  confFocusMod.value = modId
  relTab.value = tab
  conflictsOpen.value = true
  try {
    conflicts.value = await store.conflicts()
  } catch (e) {
    store.flash('error', String(e))
    conflictsOpen.value = false
  }
}

/** 从页头/详情打开「依赖与冲突」总览：有问题先看依赖，没依赖看冲突 */
async function openRelations() {
  confFocusMod.value = ''
  relTab.value =
    depIssueCount.value > 0
      ? 'deps'
      : (conflicts.value?.pathLevel.total ?? 0) > 0
        ? 'conflicts'
        : depLinks.value.length
          ? 'deps'
          : 'conflicts'
  conflictsOpen.value = true
  try {
    conflicts.value = await store.conflicts()
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 跳到库里指定 MOD（选它并滚到可见；关系面板里点名字用） */
function jumpToModId(id: string) {
  const hit = store.items.find((m) => m.id === id && m.kind === 'mod')
  if (!hit) return
  conflictsOpen.value = false
  selMode.value = false
  // 从关系图跳过去时把筛选清掉，保证目标 MOD 一定出现在列表里
  activeCats.value = []
  tagFilters.value = []
  labelFilters.value = []
  q.value = ''
  selectedId.value = hit.id
  treeQ.value = ''
  void nextTick(() => {
    const idx = filtered.value.findIndex((m) => m.id === hit.id)
    if (idx >= 0) scrollRowIntoView(idx)
  })
}

/** 依赖 pill 点击：跳到库里那个 MOD */
function jumpToModByName(name: string) {
  const hit = store.mods.find((m) => m.name.toLowerCase() === name.toLowerCase())
  if (!hit) return
  jumpToModId(hit.id)
}

/** 冲突数据刷新（防抖）：改动后自动更新角标与文件树标记 */
let confTimer: ReturnType<typeof setTimeout> | null = null
function scheduleConflictsRefresh() {
  if (confTimer) clearTimeout(confTimer)
  confTimer = setTimeout(() => {
    void store
      .conflicts()
      .then((c) => (conflicts.value = c))
      .catch(() => {})
  }, 350)
}

async function loadTree(id: string) {
  tree.value = []
  try {
    tree.value = await store.fileTree(id)
  } catch {
    /* 详情区的文件树失败不该打断主流程 */
  }
}

function askUninstall() {
  if (selected.value) confirmUninstallOpen.value = true
}

async function uninstallSelected() {
  const it = selected.value
  if (!it) return
  confirmUninstallOpen.value = false
  busy.value = 'uninstall'
  try {
    const r = await store.uninstall(it.id)
    selectedId.value = store.mods[0]?.id ?? ''
    driftsClear()
    store.flash(
      'info',
      r.pending ? '已卸载并清理其文件；其他 MOD 的接替改动待点「部署」后生效' : '已卸载'
    )
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    busy.value = ''
  }
}

function driftsClear() {
  drift.value = null
}

/** 批量启停进行中（「全部启用/停用」防重入） */
const bulkBusy = ref(false)
/** 当前筛选结果里还有没有未启用 / 已启用的，决定工具栏两个批量按钮是否可点 */
const canEnableAll = computed(() => filtered.value.some((it) => it.kind === 'mod' && !it.enabled))
const canDisableAll = computed(() => filtered.value.some((it) => it.kind === 'mod' && it.enabled))

/** 「全部启用 / 全部停用」只作用在当前筛选（分类 / 搜索 / MOD 组）结果上，不碰别的 */
async function setAllFiltered(enabled: boolean) {
  if (bulkBusy.value) return
  const ids = filtered.value
    .filter((it) => it.kind === 'mod' && it.enabled !== enabled)
    .map((it) => it.id)
  if (!ids.length) return
  bulkBusy.value = true
  try {
    const r = await store.bulkSetEnabled(ids, enabled)
    store.flash(
      'info',
      `已${enabled ? '启用' : '停用'} ${r.affected} 个 MOD · 待部署，点「部署」生效`,
      {
        label: '撤销',
        run: async () => {
          await store.bulkSetEnabled(ids, !enabled)
          store.flash('info', `已撤销：这 ${r.affected} 个 MOD 恢复${enabled ? '停用' : '启用'}`)
        },
      }
    )
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    bulkBusy.value = false
  }
}

/** 列表 / 详情里的程序化封面：没有真实截图时按名字+ID 哈希出稳定色调，不是随机色 */
const COVER_HUES = [190, 322, 44, 262, 152, 12, 222, 284]
function coverStyle(it: { id: string; name: string }): Record<string, string> {
  let h = 0
  for (let i = 0; i < it.name.length; i++) h = (h * 31 + it.name.charCodeAt(i)) % 9973
  for (let i = 0; i < it.id.length; i++) h = (h * 17 + it.id.charCodeAt(i)) % 9973
  const hue = COVER_HUES[h % COVER_HUES.length]
  return {
    '--cv-h': String(hue),
    '--cv-h2': String((hue + 42) % 360),
  }
}
function coverMono(name: string): string {
  const s = name.replace(/[\s\-_./[\]()（）:「」【】]+/g, '')
  return (s.slice(0, 2) || '??').toUpperCase()
}
function categoryNameOf(it: { categoryId: string | null }): string {
  if (!it.categoryId) return '未分类'
  const c = catMap.value.get(it.categoryId)
  return c?.name ?? '未分类'
}

function kb(n: number): string {
  if (!n) return '0'
  if (n < 1024) return `${Math.round(n)} B`
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`
  return `${(n / 1024 / 1024).toFixed(1)} MB`
}
</script>

<template>
  <div class="mods-page">
    <!-- 自定义页头：夜之城控制台风格（不用通用 PageHeader，避免暗色工作区里不一致） -->
    <header class="mods-head">
      <div class="mh-left">
        <button class="mh-back" type="button" title="返回画廊" @click="router.push('/mods?stay=1')">
          <span class="mh-back-arrow">‹</span> 画廊
        </button>
        <div class="mh-titles">
          <div class="mh-eyebrow">
            <span class="sig">◆</span> MOD LIBRARY
            <span class="mh-slash">//</span>
            <span class="mh-game">{{ store.settings?.gameName || 'GAME' }}</span>
          </div>
          <div class="mh-title-row">
            <h1>MOD 管理</h1>
            <span class="mh-count">
              <b>{{ store.counts.mods }}</b> MODS
              <span class="mh-count-sep">·</span> {{ store.counts.enabled }} 启用
            </span>
          </div>
        </div>
      </div>
      <div class="mh-actions">
        <button
          class="btn ghost game-switch"
          type="button"
          title="切换游戏：回到游戏画廊重新选择"
          @click="router.push('/mods?stay=1')"
        >
          <svg class="gs-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M3 5.5h8.6M9.6 3.4 11.8 5.5 9.6 7.6" />
            <path d="M13 10.5H4.4M6.4 8.4 4.2 10.5l2.2 2.1" />
          </svg>
          <span class="gs-name">{{ store.settings?.gameName || '选择游戏' }}</span>
          <span v-if="store.settings?.gameName" class="gs-hint">切换</span>
        </button>
        <button class="btn ghost" type="button" @click="openCenter">部署中心</button>
        <button
          class="btn ghost rel-btn"
          type="button"
          title="依赖与冲突：查看谁需要谁、谁覆盖谁，缺失/被停用的依赖一眼可见"
          @click="openRelations()"
        >
          <svg class="rel-btn-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M6.4 9.6 9.6 6.4" />
            <path d="M5.2 7.2 3.4 9a2.4 2.4 0 0 0 3.4 3.4l1.8-1.8" />
            <path d="M10.8 8.8 12.6 7a2.4 2.4 0 0 0-3.4-3.4L7.4 5.4" />
          </svg>
          依赖与冲突
          <span v-if="(conflicts?.pathLevel.total ?? 0) + depIssueCount" class="badge-dot">{{
            (conflicts?.pathLevel.total ?? 0) + depIssueCount
          }}</span>
        </button>
        <button
          class="btn ghost settings-btn"
          type="button"
          title="MOD 设置：游戏目录、MOD 库、下载协议与安装方式"
          @click="openSettings()"
        >
          <svg class="sb-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z" />
            <path d="M8 1.8v1.5M8 12.7v1.5M1.8 8h1.5M12.7 8h1.5M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1" />
          </svg>
          设置
        </button>
        <div class="more-wrap install-wrap">
          <button
            class="btn ghost install-btn"
            :class="{ on: installOpen }"
            type="button"
            title="安装本地压缩包，或从 N 网下载 / 查看下载列表"
            aria-haspopup="menu"
            :aria-expanded="installOpen"
            @click="installOpen = !installOpen"
          >
            安装 MOD
            <span class="caret" aria-hidden="true">▾</span>
          </button>
          <div v-if="installOpen" class="more-mask" @click="installOpen = false" />
          <div v-if="installOpen" class="more-menu install-menu" role="menu">
            <button
              class="ctx-item"
              type="button"
              role="menuitem"
              @click="installOpen = false; pickZips()"
            >
              <span>从本地文件安装…</span>
              <span class="ctx-hint">zip / 7z / rar</span>
            </button>
            <div class="ctx-sep" />
            <button
              class="ctx-item"
              type="button"
              role="menuitem"
              @click="installOpen = false; openNxm()"
            >
              <span>从 N 网链接下载…</span>
              <span class="ctx-hint">手动粘贴 nxm</span>
            </button>
            <button
              class="ctx-item"
              type="button"
              role="menuitem"
              @click="installOpen = false; openDownloads()"
            >
              <span>下载列表{{ store.downloads.length ? `（${store.downloads.length}）` : '' }}</span>
              <span class="ctx-hint">{{ dlActiveCount ? `下载中 ${dlActiveCount}` : '队列 / 记录' }}</span>
            </button>
          </div>
        </div>
        <span
          class="deploy-chip"
          :class="deployState.tone"
          :title="`部署状态：${deployState.text}${store.deployReason ? ' · 最近改动：' + store.deployReason : ''}`"
        >
          <span class="deploy-dot" aria-hidden="true" />{{ deployState.text }}
        </span>
        <div class="deploy-wrap">
          <button class="btn primary" type="button" :disabled="deploying" @click="doDeploy">
            {{ deploying ? `部署中 ${deployPct}%` : '部署' }}
          </button>
          <div v-if="deploying" class="deploy-bar" :title="`${deployProgress?.done ?? 0} / ${deployProgress?.total ?? 0} 个文件`">
            <span class="deploy-fill" :style="{ width: deployPct + '%' }" />
          </div>
          <button v-if="deploying" class="btn ghost sm" type="button" @click="store.deployCancel()">
            取消
          </button>
        </div>
      </div>
    </header>

    <!-- 状态条：路径与同盘判定（跨盘是硬链接的硬门槛） -->
    <div class="mods-bar" :class="{ warn: store.settings?.gameDir && !store.settings.gameDirExists }">
      <span class="bar-tag">SYSTEM</span>
      <span class="dot" />
      <span class="bar-main">
        <b>{{ store.settings?.gameDir || '未设置游戏目录' }}</b>
        <template v-if="store.settings?.gameDir && !store.settings.gameDirExists">
          <span class="sep">·</span>
          <span class="warn-text">目录不存在，先到「设置」里改</span>
        </template>
        <template v-else-if="store.settings && !store.settings.gameDir">
          <span class="sep">·</span>
          <span>仅部署生效需要；下载 / 安装可正常使用</span>
        </template>
        <span class="sep">·</span>
        <span>库 {{ store.settings?.modsDir || '—' }}</span>
        <span class="sep">·</span>
        <span>{{ store.sameVolume ? '同盘（可硬链接）' : '跨盘（会降级为复制）' }}</span>
        <span class="sep">·</span>
        <span
          class="deploy-state"
          :class="deployState.tone"
          :title="store.deployReason ? `待部署原因：${store.deployReason}` : '部署只在你点击「部署」时执行'"
        >
          部署状态：{{ deployState.text }}
        </span>
      </span>
      <template v-if="store.notice">
        <span class="note" :class="store.noticeTone">{{ store.notice }}</span>
        <button
          v-if="store.noticeUndo"
          class="undo-btn"
          type="button"
          @click="store.runUndo()"
        >
          {{ store.noticeUndo.label }}
        </button>
        <button class="bar-x" type="button" @click="store.clearNotice()">✕</button>
      </template>
    </div>

    <div v-if="drift && drift.drifted" class="drift-bar">
      部署有 {{ drift.drifted }} 处漂移（缺 {{ drift.missing }} / 改动 {{ drift.modified }}）——
      常见于 Steam 校验完整性后链接被删。点「部署」重建即可。
    </div>

    <Skeleton v-if="store.loading && !store.mods.length" :rows="6" />

    <div v-else class="mods-split" :style="{ '--cat-w': leftPaneW + 'px' }">
      <span
        class="cat-resizer"
        role="separator"
        aria-orientation="vertical"
        aria-label="调整左侧栏宽度"
        title="拖动调整左侧栏宽度（双击恢复默认）"
        @pointerdown="startLeftResize"
        @dblclick="resetLeftWidth"
      />
      <!-- 左：分类 -->
      <aside class="cat-pane">
        <div class="cat-stats">
          <div class="pane-title">STATISTICS</div>
          <div class="stat-grid">
            <div class="stat">
              <b>{{ store.counts.mods }}</b>
              <span>总 MOD</span>
            </div>
            <div class="stat on">
              <b>{{ store.counts.enabled }}</b>
              <span>启用</span>
            </div>
            <div class="stat off">
              <b>{{ Math.max(0, store.counts.mods - store.counts.enabled) }}</b>
              <span>停用</span>
            </div>
          </div>
        </div>
        <div class="side-tabs" role="tablist" aria-label="分类、标签与 MOD 组管理">
          <button
            class="side-tab"
            :class="{ on: sideTab === 'cat' }"
            role="tab"
            type="button"
            :aria-selected="sideTab === 'cat'"
            title="管理分类：新建、重命名、删除"
            @click="sideTab = 'cat'"
          >
            <span>分类</span>
            <span class="side-tab-n">{{ store.categories.length }}</span>
          </button>
          <button
            class="side-tab"
            :class="{ on: sideTab === 'tags' }"
            role="tab"
            type="button"
            :aria-selected="sideTab === 'tags'"
            title="管理标签：只是归类/展示/筛选，与 MOD 组是两套独立数据"
            @click="sideTab = 'tags'"
          >
            <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" aria-hidden="true">
                <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
                <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
              </svg>
            <span>标签</span>
            <span class="side-tab-n">{{ store.labels.length }}</span>
          </button>
          <button
            class="side-tab"
            :class="{ on: sideTab === 'groups' }"
            role="tab"
            type="button"
            :aria-selected="sideTab === 'groups'"
            title="管理 MOD 组：整组启用 / 停用"
            @click="sideTab = 'groups'"
          >
            <span>MOD组</span>
            <span class="side-tab-n">{{ store.tags.length }}</span>
          </button>
        </div>

        <template v-if="sideTab === 'cat'">
          <button class="cat-row" :class="{ on: activeCats.length === 0 }" type="button" title="显示全部分类" @click="activeCats = []">
            <span>全部</span><span class="n">{{ store.mods.length }}</span>
          </button>
          <template v-for="node in sideTree" :key="node.c.id">
            <div v-if="renamingCat === node.c.id" class="cat-row editing">
              <input
                v-model="renameDraft"
                class="cat-rename"
                type="text"
                maxlength="40"
                spellcheck="false"
                aria-label="分类新名称"
                @keydown.enter.prevent="commitRenameCategory(node.c)"
                @keydown.esc.prevent="cancelRenameCategory"
                @blur="commitRenameCategory(node.c)"
              />
            </div>
            <button
              v-else
              class="cat-row"
              :class="{ on: activeCats.includes(node.c.id) }"
              type="button"
              :title="`点击多选筛选「${catLabel(node.c.id)}」，再点取消 · 双击重命名`"
              @click="toggleCat(node.c.id)"
              @dblclick.prevent="startRenameCategory(node.c)"
            >
              <span class="cat-name">{{ node.c.name }}</span>
              <span class="n">{{ store.byCategory[node.c.id] ?? 0 }}</span>
              <span
                class="cat-x cat-sub-btn"
                :title="`在「${node.c.name}」下新建二级分割线`"
                :aria-label="`新建二级分类 ${node.c.name}`"
                @click.stop="openSubDivider(node.c.id)"
              >＋</span>
              <span
                class="cat-x cat-edit"
                :title="`重命名分类 ${node.c.name}`"
                :aria-label="`重命名分类 ${node.c.name}`"
                @click.stop="startRenameCategory(node.c)"
              >
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                  <path d="M10.8 2.8 13.2 5.2 5.6 12.8 2.8 13.2 3.2 10.4z" />
                </svg>
              </span>
              <span class="cat-x" :title="`删除分类 ${node.c.name}`" :aria-label="`删除分类 ${node.c.name}`" @click.stop="removeCategory(node.c.id)">✕</span>
            </button>
            <div v-if="node.children.length" class="cat-children">
              <template v-for="kid in node.children" :key="kid.id">
                <div v-if="renamingCat === kid.id" class="cat-row editing cat-child">
                  <input
                    v-model="renameDraft"
                    class="cat-rename"
                    type="text"
                    maxlength="40"
                    spellcheck="false"
                    aria-label="分类新名称"
                    @keydown.enter.prevent="commitRenameCategory(kid)"
                    @keydown.esc.prevent="cancelRenameCategory"
                    @blur="commitRenameCategory(kid)"
                  />
                </div>
                <button
                  v-else
                  class="cat-row cat-child"
                  :class="{ on: activeCats.includes(kid.id) }"
                  type="button"
                  :title="`点击多选筛选「${catLabel(kid.id)}」，再点取消 · 双击重命名`"
                  @click="toggleCat(kid.id)"
                  @dblclick.prevent="startRenameCategory(kid)"
                >
                  <span class="cat-name">{{ kid.name }}</span>
                  <span class="n">{{ store.byCategory[kid.id] ?? 0 }}</span>
                  <span
                    class="cat-x cat-edit"
                    :title="`重命名分类 ${kid.name}`"
                    :aria-label="`重命名分类 ${kid.name}`"
                    @click.stop="startRenameCategory(kid)"
                  >
                    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                      <path d="M10.8 2.8 13.2 5.2 5.6 12.8 2.8 13.2 3.2 10.4z" />
                    </svg>
                  </span>
                  <span class="cat-x" :title="`删除分类 ${kid.name}`" :aria-label="`删除分类 ${kid.name}`" @click.stop="removeCategory(kid.id)">✕</span>
                </button>
              </template>
            </div>
          </template>
          <button
            class="cat-row"
            :class="{ on: activeCats.includes('') }"
            type="button"
            title="点击筛选未分类，再点取消"
            @click="toggleCat('')"
          >
            <span>未分类</span><span class="n">{{ store.uncategorized }}</span>
          </button>
          <input
            v-model="catDraft"
            class="cat-input"
            type="text"
            placeholder="新分类名，回车创建"
            spellcheck="false"
            @keydown.enter.prevent="createCategory"
          />
        </template>
        <template v-else-if="sideTab === 'tags'">
          <div class="tag-pane-head">
            <span class="tag-pane-hint">点标签筛选 · 行尾 ✎ 管理</span>
            <button
              class="pane-add"
              type="button"
              title="新建标签并勾选成员"
              @click="openMemberDialog('label', null)"
            >
              ＋ 新建
            </button>
          </div>
          <div
            class="cat-row tag-nav-row"
            :class="{ on: labelFilters.length === 0 }"
            role="button"
            tabindex="0"
            title="显示全部 MOD（清除标签筛选）"
            @click="labelFilters = []"
            @keydown.enter.prevent="labelFilters = []"
            @keydown.space.prevent="labelFilters = []"
          >
            <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" aria-hidden="true">
                <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
                <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
              </svg>
            <span class="cat-name">全部标签</span>
            <span class="n">{{ store.mods.length }}</span>
          </div>
          <div v-if="!store.labels.length" class="side-empty">还没有标签，输入名称回车创建</div>
          <div
            v-for="t in store.labels"
            :key="t.id"
            class="cat-row tag-nav-row"
            :class="{ on: labelFilters.includes(t.id) }"
            role="button"
            tabindex="0"
            :title="`${t.name}：${t.count} 个 MOD；点击多选筛选标签，再点取消`"
            @click="toggleLabelFilter(t.id)"
            @keydown.enter.prevent="toggleLabelFilter(t.id)"
            @keydown.space.prevent="toggleLabelFilter(t.id)"
          >
            <svg class="tag-ico"
              :style="tagStyle(t)" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" aria-hidden="true">
                <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
                <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
              </svg>
            <span class="cat-name">{{ t.name }}</span>
            <span class="n">{{ t.count }}</span>
            <button
              class="cat-x cat-edit"
              type="button"
              :title="`管理标签「${t.name}」：改名 / 勾选成员 / 删除`"
              :aria-label="`管理标签 ${t.name}`"
              @click.stop="openMemberDialog('label', t)"
            >
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                  <path d="M10.8 2.8 13.2 5.2 5.6 12.8 2.8 13.2 3.2 10.4z" />
                </svg>
            </button>
          </div>
          <input
            v-model="sidebarTagDraft"
            class="cat-input tag-input-side"
            type="text"
            placeholder="新标签名，回车创建"
            spellcheck="false"
            @keydown.enter.prevent="createSidebarTag"
          />
        </template>

        <template v-else>
          <div class="tag-pane-head">
            <span class="tag-pane-hint">点组筛选 · 开关整组启停</span>
            <button
              class="pane-add"
              type="button"
              title="新建 MOD 组并勾选成员"
              @click="openMemberDialog('group', null)"
            >
              ＋ 新建
            </button>
          </div>
          <div
            class="cat-row tag-nav-row"
            :class="{ on: tagFilters.length === 0 }"
            role="button"
            tabindex="0"
            title="显示全部 MOD（清除 MOD 组筛选）"
            @click="tagFilters = []"
            @keydown.enter.prevent="tagFilters = []"
            @keydown.space.prevent="tagFilters = []"
          >
            <svg class="grp-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
                <path d="M8 2.2 13.8 5.4 8 8.6 2.2 5.4z" />
                <path d="M2.2 8.2 8 11.4l5.8-3.2" />
                <path d="M2.2 11 8 14.2l5.8-3.2" />
              </svg>
            <span class="cat-name">全部 MOD 组</span>
            <span class="n">{{ store.mods.length }}</span>
          </div>
          <div v-if="!store.tags.length" class="side-empty">还没有 MOD 组，输入名称回车创建</div>
          <div
            v-for="t in store.tags"
            :key="t.id"
            class="cat-row tag-nav-row group-nav-row"
            :class="{ on: tagFilters.includes(t.id) }"
            role="button"
            tabindex="0"
            :title="`${t.name}：启用 ${t.enabledCount} / 共 ${t.count} 个 MOD；点击多选筛选 MOD 组，再点取消`"
            @click="toggleTagFilter(t.id)"
            @keydown.enter.prevent="toggleTagFilter(t.id)"
            @keydown.space.prevent="toggleTagFilter(t.id)"
          >
            <svg class="grp-ico"
              :style="tagStyle(t)" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
                <path d="M8 2.2 13.8 5.4 8 8.6 2.2 5.4z" />
                <path d="M2.2 8.2 8 11.4l5.8-3.2" />
                <path d="M2.2 11 8 14.2l5.8-3.2" />
              </svg>
            <span class="cat-name">{{ t.name }}</span>
            <span class="n">{{ t.enabledCount }}/{{ t.count }}</span>
            <span
              class="switch sm"
              :class="{ on: groupState(t) === 'on', mixed: groupState(t) === 'mixed' }"
              :title="
                groupState(t) === 'on'
                  ? `全部停用「${t.name}」里的 ${t.count} 个 MOD`
                  : `全部启用「${t.name}」里的 ${t.count} 个 MOD`
              "
              @click.stop="switchGroup(t)"
            />
            <button
              class="cat-x cat-edit"
              type="button"
              :title="`管理 MOD 组「${t.name}」：改名 / 勾选成员 / 删除`"
              :aria-label="`管理 MOD 组 ${t.name}`"
              @click.stop="openMemberDialog('group', t)"
            >
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                  <path d="M10.8 2.8 13.2 5.2 5.6 12.8 2.8 13.2 3.2 10.4z" />
                </svg>
            </button>
          </div>
          <input
            v-model="sidebarGroupDraft"
            class="cat-input tag-input-side"
            type="text"
            placeholder="新 MOD 组名，回车创建"
            spellcheck="false"
            @keydown.enter.prevent="createSidebarGroup"
          />
        </template>
      </aside>

      <!-- 中：列表 -->
      <section class="list-pane">
        <div class="list-search">
          <label class="search-box">
            <span class="search-ico" aria-hidden="true">⌕</span>
            <input
              v-model="q"
              type="search"
              placeholder="Search mods… 名字 / 作者 / 备注"
              :title="`快捷键：↑↓ 选择 · 空格 启停 · Delete 卸载 · ${shortcut('selectAll')} 全选 · Esc 退出多选`"
              spellcheck="false"
            />
          </label>
          <label class="sort-pick" title="只改变列表显示顺序，不影响冲突胜负（冲突由「覆盖规则」控制）">
            <span>SORT</span>
            <select :value="sortMode" @change="setSortMode(($event.target as HTMLSelectElement).value as SortMode)">
              <option value="order">手动顺序</option>
              <option value="name">名称 A→Z</option>
              <option value="name-desc">名称 Z→A</option>
              <option value="time-desc">最近安装优先</option>
              <option value="time-asc">最早安装优先</option>
            </select>
          </label>
          <div class="search-actions">
            <button
              class="chip-btn"
              :class="{ on: selMode }"
              type="button"
              :disabled="!store.mods.length && !selMode"
              :title="selMode ? '退出多选模式（Esc）' : '多选：批量启用 / 停用 / 归类 / 加入 MOD 组'"
              @click="selMode ? exitSelMode() : enterSelMode()"
            >
              {{ selMode ? '退出多选' : '多选' }}
            </button>
            <button
              class="chip-btn"
              type="button"
              :disabled="bulkBusy || !canEnableAll"
              :title="'启用当前筛选结果里的全部 MOD'"
              @click="setAllFiltered(true)"
            >
              全部启用
            </button>
            <button
              class="chip-btn"
              type="button"
              :disabled="bulkBusy || !canDisableAll"
              title="停用当前筛选出的全部 MOD"
              @click="setAllFiltered(false)"
            >
              全部停用
            </button>
            <button
              class="chip-btn"
              type="button"
              title="新建分割线 = 新建分类：插入分组分割线，线下的 MOD 自动归入该分类"
              @click="openDividerDialog(selected)"
            >
              ＋ 分割线
            </button>
            <button
              class="chip-btn scan"
              type="button"
              :disabled="scanBusy"
              title="重扫 MOD 库目录，找回孤儿目录 / 失效记录"
              @click="runRescan(false)"
            >
              {{ scanBusy ? '扫描中…' : '扫描磁盘' }}
            </button>
          </div>
        </div>

        <!-- 非手动顺序时提示：排序只是看的方式，拖动需要回到手动顺序（分割线只在手动顺序显示） -->
        <div v-if="!sortingByLoadOrder" class="view-note">
          当前按{{ sortMode === 'name' ? '名称 A→Z' : sortMode === 'name-desc' ? '名称 Z→A' : sortMode === 'time-desc' ? '最近安装' : '最早安装' }}显示 ——
          这只改变查看顺序，分割线暂不显示；冲突胜负由「覆盖规则」控制，与排序无关。
          <button class="link" type="button" @click="setSortMode('order')">切回手动顺序</button>
          可拖拽整理列表。
        </div>
        <div class="tag-bar">
          <span class="tag-bar-label">
            <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
              <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
              <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
            </svg>
            MOD组
          </span>
          <div
            v-for="t in store.tags"
            :key="t.id"
            class="group"
            :class="{ mixed: groupState(t) === 'mixed', on: tagFilters.includes(t.id) }"
          >
            <button
              class="group-name"
              type="button"
              :title="`点击多选筛选 MOD 组「${t.name}」，再点取消`"
              @click="toggleTagFilter(t.id)"
            >
              <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" aria-hidden="true">
                <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
                <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
              </svg>
              {{ t.name }}
              <span class="tag-count">{{ t.enabledCount }}/{{ t.count }}</span>
            </button>
            <button
              class="group-edit"
              type="button"
              :title="`管理「${t.name}」成员：勾选批量加入/移出`"
              :aria-label="`管理 MOD 组 ${t.name}`"
              @click.stop="openMemberDialog('group', t)"
            >
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M10.8 2.8 13.2 5.2 5.6 12.8 2.8 13.2 3.2 10.4z" />
              </svg>
            </button>
            <span
              class="switch sm"
              :class="{ on: groupState(t) === 'on', mixed: groupState(t) === 'mixed' }"
              :title="
                groupState(t) === 'on'
                  ? `全部停用「${t.name}」里的 ${t.count} 个 MOD`
                  : `全部启用「${t.name}」里的 ${t.count} 个 MOD`
              "
              @click.stop="switchGroup(t)"
            />
          </div>
          <button
            class="tag-add"
            type="button"
            title="新建 MOD 组并勾选成员"
            @click="openMemberDialog('group', null)"
          >
            ＋ 组
          </button>
        </div>

        <!-- 多选操作条：勾选后才有意义，所以只在多选模式下出现 -->
        <div v-if="selMode" class="bulk-bar">
          <span class="bulk-count">已选 {{ picked.length }} 个</span>
          <button class="btn ghost sm" type="button" :disabled="!picked.length" @click="bulkToggle(true)">
            启用
          </button>
          <button class="btn ghost sm" type="button" :disabled="!picked.length" @click="bulkToggle(false)">
            停用
          </button>
          <span class="bulk-sep" />
          <select v-model="bulkCat" class="bulk-select" title="批量归类">
            <option value="">未分类</option>
            <option v-for="c in store.categories" :key="c.id" :value="c.id">{{ c.name }}</option>
          </select>
          <button class="btn ghost sm" type="button" :disabled="!picked.length" @click="bulkApplyCategory">
            归类
          </button>
          <span class="bulk-sep" />
          <select v-model="bulkGroup" class="bulk-select" title="批量加进 MOD 组">
            <option value="">选 MOD组…</option>
            <option v-for="g in store.tags" :key="g.id" :value="g.id">{{ g.name }}</option>
          </select>
          <button class="btn ghost sm" type="button" :disabled="!picked.length || !bulkGroup" @click="bulkApplyGroup">
            加入组
          </button>
          <span class="bulk-sep" />
          <button class="btn ghost sm" type="button" @click="picked = []">清空</button>
        </div>

        <div class="list-head">
          <span class="col-drag" title="按住拖动调整列表顺序（只改展示顺序）">拖动</span>
          <span class="col-cover" aria-hidden="true" />
          <span class="col-name">MOD</span>
          <span class="col-cat" title="MOD 分类（左侧可新建/重命名）">分类</span>
          <span class="col-tags" title="标签：用于归类与筛选（与 MOD 组是两套独立数据）">
            <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
              <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
              <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
            </svg>
            标签
            <button
              class="th-manage"
              type="button"
              title="管理标签：左侧栏切到「标签」页"
              aria-label="管理标签"
              @click.stop="openTagManager('tags')"
            >
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z" />
                <path d="M8 1.8v1.5M8 12.7v1.5M1.8 8h1.5M12.7 8h1.5M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1" />
              </svg>
            </button>
          </span>
          <span class="col-group" title="MOD 组：整组启用 / 停用；一个 MOD 可属于多个组">
            <svg class="grp-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
              <path d="M8 2.2 13.8 5.4 8 8.6 2.2 5.4z" />
              <path d="M2.2 8.2 8 11.4l5.8-3.2" />
              <path d="M2.2 11 8 14.2l5.8-3.2" />
            </svg>
            MOD组
            <button
              class="th-manage"
              type="button"
              title="管理 MOD 组：左侧栏切到「MOD组」页"
              aria-label="管理 MOD 组"
              @click.stop="openTagManager('groups')"
            >
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z" />
                <path d="M8 1.8v1.5M8 12.7v1.5M1.8 8h1.5M12.7 8h1.5M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1" />
              </svg>
            </button>
          </span>
          <span class="col-ov" title="覆盖选项：覆盖 / 被覆盖数量，点击设置谁覆盖谁">覆盖</span>
          <span class="col-conf" title="路径冲突：由「覆盖规则」决定谁覆盖谁">冲突</span>
          <span class="col-up" title="列表上移">上移</span>
          <span class="col-down" title="列表下移">下移</span>
          <span class="col-on" title="启用 / 停用">启用</span>
        </div>
        <!-- 空态分场景：库空 / 搜索无结果 / 标签筛选空 / 分类空 说的是四件事 -->
        <div v-if="!filtered.length" class="empty">
          <template v-if="!store.mods.length">
            还没有 MOD。
            <p class="empty-sub">
              点右上角「安装 MOD」一次导入多个压缩包（zip / 7z / rar，也可以直接拖进窗口），
              或从 N 网链接安装。装完点右上角「部署」后才会生效。
            </p>
          </template>
          <template v-else-if="q.trim()">
            没有匹配「{{ q.trim() }}」的 MOD
            <p class="empty-sub">
              搜索会查名字、作者与备注。共 {{ store.mods.length }} 个 MOD，
              <button class="link" type="button" @click="q = ''">清空搜索</button>
            </p>
          </template>
          <template v-else-if="labelFilters.length">
            所选标签下还没有 MOD
            <p class="empty-sub">
              在详情里点标签可以把 MOD 打上标签，或在左侧栏「标签」里勾选成员。
            </p>
          </template>
          <template v-else-if="tagFilters.length">
            所选 MOD 组里还没有 MOD
            <p class="empty-sub">
              在详情里点 MOD 组可以把 MOD 加进组，或在左侧栏「MOD组」里勾选成员。
            </p>
          </template>
          <template v-else>
            这个分类下还没有 MOD
            <p class="empty-sub">
              把 MOD 拖到左侧分类上即可归类，或在详情里改分类。
            </p>
          </template>
        </div>
        <div
          ref="rowsEl"
          class="rows-scroll"
          role="listbox"
          tabindex="0"
          aria-label="MOD 列表"
          :aria-activedescendant="selectedId ? 'mod-row-' + selectedId : undefined"
          @scroll.passive="onRowsScroll"
          @keydown="onListKey"
          @contextmenu.prevent="openBgCtx($event)"
        >
        <div v-if="virtualOn && vStart > 0" class="v-pad" :style="{ height: vStart * ROW_H + 'px' }" />
        <template v-for="it in shownRows" :key="it.id">
          <!-- 分割线：醒目的分组标题，不参与启用/冲突/部署 -->
          <div
            v-if="it.kind === 'divider'"
            :data-idx="it._idx"
            :data-id="it.id"
            class="row divider-row"
            :class="{
              'sec-l2': it._level === 2,
              collapsed: it._collapsed,
              dragging: dragging && dragId === it.id,
              'drop-before': dragging && dropTarget?.id === it.id && !dropTarget.after,
              'drop-after': dragging && dropTarget?.id === it.id && dropTarget.after,
            }"
            :style="secStyle(it._color)"
            @contextmenu.prevent.stop="openCtx($event, it)"
            @pointerdown="onRowPointerDown($event, it)"
            @dblclick="openDividerRename(it)"
          >
            <button
              class="divider-act divider-toggle"
              type="button"
              :title="it._collapsed ? '展开本组 MOD' : '收起本组 MOD'"
              :aria-label="it._collapsed ? '展开分割线' : '收起分割线'"
              :aria-expanded="!it._collapsed"
              @click.stop="toggleCollapse(it)"
              @pointerdown.stop
              @dblclick.stop.prevent
            >
              {{ it._collapsed ? '▸' : '▾' }}
            </button>
            <span class="grip" title="按住拖动调整分割线位置（分割线就是分类，拖到哪段就归哪个分类）">⋮⋮</span>
            <span class="divider-rule" aria-hidden="true" />
            <span
              class="divider-lv"
              :class="it._level === 2 ? 'lv2' : 'lv1'"
              :title="it._level === 2 ? '二级分割线（二级分类）' : '一级分割线（一级分类）'"
              aria-hidden="true"
            >
              <svg v-if="it._level === 2" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                <path d="M4.6 2.8v6a3 3 0 0 0 3 3h5.2" />
                <path d="M10.6 9.3 12.9 11.8 10.6 14.3" />
              </svg>
              <svg v-else viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                <path d="M8 2.3 13.8 5.2 8 8.1 2.2 5.2z" />
                <path d="M2.2 8.1 8 11l5.8-2.9" />
                <path d="M2.2 11 8 13.9l5.8-2.9" />
              </svg>
            </span>
            <span class="divider-title" :title="it.name">{{ it.name }}</span>
            <span v-if="it._collapsed" class="divider-muted">已收起</span>
            <span class="divider-rule" aria-hidden="true" />
            <button
              class="divider-act"
              type="button"
              title="重命名分割线"
              aria-label="重命名分割线"
              @click.stop="openDividerRename(it)"
              @pointerdown.stop
              @dblclick.stop
            >
              ✎
            </button>
            <button
              class="divider-act danger"
              type="button"
              title="删除分割线"
              aria-label="删除分割线"
              @click.stop="removeDivider(it)"
              @pointerdown.stop
              @dblclick.stop
            >
              ✕
            </button>
          </div>
          <div
            v-else
            :id="'mod-row-' + it.id"
            :data-idx="it._idx"
            :data-id="it.id"
            role="option"
            :aria-selected="it.id === selectedId"
            class="row"
            :class="{
              on: it.id === selectedId,
              picked: picked.includes(it.id),
              off: !it.enabled,
              'mod-in-sec': !!it._sec,
              'sec-first': it._sec?.first,
              'sec-last': it._sec?.last,
              'sec-l2': it._sec?.level === 2,
              dragging: dragging && dragId === it.id,
              'drop-before': dragging && dropTarget?.id === it.id && !dropTarget.after,
              'drop-after': dragging && dropTarget?.id === it.id && dropTarget.after,
            }"
            :style="it._sec ? secStyle(it._sec.color) : undefined"
            @click="onRowPick(it, it._idx, $event)"
            @contextmenu.prevent.stop="openCtx($event, it)"
            @pointerdown="onRowPointerDown($event, it)"
          >
            <span
              v-if="selMode"
              class="pick"
              :class="{ on: picked.includes(it.id) }"
              :title="picked.includes(it.id) ? '取消勾选' : '勾选'"
              :aria-label="picked.includes(it.id) ? '取消勾选' : '勾选'"
              >{{ picked.includes(it.id) ? '✓' : '' }}</span
            >
            <span v-else class="grip" title="按住拖动调整列表顺序（整行都可以拖）">⋮⋮</span>
            <span class="col-cover">
              <span
                class="cover"
                :class="{ 'has-img': !!thumbOf(it.id) }"
                :style="coverStyle(it)"
                aria-hidden="true"
              >
                <img v-if="thumbOf(it.id)" :src="thumbOf(it.id)" alt="" draggable="false" />
                <span v-else class="cover-mono">{{ coverMono(it.name) }}</span>
              </span>
            </span>
            <span class="col-name">
              <span class="nm-row">
                <span class="nm" :title="shownName(it) === it.name ? it.name : `原名：${it.name}`">{{
                  shownName(it)
                }}</span>
                <span v-if="it.empty" class="tag-empty">空占位</span>
              </span>
              <span class="meta-row">
                <span v-if="it.version" class="ver">v{{ it.version }}</span>
                <span v-if="it.author" class="author">{{ it.author }}</span>
              </span>
            </span>
            <span
              class="col-cat"
              :class="{ none: !it.categoryId }"
              :title="`分类：${categoryNameOf(it)}`"
            >
              {{ categoryNameOf(it) }}
            </span>
            <span
              class="col-tags"
              :title="it.labels.length ? `标签：${it.labels.map((l) => l.name).join(' / ')}` : '还没有标签'"
            >
              <span v-if="!it.labels.length" class="tag-none">—</span>
              <template v-else>
                <span
                  v-for="l in it.labels.slice(0, 2)"
                  :key="l.id"
                  class="tag-chip tg"
                  :style="tagStyle(l)"
                >
                  <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
                    <path d="M2.2 2.2h5.1l6.5 6.5-5.1 5.1-6.5-6.5V2.2z" />
                    <circle cx="5.1" cy="5.1" r="1" fill="currentColor" stroke="none" />
                  </svg>
                  <span class="tag-chip-name">{{ l.name }}</span>
                </span>
                <span v-if="it.labels.length > 2" class="tag-more">+{{ it.labels.length - 2 }}</span>
              </template>
            </span>
            <span
              class="col-group"
              :title="it.tags.length ? `MOD 组：${it.tags.map((t) => t.name).join(' / ')}` : '还没有加入 MOD 组'"
            >
              <span v-if="!it.tags.length" class="tag-none">—</span>
              <template v-else>
                <span
                  v-for="t in it.tags.slice(0, 2)"
                  :key="t.id"
                  class="tag-chip tg"
                  :style="tagStyle(t)"
                >
                  <svg class="grp-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true">
                    <path d="M8 2.2 13.8 5.4 8 8.6 2.2 5.4z" />
                    <path d="M2.2 8.2 8 11.4l5.8-3.2" />
                    <path d="M2.2 11 8 14.2l5.8-3.2" />
                  </svg>
                  <span class="tag-chip-name">{{ t.name }}</span>
                </span>
                <span v-if="it.tags.length > 2" class="tag-more">+{{ it.tags.length - 2 }}</span>
              </template>
            </span>
            <span class="col-ov">
              <button
                class="ov-btn"
                :class="{ on: it.overrideOut || it.overrideIn }"
                type="button"
                :title="`覆盖选项：覆盖 ${it.overrideOut} 个 / 被 ${it.overrideIn} 个覆盖 · 点击设置谁覆盖谁`"
                :aria-label="`设置 ${it.name} 的覆盖选项`"
                @click.stop="openOverride(it)"
              >
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                  <path d="M3 5.2h9.4M10.1 2.8 12.5 5.2 10.1 7.6" />
                  <path d="M13 10.8H3.6M5.9 8.4 3.5 10.8l2.4 2.4" />
                </svg>
                <span v-if="it.overrideOut || it.overrideIn" class="ov-count">
                  {{ it.overrideOut }}/{{ it.overrideIn }}
                </span>
                <span v-else class="ov-none">—</span>
              </button>
            </span>
            <span class="col-conf">
              <button
                v-if="it.overwrites || it.overwrittenBy"
                class="conf-btn"
                type="button"
                :title="`查看与这个 MOD 相关的冲突：覆盖其它 MOD 的 ${it.overwrites} 个同路径文件，自己的 ${it.overwrittenBy} 个文件被覆盖`"
                @click.stop="openConflicts(it.id)"
              >
                <span v-if="it.overwrites" class="pill win" title="这个 MOD 胜出：覆盖了别的 MOD 的同路径文件">
                  覆盖 {{ it.overwrites }}
                </span>
                <span
                  v-if="it.overwrittenBy"
                  class="pill danger"
                  title="这个 MOD 的同路径文件被别的 MOD 覆盖（实际不生效）"
                >
                  被覆盖 {{ it.overwrittenBy }}
                </span>
              </button>
              <span v-else class="muted">—</span>
              <span
                v-if="it.enabled && !it.empty && it.fileCount > 0 && it.overwrittenBy >= it.fileCount"
                class="pill ov-all"
                title="所有文件都被其它 MOD 覆盖，实际完全不生效；可在右键「覆盖选项」里调整谁覆盖谁"
              >
                全被覆盖
              </span>
            </span>
            <span class="col-up">
              <button class="mini" type="button" title="列表上移" aria-label="上移" @click.stop="move(it.id, -1)">↑</button>
            </span>
            <span class="col-down">
              <button class="mini" type="button" title="列表下移" aria-label="下移" @click.stop="move(it.id, 1)">↓</button>
            </span>
            <span class="col-on">
              <span
                class="switch"
                :class="{ on: it.enabled }"
                role="switch"
                :aria-checked="it.enabled"
                :aria-label="`启用 ${it.name}`"
                tabindex="0"
                @click.stop="toggle(it)"
                @keydown.space.prevent.stop="toggle(it)"
                @keydown.enter.prevent.stop="toggle(it)"
              />
            </span>
          </div>
        </template>
        <div v-if="virtualOn" class="v-pad" :style="{ height: (filtered.length - vEnd) * ROW_H + 'px' }" />
        </div>
      </section>

      <!-- 右：详情 -->
      <aside class="detail-pane">
        <div v-if="selMode" class="d-pick">
          <div class="d-empty-title">多选模式 · 已选 {{ picked.length }} 个</div>
          <p class="d-empty-sub">
            勾选左侧行（Shift 可连选），用列表上方的批量条统一操作：启用 / 停用 / 归类 / 加入组。
          </p>
          <div class="d-pick-stat">
            启用 {{ pickedOn }} · 停用 {{ picked.length - pickedOn }}
          </div>
          <button class="mini" type="button" @click="exitSelMode">退出多选</button>
        </div>
        <template v-else-if="selected">
          <div
            class="d-hero"
            :style="coverStyle(selected)"
            :class="{ off: !selected.enabled, 'has-img': !!thumbOf(selected.id) }"
          >
            <img
              v-if="thumbOf(selected.id)"
              class="d-hero-img"
              :src="thumbOf(selected.id)"
              alt=""
              draggable="false"
            />
            <div v-else class="d-hero-art" aria-hidden="true">
              <span class="cover-mono">{{ coverMono(selected.name) }}</span>
            </div>
            <span class="d-hero-badge" :class="{ on: selected.enabled }">
              {{ selected.enabled ? '已启用' : '已停用' }}
            </span>
            <span class="d-hero-cat">{{ categoryNameOf(selected) }}</span>
          </div>
          <div class="d-scroll">
          <div class="d-title">
            <span class="d-name">{{ shownName(selected) }}</span>
            <button class="mini" type="button" title="改别名/名称/版本/作者/来源/备注" @click="openEdit">
              编辑
            </button>
          </div>
          <div v-if="(selected.alias ?? '').trim()" class="d-orig">
            原名：{{ selected.name }}
          </div>
          <div class="d-meta">
            <span class="pill">{{ selected.empty ? '空占位' : '已装文件' }}</span>
            <span class="muted">{{ selected.installKind === 'hardlink' ? '硬链接' : '复制替换' }}</span>
            <span v-if="selected.fileCount" class="muted">{{ selected.fileCount }} 文件 · {{ kb(selected.bytes) }}</span>
          </div>
          <div
            v-if="selected.version || selected.author || selected.sourceUrl || selected.notes || nexusModPageOf(selected)"
            class="d-meta2"
          >
            <span v-if="selected.version" class="pill">v{{ selected.version }}</span>
            <span v-if="selected.author" class="muted">{{ selected.author }}</span>
            <button
              v-if="selected.sourceUrl"
              class="link"
              type="button"
              title="在浏览器里打开来源页"
              @click="openUrl(selected.sourceUrl)"
            >
              来源页
            </button>
            <button
              v-if="nexusModPageOf(selected)"
              class="link nx-page-link"
              type="button"
              title="在浏览器打开 N 网 MOD 下载页"
              @click="openUrl(nexusModPageOf(selected))"
            >
              N 网下载页 ↗
            </button>
            <p v-if="selected.notes" class="d-notes">{{ selected.notes }}</p>
          </div>
          <div class="d-row">
            <span class="k">生效</span>
            <span class="v">
              <span class="switch" :class="{ on: selected.enabled }" @click="toggle(selected)" />
              <span class="sw-label">{{ selected.enabled ? '已启用' : '已停用' }}</span>
              <span class="muted nowrap">
                · 游戏目录 {{ selected.deployedFiles }} / {{ selected.fileCount }}
              </span>
            </span>
          </div>
          <p class="d-hint">
            列表顺序只是整理，不影响冲突胜负；冲突由「覆盖规则」决定（同路径文件用谁）。
          </p>
          <template v-if="selected.empty">
            <div class="d-hint">空占位：不部署任何文件，用来给手改文件留容器。</div>
          </template>
          <template v-else>
            <div class="d-tree-head">
              <button
                class="tree-toggle"
                type="button"
                :aria-expanded="treeOpen"
                @click="treeOpen = !treeOpen"
              >
                {{ treeOpen ? '▾' : '▸' }} 文件 · {{ selectedFileCount }}
                <span v-if="conflictInSel" class="tree-legend">含冲突 {{ conflictInSel }}</span>
              </button>
              <input
                v-if="treeOpen"
                v-model="treeQ"
                class="tree-q"
                type="search"
                placeholder="筛路径"
                spellcheck="false"
              />
            </div>
            <template v-if="treeOpen">
              <div class="tree mono">
                <div
                  v-for="f in treeShown"
                  :key="f.rel"
                  class="tree-row"
                  :class="{ hit: f.rel === treeFocus, conf: conflictedRels.has(f.rel) }"
                  :title="conflictedRels.has(f.rel) ? '这个文件有别的 MOD 也提供（存在覆盖）' : f.rel"
                >
                  <span class="tree-rel">{{ f.rel }}</span>
                  <span class="tree-size">{{ kb(f.size) }}</span>
                </div>
                <div v-if="!treeShown.length && treeQ" class="tree-more">没匹配到文件</div>
                <div v-else-if="!tree.length" class="tree-more">（正在读取…）</div>
              </div>
              <p v-if="conflictInSel" class="tree-legend-line">
                橙色路径 = 有别的 MOD 也提供同一个文件（会互相覆盖）
              </p>
            </template>
          </template>
          <div class="d-row">
            <span class="k">依赖</span>
            <span class="v wrap">
              <span v-if="!requires.length" class="muted nowrap">未声明</span>
              <button
                v-for="r in requires"
                :key="r.name"
                class="pill req-pill"
                :class="{ danger: r.inLibrary && !r.enabled, warn: !r.inLibrary }"
                type="button"
                :title="
                  r.inLibrary
                    ? r.enabled
                      ? '已装且启用 · 点一下跳到它'
                      : '已装但被停用 · 点一下跳到它'
                    : '库里没有（可能是框架或手动安装）'
                "
                @click="r.inLibrary && jumpToModByName(r.name)"
              >
                {{ r.name }}
              </button>
              <button class="mini" type="button" @click="openRequire">设置…</button>
              <button
                v-if="hasNexusSource(selected)"
                class="mini"
                type="button"
                title="通过 N 网公开 GraphQL 读取 Requirements 列表（不需要 API key）"
                @click="openNexusReq(selected)"
              >
                从 N 网获取
              </button>
            </span>
          </div>
          <div v-if="selUsedBy.length" class="d-row vtop">
            <span class="k">被依赖</span>
            <span class="v wrap">
              <button
                v-for="u in selUsedBy"
                :key="u.id"
                class="pill req-pill"
                :class="{ danger: !u.enabled }"
                type="button"
                :title="u.enabled ? '点一下跳到它' : '依赖我的 MOD 当前被停用 · 点一下跳到它'"
                @click="jumpToModId(u.id)"
              >
                {{ u.name }}
              </button>
            </span>
          </div>
          <div class="d-row vtop">
            <span class="k">冲突关系</span>
            <span class="v wrap">
              <span v-if="!selRelations.covers.length && !selRelations.coveredBy.length" class="muted nowrap">
                没有同路径冲突
              </span>
              <button
                v-for="r in selRelations.covers"
                :key="'c' + r.modId"
                class="pill rel-pill win"
                type="button"
                :title="`我覆盖 ${r.name} 的 ${r.count} 个同路径文件 · 点一下跳到它`"
                @click="jumpToModId(r.modId)"
              >
                我覆盖 {{ r.name }} <span class="rel-pill-n">×{{ r.count }}</span>
              </button>
              <button
                v-for="r in selRelations.coveredBy"
                :key="'b' + r.modId"
                class="pill rel-pill lose"
                type="button"
                :title="`${r.name} 覆盖我的 ${r.count} 个同路径文件 · 点一下跳到它`"
                @click="jumpToModId(r.modId)"
              >
                被 {{ r.name }} 覆盖 <span class="rel-pill-n">×{{ r.count }}</span>
              </button>
              <button class="mini" type="button" @click="openConflicts(selected.id)">查看冲突…</button>
            </span>
          </div>
          <div class="d-row">
            <span class="k">覆盖规则</span>
            <span class="v">
              <span class="muted nowrap">
                覆盖 {{ selected.overrideOut }} 个 · 被 {{ selected.overrideIn }} 个覆盖
              </span>
              <button class="mini" type="button" @click="openOverride(selected)">设置…</button>
            </span>
          </div>
          <div class="d-row">
            <span class="k">分类</span>
            <select class="d-select" :value="selected.categoryId ?? ''" @change="changeCategory">
              <option value="">未分类</option>
              <option v-for="c in store.categories" :key="c.id" :value="c.id">{{ c.name }}</option>
            </select>
          </div>
          <div class="d-row vtop">
            <span class="k">标签</span>
            <span class="v wrap">
              <span v-if="!store.labels.length" class="muted nowrap">在左侧栏「标签」里新建</span>
              <button
                v-for="l in store.labels"
                :key="l.id"
                class="tag-pick"
                :class="{ on: selected.labels.some((x) => x.id === l.id) }"
                type="button"
                @click="toggleModLabel(l.id)"
              >
                {{ l.name }}
              </button>
            </span>
          </div>
          <div class="d-row vtop">
            <span class="k">MOD组</span>
            <span class="v wrap">
              <span v-if="!store.tags.length" class="muted nowrap">在左侧栏「MOD组」里新建</span>
              <button
                v-for="t in store.tags"
                :key="t.id"
                class="tag-pick"
                :class="{ on: selected.tags.some((x) => x.id === t.id) }"
                type="button"
                @click="toggleModTag(t.id)"
              >
                {{ t.name }}
              </button>
            </span>
          </div>
          </div>

          <div class="d-foot">
            <button
              v-if="selected.sourceUrl"
              class="d-cta"
              type="button"
              title="在浏览器里打开来源页"
              @click="openUrl(selected.sourceUrl)"
            >
              在 Nexus 查看 <span aria-hidden="true">↗</span>
            </button>
            <button
              v-else-if="selected.stagingDir"
              class="d-cta"
              type="button"
              title="在系统文件管理器中打开这个 MOD 的库目录"
              @click="openModDir(selected)"
            >
              打开库目录 <span aria-hidden="true">↗</span>
            </button>
            <div class="d-foot-row">
              <button
                v-if="selected.sourceUrl && selected.stagingDir"
                class="mini"
                type="button"
                title="在系统文件管理器中打开这个 MOD 的库目录"
                @click="openModDir(selected)"
              >
                打开库目录
              </button>
              <button
                v-if="selected.empty"
                class="mini danger"
                type="button"
                @click="selected && remove(selected)"
              >
                删除
              </button>
              <button
                v-else
                class="mini danger"
                type="button"
                :disabled="busy === 'uninstall'"
                @click="askUninstall"
              >
                {{ busy === 'uninstall' ? '卸载中…' : '卸载' }}
              </button>
            </div>
          </div>
        </template>
        <div v-else class="d-empty">
          <div class="d-empty-title">选一个 MOD 看详情</div>
          <p class="d-empty-sub">
            点左边任意一行即可。这里会显示它的文件清单、所属 MOD组与覆盖规则。
          </p>
        </div>

      </aside>
    </div>

    <!-- 右键菜单：MOD / 分割线 / 列表空白处 -->
    <Teleport to="body">
      <div v-if="ctx" class="ctx-scrim" @click="closeCtx" @contextmenu.prevent="closeCtx" />
      <div v-if="ctx" class="ctx-menu" :style="{ left: ctx.x + 'px', top: ctx.y + 'px' }">
        <template v-if="!ctx.mod">
          <button class="ctx-item" type="button" @click="openEmptyDialog">新建空 MOD…</button>
          <button class="ctx-item" type="button" @click="openDividerDialog(null)">添加分割线…</button>
        </template>
        <template v-else-if="ctx.mod.kind === 'divider'">
          <button class="ctx-item" type="button" @click="ctxRenameDivider">重命名分割线…</button>
          <button class="ctx-item" type="button" @click="ctxAddDivider">在下方添加分割线…</button>
          <div class="ctx-sep" />
          <button class="ctx-item danger" type="button" @click="ctxDeleteDivider">删除分割线</button>
        </template>
        <template v-else>
          <button class="ctx-item" type="button" @click="ctxOpenOverride">
            覆盖选项…
            <span v-if="ctx.mod.overrideOut || ctx.mod.overrideIn" class="ctx-hint">
              {{ ctx.mod.overrideOut }}/{{ ctx.mod.overrideIn }}
            </span>
          </button>
          <button class="ctx-item" type="button" @click="ctxToggleEnable">
            {{ ctx.mod.enabled ? '停用' : '启用' }}
          </button>
          <button v-if="nexusModPageOf(ctx.mod)" class="ctx-item" type="button" @click="ctxOpenNexusPage">
            打开 N 网下载页
          </button>
          <button
            v-if="hasNexusSource(ctx.mod)"
            class="ctx-item"
            type="button"
            @click="ctxOpenNexusReq"
          >
            从 N 网获取依赖…
          </button>
          <button v-if="ctx.mod.stagingDir" class="ctx-item" type="button" @click="ctxOpenModDir">
            打开库目录
          </button>
          <div class="ctx-sep" />
          <button class="ctx-item" type="button" @click="openEmptyDialog">新建空 MOD…</button>
          <button class="ctx-item" type="button" @click="ctxAddDivider">在下方添加分割线…</button>
          <div class="ctx-sep" />
          <button class="ctx-item danger" type="button" @click="ctxAskUninstall">卸载…</button>
        </template>
      </div>
    </Teleport>

    <!-- 新建空 MOD（入口在列表/行右键菜单） -->
    <Modal :open="emptyOpen" :layer="60" title="新建空 MOD" @close="emptyOpen = false">
      <p class="dlg-hint">空 MOD 不包含任何文件，用来给手改文件留容器或占位。</p>
      <div class="edit-form">
        <label class="fld">
          <span>名称</span>
          <input
            v-model="newEmptyName"
            type="text"
            placeholder="例如：我的补丁"
            spellcheck="false"
            @keydown.enter.prevent="createEmpty"
          />
        </label>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="emptyOpen = false">取消</button>
        <button class="btn primary" type="button" :disabled="!newEmptyName.trim()" @click="createEmpty">
          创建
        </button>
      </template>
    </Modal>

    <!-- 列表分割线（新增 / 重命名） -->
    <Modal
      :open="dividerOpen"
      :layer="60"
      :title="dividerEdit ? '重命名分割线' : '添加分割线'"
      @close="dividerOpen = false"
    >
      <p class="dlg-hint">
        新建分割线 = 新建分类：分割线下的 MOD 自动归入该分类，并用该分类的颜色底框框住；
        不参与启用、部署与冲突。选了所属一级分割线即为二级分割线（只显示自己的名称，带层级图标）。
      </p>
      <div class="edit-form">
        <label class="fld">
          <span>标题</span>
          <input
            v-model="dividerTitle"
            type="text"
            placeholder="例如：前置框架 / 画面与美术 / 正在试用"
            spellcheck="false"
            @keydown.enter.prevent="saveDivider"
          />
        </label>
        <label v-if="!dividerEdit" class="fld">
          <span>所属一级分割线（可选；选了就是二级分割线）</span>
          <select v-model="dividerParent">
            <option value="">无（一级分割线）</option>
            <option v-for="c in topCategories" :key="c.id" :value="c.id">{{ c.name }}</option>
          </select>
        </label>
      </div>
      <p v-if="!dividerEdit && dividerAfter" class="dlg-hint">将插入在所选行下方，其后的 MOD 自动归入这个分类。</p>
      <template #foot>
        <button class="btn ghost" type="button" @click="dividerOpen = false">取消</button>
        <button
          class="btn primary"
          type="button"
          :disabled="dividerSaving || !dividerTitle.trim()"
          @click="saveDivider"
        >
          {{ dividerSaving ? '保存中…' : dividerEdit ? '保存' : '添加' }}
        </button>
      </template>
    </Modal>

    <!-- MOD 组 / 标签 管理：勾选一批 MOD 批量加入/移出 -->
    <Modal
      :open="memberOpen"
      wide
      :layer="60"
      :title="memberEdit ? `${memberNoun} · ${memberEdit.name}` : `新建${memberNoun}`"
      @close="memberOpen = false"
    >
      <p class="dlg-hint">
        {{
          memberKind === 'group'
            ? '勾选要加入这个 MOD 组的 MOD（可搜索；已勾选的是当前成员，取消勾选即移出）。'
            : '勾选要打上这个标签的 MOD（可搜索；已勾选的是当前成员，取消勾选即移出）。标签只用于归类与筛选。'
        }}
      </p>
      <div class="edit-form">
        <label class="fld">
          <span>{{ memberKind === 'group' ? '组名' : '标签名' }}</span>
          <input
            v-model="memberName"
            type="text"
            :placeholder="memberKind === 'group' ? '例如：基础前置 / 画质 / 正在测试' : '例如：画面 / 玩法 / 待测试'"
            spellcheck="false"
          />
        </label>
      </div>
      <div class="grp-tools">
        <input
          v-model="memberQ"
          class="grp-search"
          type="search"
          placeholder="搜索 MOD 名字 / 作者 / 备注"
          spellcheck="false"
        />
        <span class="grp-count">已选 {{ memberPick.length }} / {{ store.mods.length }}</span>
        <button class="mini" type="button" @click="memberPickAll">全选当前</button>
        <button class="mini" type="button" @click="memberPick = []">清空</button>
      </div>
      <div class="grp-list">
        <div v-if="!memberCandidates.length" class="tree-more">没有匹配的 MOD</div>
        <button
          v-for="m in memberCandidates"
          :key="m.id"
          class="grp-row"
          :class="{ on: memberPick.includes(m.id) }"
          type="button"
          @click="toggleMemberPick(m.id)"
        >
          <span class="pick" :class="{ on: memberPick.includes(m.id) }">{{
            memberPick.includes(m.id) ? '✓' : ''
          }}</span>
          <span class="grp-name">{{ m.name }}</span>
          <span class="grp-cat">{{ categoryNameOf(m) }}</span>
          <span class="grp-state" :class="{ off: !m.enabled }">{{ m.enabled ? '启用中' : '已停用' }}</span>
        </button>
      </div>
      <template #foot>
        <button v-if="memberEdit" class="btn ghost grp-del" type="button" @click="deleteMemberDialog">
          删除该{{ memberKind === 'group' ? '组' : '标签' }}
        </button>
        <button class="btn ghost" type="button" @click="memberOpen = false">取消</button>
        <button
          class="btn primary"
          type="button"
          :disabled="memberSaving || !memberName.trim()"
          @click="saveMemberDialog"
        >
          {{ memberSaving ? '保存中…' : `保存（${memberPick.length} 个）` }}
        </button>
      </template>
    </Modal>

    <!-- N 网依赖列表（GraphQL v2 · Requirements） -->
    <Modal
      :open="nxReqOpen"
      wide
      :layer="60"
      :title="`N 网依赖 · ${nxReqTarget?.name ?? ''}`"
      @close="nxReqOpen = false"
    >
      <p class="dlg-hint">
        通过 N 网公开 GraphQL 读取这个 MOD 的 Requirements（不需要 API key）。勾选后写入本地「依赖声明」；
        未安装的依赖可点「加入下载列表」直接排队下载；前置框架统一从 N 网获取：点「N 网下载」自动安装
        （需 N 网 Premium 账号），免费账号点「N 网页面」到网页点 Mod Manager Download，下载完在下载列表安装即可识别。
      </p>
      <div v-if="nxReqLoading" class="tree-more">正在读取 N 网依赖列表…</div>
      <div v-else-if="nxReqError" class="warn-line">{{ nxReqError }}</div>
      <template v-else-if="nxReqData">
        <div v-if="!nxReqData.items.length" class="tree-more">N 网这个 MOD 没有列出任何依赖</div>
        <div v-else class="nxreq-list">
          <div
            v-for="it in nxReqData.items"
            :key="`${it.kind}:${it.name}`"
            class="nxreq-row"
            :class="{ on: nxReqPicked.includes(it.name) }"
            @click="toggleNxReqPick(it.name)"
          >
            <span class="pick" :class="{ on: nxReqPicked.includes(it.name) }">{{
              nxReqPicked.includes(it.name) ? '✓' : ''
            }}</span>
            <span class="nxreq-main">
              <span class="nxreq-name">{{ it.name }}</span>
              <span v-if="it.notes" class="nxreq-notes">{{ it.notes }}</span>
            </span>
            <span class="nxreq-badges">
              <span v-if="it.kind === 'dlc'" class="pill">DLC</span>
              <span v-else-if="it.kind === 'external'" class="pill">外链</span>
              <span v-else class="pill" :class="it.inLibrary ? (it.enabled ? 'ok' : 'warn') : 'danger'">
                {{ it.inLibrary ? (it.enabled ? '已在库' : '已装未启用') : '未安装' }}
              </span>
            </span>
            <span class="nxreq-actions">
              <template v-if="it.framework && it.canDownload && !it.inLibrary">
                <button
                  class="nxreq-dl"
                  type="button"
                  :disabled="!!nxReqBusyKey"
                  :title="`从 N 网下载安装前置框架 ${it.framework}（应用内直连需要 Premium 账号；免费账号请点右侧「N 网页面」）`"
                  @click.stop="queueNxFramework(it)"
                >
                  {{ nxReqBusyKey === `f${it.framework}` ? '安装中…' : 'N 网下载' }}
                </button>
                <button
                  v-if="it.pageUrl"
                  class="nxreq-link"
                  type="button"
                  :title="`打开 N 网页面手动下载 ${it.framework}（Mod Manager Download）`"
                  @click.stop="openReqPage(it)"
                >
                  N 网页面 ↗
                </button>
              </template>
              <template v-else-if="it.kind === 'mod' && it.modId && !it.inLibrary">
                <span v-if="depDlText(it)" class="pill" :class="depDownloadRow(it)?.status === 'error' ? 'danger' : 'ok'">
                  {{ depDlText(it) }}
                </span>
                <button
                  v-else
                  class="nxreq-dl"
                  type="button"
                  :disabled="!!nxReqBusyKey"
                  title="用 API key 直接下载该依赖（应用内直接下载需要 N 网 Premium 账号；免费账号请在网页点 Mod Manager Download）"
                  @click.stop="queueNexusDep(it)"
                >
                  {{ nxReqBusyKey === `m${it.modId}` ? '加入中…' : '加入下载列表' }}
                </button>
                <button
                  v-if="it.pageUrl"
                  class="nxreq-link"
                  type="button"
                  title="打开 N 网页面手动下载"
                  @click.stop="openReqPage(it)"
                >
                  N 网页面 ↗
                </button>
              </template>
              <template v-else-if="it.pageUrl && it.kind !== 'dlc'">
                <button
                  class="nxreq-link"
                  type="button"
                  title="打开依赖页面"
                  @click.stop="openReqPage(it)"
                >
                  打开页面 ↗
                </button>
              </template>
            </span>
          </div>
        </div>
      </template>
      <template #foot>
        <button
          v-if="nxReqError"
          class="btn ghost"
          type="button"
          @click="nxReqTarget && openNexusReq(nxReqTarget)"
        >
          重试
        </button>
        <button class="btn ghost" type="button" @click="nxReqOpen = false; openDownloads()">
          下载列表
        </button>
        <button class="btn ghost" type="button" @click="nxReqOpen = false">取消</button>
        <button
          class="btn primary"
          type="button"
          :disabled="!nxReqData || !nxReqPicked.length"
          @click="saveNexusReq"
        >
          写入依赖声明（{{ nxReqPicked.length }}）
        </button>
      </template>
    </Modal>

    <!-- 编辑 MOD 元数据 -->
    <Modal :open="editOpen" title="编辑 MOD 信息" @close="editOpen = false">
      <div class="edit-form">
        <label class="fld">
          <span>别名（列表里显示，留空则显示原名）</span>
          <input
            v-model="editForm.alias"
            type="text"
            placeholder="例如：夜之城画质补丁"
            spellcheck="false"
          />
        </label>
        <label class="fld">
          <span>原名称</span>
          <input v-model="editForm.name" type="text" spellcheck="false" />
        </label>
        <div class="fld-2">
          <label class="fld">
            <span>版本</span>
            <input v-model="editForm.version" type="text" placeholder="1.2.0" spellcheck="false" />
          </label>
          <label class="fld">
            <span>作者</span>
            <input v-model="editForm.author" type="text" spellcheck="false" />
          </label>
        </div>
        <label class="fld">
          <span>来源链接</span>
          <input v-model="editForm.sourceUrl" type="text" placeholder="https://www.nexusmods.com/..." spellcheck="false" />
        </label>
        <label class="fld">
          <span>备注</span>
          <textarea v-model="editForm.notes" rows="3" placeholder="版本要求、注意事项、冲突已知问题…" />
        </label>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="editOpen = false">取消</button>
        <button class="btn primary" type="button" @click="saveEdit">保存</button>
      </template>
    </Modal>

    <!-- 部署历史 -->
    <Modal :open="histOpen" wide :layer="60" title="部署历史" @close="histOpen = false">
      <p class="dlg-hint">
        每条部署都会记下当时的「启用集合 + 列表顺序」。出问题可以回到那一次，比手动一个个改回来可靠。
      </p>
      <div v-if="!hist.length" class="tree-more">还没有部署记录</div>
      <div v-for="h in hist" :key="h.id" class="scan-row">
        <span class="scan-name">{{ fmtTime(h.at) }}</span>
        <span class="muted">
          {{ h.kind }} · {{ h.enabled }}/{{ h.mods }} 启用
          <template v-if="h.detail"> · {{ h.detail }}</template>
        </span>
        <button
          class="mini"
          type="button"
          :disabled="!h.rollbackable || rollingBack === h.id"
          :title="h.rollbackable ? '恢复这次部署的启用与列表顺序，并重新部署' : '这条没有快照（老版本记录）'"
          @click="doRollback(h.id)"
        >
          {{ rollingBack === h.id ? '回滚中…' : '回到这次' }}
        </button>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="histOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 重复检测 -->
    <Modal :open="dupOpen" wide :layer="60" title="重复检测" @close="dupOpen = false">
      <p class="dlg-hint">
        整包重复＝文件集合完全一样（多半是同一个 MOD 装了两遍）；
        同内容文件＝不同 MOD 里有完全相同的文件（不一定是问题，但值得知道）。
      </p>
      <div class="scan-block">
        <div class="scan-title">整包重复 · {{ dupResult?.wholeGroups.length ?? 0 }} 组</div>
        <div v-if="!dupResult?.wholeGroups.length" class="tree-more">没有整包重复</div>
        <div v-for="(g, i) in dupResult?.wholeGroups ?? []" :key="'w' + i" class="scan-row">
          <span class="scan-name">{{ g.mods.map((m) => m.name).join('  /  ') }}</span>
          <span class="muted">内容完全相同，建议只留一个</span>
        </div>
      </div>
      <div class="scan-block">
        <div class="scan-title">跨 MOD 的同内容文件 · {{ dupResult?.sameFileCount ?? 0 }}</div>
        <div v-if="!dupResult?.sameFiles?.length" class="tree-more">没有重复文件</div>
        <div v-for="f in dupResult?.sameFiles.slice(0, 60) ?? []" :key="f.rel + f.hash" class="scan-row">
          <span class="scan-name">{{ f.rel }}</span>
          <span class="muted">{{ f.modIds.length }} 个 MOD 都有</span>
        </div>
        <div v-if="(dupResult?.sameFileCount ?? 0) > 60" class="tree-more">
          … 其余 {{ (dupResult?.sameFileCount ?? 0) - 60 }} 条
        </div>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="dupOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 依赖声明：下拉选择（可搜索、可多选） -->
    <Modal :open="reqOpen" title="选择依赖" @close="closeRequire">
      <p class="dlg-hint">
        从当前 MOD 库里选择前置，可多选。启用时若它们没装或被停用会提示。
      </p>
      <div class="req-list">
        <div v-if="!reqPicked.length && !reqExternal.length" class="req-empty">还没选依赖</div>
        <div v-for="n in reqPicked" :key="'p' + n" class="req-item">
          <span class="req-name">{{ n }}</span>
          <span class="req-state" :class="{ off: !isEnabledName(n) }">
            {{ isEnabledName(n) ? '启用中' : '已停用' }}
          </span>
          <button class="chip-x" type="button" :aria-label="`移除 ${n}`" @click="toggleReqPick(n)">
            ✕
          </button>
        </div>
        <div
          v-for="n in reqExternal"
          :key="'e' + n"
          class="req-item ext"
          title="库里已找不到（历史遗留），点 ✕ 去掉"
        >
          <span class="req-name">{{ n }}</span>
          <span class="req-state off">库里已找不到</span>
          <button
            class="chip-x"
            type="button"
            :aria-label="`移除 ${n}`"
            @click="reqExternal = reqExternal.filter((x) => x !== n)"
          >
            ✕
          </button>
        </div>
      </div>
      <button
        class="req-trigger"
        type="button"
        aria-haspopup="listbox"
        :aria-expanded="reqDropOpen"
        @click="toggleReqDrop($event)"
      >
        <span>{{ reqPicked.length ? '继续添加…' : '选择 MOD…' }}</span>
        <span class="req-caret">{{ reqDropOpen ? '▴' : '▾' }}</span>
      </button>
      <Teleport to="body">
        <div v-if="reqDropOpen" class="req-mask" @click="reqDropOpen = false" />
        <div
          v-if="reqDropOpen && reqAnchor"
          class="req-panel"
          role="listbox"
          aria-multiselectable="true"
          aria-label="MOD 列表"
          :style="{
            left: reqAnchor.left + 'px',
            top: reqAnchor.top + 'px',
            width: reqAnchor.width + 'px',
          }"
        >
          <input
            ref="reqSearchEl"
            v-model="reqQ"
            class="req-search"
            type="search"
            placeholder="搜名字 / 作者"
            spellcheck="false"
            @keydown.esc.prevent="reqDropOpen = false"
          />
          <div class="req-filter">
            <select v-model="reqCat" class="req-cat" aria-label="按分类过滤">
              <option value="">全部分类</option>
              <option value="none">未分类</option>
              <option v-for="c in store.categories" :key="c.id" :value="c.id">{{ c.name }}</option>
            </select>
          </div>
          <div class="req-options">
            <div v-if="!store.mods.length" class="tree-more">库里还没有 MOD</div>
            <div v-else-if="!reqCandidates.length" class="tree-more">没有匹配的 MOD</div>
            <button
              v-for="m in reqCandidates"
              :key="m.id"
              class="req-row"
              :class="{ on: isReqPicked(m.name) }"
              type="button"
              role="option"
              :aria-selected="isReqPicked(m.name)"
              @click="toggleReqPick(m.name)"
            >
              <span class="pick" :class="{ on: isReqPicked(m.name) }">{{
                isReqPicked(m.name) ? '✓' : ''
              }}</span>
              <span class="req-name">{{ m.name }}</span>
              <span class="req-state" :class="{ off: !m.enabled }">{{
                m.enabled ? '启用中' : '已停用'
              }}</span>
            </button>
          </div>
        </div>
      </Teleport>
      <template #foot>
        <span class="req-count">已选 {{ reqPicked.length + reqExternal.length }} 个</span>
        <button class="btn ghost" type="button" @click="closeRequire">取消</button>
        <button class="btn primary" type="button" @click="saveRequire">保存</button>
      </template>
    </Modal>

    <!-- 依赖体检 -->
    <Modal :open="reqIssueOpen" wide :layer="60" title="依赖体检" @close="reqIssueOpen = false">
      <p class="dlg-hint">只看启用中的 MOD。缺失要装，被停用只要打开——处理方式不同，所以分开列。</p>
      <div class="scan-block">
        <div class="scan-title">缺失的前置 · {{ reqIssues?.missing.length ?? 0 }}</div>
        <div v-if="!reqIssues?.missing.length" class="tree-more">没有缺失</div>
        <div v-for="(m, i) in reqIssues?.missing ?? []" :key="'x' + i" class="scan-row">
          <span class="scan-name">{{ m.mod }}</span>
          <span class="muted">需要 {{ m.require }}（没装）</span>
        </div>
      </div>
      <div class="scan-block">
        <div class="scan-title">被停用的前置 · {{ reqIssues?.disabled.length ?? 0 }}</div>
        <div v-if="!reqIssues?.disabled.length" class="tree-more">没有被停用的</div>
        <div v-for="(m, i) in reqIssues?.disabled ?? []" :key="'d' + i" class="scan-row">
          <span class="scan-name">{{ m.mod }}</span>
          <span class="muted">需要 {{ m.require }}（已停用）</span>
        </div>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="reqIssueOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 更新检查 -->
    <Modal :open="updOpen" wide :layer="60" title="N 网更新检查" @close="updOpen = false">
      <p class="dlg-hint">
        只查记录了 N 网来源的 MOD。免费账号不能自动下载，所以这里只提示版本并给出下载页。
      </p>
      <div class="scan-title">
        {{ updResult?.updates ?? 0 }} 个有新版 / 共查 {{ updResult?.checked ?? 0 }} 个
      </div>
      <div v-if="!updResult?.items.length" class="tree-more">没有记录了 N 网来源的 MOD</div>
      <div v-for="u in updResult?.items ?? []" :key="u.id" class="scan-row">
        <span class="scan-name">{{ u.name }}</span>
        <span class="muted">
          <template v-if="u.hasUpdate">→ v{{ u.latestVersion || '?' }}（{{ u.latestFileName }}）</template>
          <template v-else>已是最新</template>
        </span>
        <button class="mini" type="button" @click="openUrl(u.page)">下载页</button>
      </div>
      <div v-if="updResult?.failed.length" class="scan-block">
        <div class="scan-title">查不到的 · {{ updResult.failed.length }}</div>
        <div v-for="(f, i) in updResult.failed" :key="'f' + i" class="scan-row">
          <span class="scan-name">{{ f.name }}</span>
          <span class="muted">{{ f.error }}</span>
        </div>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="updOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 磁盘重扫结果 -->
    <Modal :open="scanOpen" wide :layer="60" title="磁盘重扫" @close="scanOpen = false">
      <p class="dlg-hint">
        对账 MOD 库目录与数据库：找出「磁盘上有、库里没记录」的孤儿目录，以及「库里有记录、目录没了」的失效项。
      </p>
      <div class="scan-block">
        <div class="scan-title">孤儿目录 · {{ scanResult?.orphans.length ?? 0 }}</div>
        <div v-if="!scanResult?.orphans.length" class="tree-more">没有孤儿目录</div>
        <div v-for="o in scanResult?.orphans ?? []" :key="o.path" class="scan-row">
          <span class="scan-name" :title="o.path">{{ o.dir }}</span>
          <span class="muted scan-meta">{{ o.files }} 文件 · {{ kb(o.bytes) }}</span>
          <button
            class="mini danger scan-del"
            type="button"
            :disabled="scanBusy || orphanDeleting"
            :title="`从磁盘删除孤儿目录「${o.dir}」（不可恢复）`"
            @click="askDeleteOrphan(o)"
          >
            删除
          </button>
        </div>
        <div v-if="scanResult?.orphans.length" class="scan-actions">
          <button
            class="btn ghost sm"
            type="button"
            :disabled="scanBusy || orphanDeleting"
            @click="runRescan(true)"
          >
            全部收编为 MOD
          </button>
          <button
            class="btn ghost sm scan-del-all"
            type="button"
            :disabled="scanBusy || orphanDeleting"
            title="从磁盘删除以上全部孤儿目录（不可恢复）"
            @click="askDeleteAllOrphans"
          >
            全部删除
          </button>
        </div>
      </div>
      <div class="scan-block">
        <div class="scan-title">失效记录 · {{ scanResult?.missing.length ?? 0 }}</div>
        <div v-if="!scanResult?.missing.length" class="tree-more">没有失效记录</div>
        <div v-for="m in scanResult?.missing ?? []" :key="m.id" class="scan-row">
          <span class="scan-name">{{ m.name }}</span>
          <span class="muted">目录已不存在</span>
        </div>
      </div>
      <template #foot>
        <button class="btn ghost" type="button" @click="scanOpen = false">关闭</button>
      </template>
    </Modal>

    <ConfirmDialog
      :open="orphanDelOpen"
      :title="orphanDelAll ? '删除全部孤儿目录？' : '删除这个孤儿目录？'"
      :description="
        orphanDelAll
          ? `将永久删除磁盘上的 ${scanResult?.orphans.length ?? 0} 个孤儿目录及其中全部文件，不可恢复。`
          : `将永久删除孤儿目录「${orphanDelTarget?.dir ?? ''}」（${orphanDelTarget?.files ?? 0} 个文件 · ${kb(orphanDelTarget?.bytes ?? 0)}），不可恢复。`
      "
      :detail="['只删除磁盘目录，不影响库里已有的 MOD 记录', '确认前请确认这些目录不是手动拷进来的重要文件']"
      confirm-text="删除"
      danger
      :busy="orphanDeleting"
      @confirm="confirmDeleteOrphans"
      @cancel="orphanDelOpen = false"
    />

    <!-- 覆盖设置：只影响同路径文件 -->
        <Modal
      :open="ovOpen"
      wide
      :title="`覆盖选项 · ${ovMod?.name ?? ''}`"
      @close="ovOpen = false"
    >
      <p class="dlg-hint">
        勾选表示「本 MOD 覆盖它」：两者有同一个文件时用本 MOD 的版本；
        没冲突的文件两边各自照常生效。会成环的组合不能勾。
      </p>
      <div class="ov-bar">
        <span class="ov-stat">
          共 {{ ovRows.length }} 个 MOD，其中
          <b>{{ ovConflictCount }}</b> 个有同路径冲突
        </span>
        <button
          class="ov-filter"
          :class="{ on: ovOnlyConflicts }"
          type="button"
          :aria-pressed="ovOnlyConflicts"
          @click="ovOnlyConflicts = !ovOnlyConflicts"
        >
          <span class="ov-filter-box">{{ ovOnlyConflicts ? '✓' : '' }}</span>
          只看有冲突项
        </button>
      </div>
      <div class="ov-list">
        <button
          v-for="r in ovShown"
          :key="r.id"
          class="ov-row"
          :class="{ on: ovPicked.includes(r.id), blocked: r.coversMe, none: r.sharedFiles === 0 }"
          type="button"
          @click="toggleOvPick(r)"
        >
          <span class="ov-check">{{ ovPicked.includes(r.id) ? '✓' : '' }}</span>
          <span class="ov-name">{{ r.name }}</span>
          <span class="ov-shared">
            <template v-if="r.sharedFiles">{{ r.sharedFiles }} 个同路径文件</template>
            <template v-else>无冲突</template>
          </span>
          <span v-if="r.coversMe" class="ov-warn">它覆盖本 MOD</span>
        </button>
        <div v-if="!ovRows.length" class="tree-more">没有其它 MOD 可配置</div>
        <div v-else-if="!ovShown.length" class="tree-more">
          没有与当前 MOD 冲突的项
          <button class="link" type="button" @click="ovOnlyConflicts = false">显示全部</button>
        </div>
      </div>
      
      <template #foot><button class="btn ghost" type="button" @click="ovOpen = false">取消</button>
        <button class="btn primary" type="button" :disabled="ovSaving" @click="saveOverride">
          {{ ovSaving ? '保存中…' : `保存（${ovPicked.length}）` }}
        </button>
        </template>
    </Modal>

    <ConfirmDialog
      :open="confirmUninstallOpen"
      title="卸载这个 MOD？"
      :description="`会删除它部署到游戏目录的 ${selectedFileCount} 个文件，并还原被它覆盖的原文件；其他 MOD 会自动重新接管。`"
      :detail="['MOD 库里的 staging 目录也会删除', '建议先用「检查漂移」确认当前部署状态']"
      confirm-text="卸载"
      danger
      @confirm="uninstallSelected"
      @cancel="confirmUninstallOpen = false"
    />

    <!-- 部署中心：加载顺序 / 前置体检 / Profile -->
        <Modal :open="centerOpen" wide @close="centerOpen = false" title="部署中心">
      <div class="center-tabs" role="tablist">
        <button
          class="ctab"
          :class="{ on: centerTab === 'deploy' }"
          role="tab"
          type="button"
          @click="centerTab = 'deploy'"
        >
          部署
        </button>
        <button
          class="ctab"
          :class="{ on: centerTab === 'maint' }"
          role="tab"
          type="button"
          @click="centerTab = 'maint'"
        >
          库维护
        </button>
      </div>

      <template v-if="centerTab === 'deploy'">
        <div class="center-actions">
          <button class="btn ghost sm" type="button" :disabled="deploying" @click="doDeploy">重新部署</button>
          <button class="btn ghost sm" type="button" @click="doUndeploy">清除部署</button>
          <button class="btn ghost sm" type="button" @click="checkDrift">检查漂移</button>
          <button class="btn ghost sm" type="button" @click="openHistory">部署历史</button>
          <span class="muted" v-if="drift">
            {{ drift.drifted ? `漂移 ${drift.drifted}` : '无漂移' }} · 正常 {{ drift.ok }}
          </span>
        </div>
      </template>

      <template v-else>
        <div class="center-actions">
          <button class="btn ghost sm" type="button" :disabled="scanBusy" @click="runRescan(false)">
            {{ scanBusy ? '重扫中…' : '重扫磁盘' }}
          </button>
          <button class="btn ghost sm" type="button" @click="exportManifest">导出清单</button>
          <button class="btn ghost sm" type="button" @click="importManifest">导入清单</button>
          <span class="center-sep" />
          <button class="btn ghost sm" type="button" @click="runRequireCheck">依赖体检</button>
          <button class="btn ghost sm" type="button" :disabled="updBusy" @click="runUpdateCheck">
            {{ updBusy ? '检查中…' : '检查更新' }}
          </button>
          <button class="btn ghost sm" type="button" @click="openDuplicates">重复检测</button>
        </div>
        <p class="dlg-hint">
          重扫：对账磁盘与库；清单：导出/导入配置（不含文件本体）；
          依赖体检与检查更新：只读检查，不改动任何东西；重复检测：找出内容相同的 MOD。
        </p>
      </template>
      
      <template v-if="centerTab === 'deploy'">
      <div v-if="frameworks?.items?.length" class="center-block">
        <div class="block-title fw-head">
          <span>
            前置框架
            <span class="muted">
              （已装 {{ frameworks.items.length - missingFrameworks.length }} /
              {{ frameworks.items.length }}）
            </span>
          </span>
          <button
            v-if="downloadableFrameworks.length"
            class="btn ghost sm fw-auto"
            type="button"
            :disabled="fwBusy"
            :title="`从 N 网下载并安装缺失前置（应用内直连需 Premium；免费账号请点各行的「N 网页面」）：${downloadableFrameworks.map((f) => f.name).join('、')}`"
            @click="autoDownloadFrameworks()"
          >
            {{ fwBusy ? (fwActiveName ? `正在补齐 ${fwActiveName}…` : '补齐中…') : `从 N 网下载缺失前置（${downloadableFrameworks.length}）` }}
          </button>
          <span v-else-if="!missingFrameworks.length" class="fw-all-ok">前置已齐全</span>
        </div>
        <div class="fw-grid">
          <div v-for="f in frameworks.items" :key="f.name" class="fw-row">
            <span
              class="fw-dot"
              :class="{ ok: f.present, busy: ['queued', 'downloading', 'installing'].includes(fwTask(f.name).state), err: fwTask(f.name).state === 'error' }"
            />
            <span class="fw-name">{{ f.name }}</span>
            <span class="fw-path mono" :title="f.path">{{ f.path }}</span>
            <span class="fw-status" :class="fwTask(f.name).state">
              <template v-if="fwTask(f.name).state === 'queued'">等待…</template>
              <template v-else-if="fwTask(f.name).state === 'downloading'">
                下载中{{ fwTask(f.name).total ? ` ${fwPct(fwTask(f.name))}%` : '…' }}
              </template>
              <template v-else-if="fwTask(f.name).state === 'installing'">安装中…</template>
              <template v-else-if="fwTask(f.name).state === 'done'">已补齐</template>
              <template v-else-if="fwTask(f.name).state === 'error'">
                <span class="fw-err" :title="fwTask(f.name).error">失败</span>
              </template>
              <template v-else-if="f.present">
                已安装<span v-if="!f.deployed" class="muted"> · 待部署</span>
              </template>
              <template v-else-if="f.canDownload">
                <button
                  class="fw-dl"
                  type="button"
                  :disabled="fwBusy"
                  :title="`从 N 网下载 ${f.name}（应用内直连需 Premium；免费账号请点右侧「N 网页面」）`"
                  @click="autoDownloadFrameworks([f.name])"
                >
                  N 网下载
                </button>
                <button
                  v-if="f.pageUrl"
                  class="fw-page"
                  type="button"
                  :title="`打开 N 网页面手动下载 ${f.name}：${f.pageUrl}`"
                  @click="openUrl(f.pageUrl ?? '')"
                >
                  N 网页面 ↗
                </button>
              </template>
              <template v-else>随游戏附带</template>
            </span>
          </div>
        </div>
        <p v-for="e in fwErrors" :key="e" class="warn-line">{{ e }}</p>
        <p v-for="w in frameworks.warnings" :key="w" class="warn-line">{{ w }}</p>
        <p class="dlg-hint">
          前置框架统一从 N 网获取（不再从 GitHub 拉最新版，避免版本兼容问题）：应用内直接下载需要 N 网 API Key 且为 Premium 账号，
          下载后自动入库并启用，点「部署」写入游戏目录；免费账号可点「N 网页面」到网页点 Mod Manager Download
          （nxm 链接会自动进入下载列表，安装后自动识别为对应前置）。
          REDmod 随游戏附带，若缺失请用游戏启动器校验文件完整性。
        </p>
        <p v-if="store.settings && !store.settings.gameDirExists" class="dlg-hint">
          还没配置游戏目录：自动下载仍会先入库并启用，部署到游戏目录要等配置后再点「部署」才生效。
        </p>
      </div>
      
      <div v-if="frameworks?.notes" class="game-note">{{ frameworks.notes }}</div>
      
      <div class="center-block">
        <div class="block-title">
          archive 加载顺序
          <span class="muted">（靠前 = 先加载 = 胜；写入 archive/pc/mod/modlist.txt）</span>
        </div>
        <div v-if="store.settings?.loadOrderKind === 'none'" class="tree-more">
          这款游戏没有可干预的加载顺序（纯文件覆盖型），此处不适用。
        </div>
        <div v-else-if="!loadOrder?.archives?.length" class="tree-more">当前没有部署 archive</div>
        <div class="order-list">
          <div v-for="(a, i) in loadOrder?.archives ?? []" :key="a.file" class="order-row">
            <span class="order-idx">{{ i + 1 }}</span>
            <span class="order-file mono">{{ a.file }}</span>
            <span class="pill">{{ a.mod }}</span>
          </div>
        </div>
        <div v-if="loadOrder?.redmods?.length" class="redmod-note">
          REDmod（{{ loadOrder.redmods?.map((r) => r.folder).join(' / ') }}）由游戏按文件夹名 ASCII 排序，
          且严格排在所有 archive 之后——这里的顺序无法用 modlist.txt 干预。
        </div>
      </div>
      
      <div class="center-block">
        <div class="block-title">
          Profile（启用集合 + 列表顺序快照）
          <span class="muted">· 仅 {{ store.settings?.gameName }}，各游戏分开存</span>
        </div>
        <div class="prof-row">
          <input
            v-model="profDraft"
            class="cat-input"
            type="text"
            placeholder="新 Profile 名，回车保存当前状态"
            spellcheck="false"
            @keydown.enter.prevent="saveProfile"
          />
        </div>
        <div v-for="p in profiles" :key="p.id" class="prof-item">
          <span class="prof-name">{{ p.name }}</span>
          <span class="muted">{{ p.enabledCount }} 启用</span>
          <button class="mini" type="button" @click="applyProfile(p.id)">应用</button>
          <button class="mini danger" type="button" @click="removeProfile(p.id)">删除</button>
        </div>
        <div v-if="!(profiles?.length)" class="tree-more">还没有 Profile</div>
      </div>
      </template>

      <template #foot><button class="btn ghost" type="button" @click="centerOpen = false">关闭</button>
        </template>
    </Modal>

    <!-- 从 N 网链接下载：只做人工粘贴 nxm:// 链接，加入下载列表统一排队下载 -->
    <Modal
      :open="nxmOpen"
      @close="nxmOpen = false"
      title="从 N 网链接下载"
      subtitle="手动粘贴 nxm 链接"
      :layer="40"
    >
      <ol class="nxm-steps">
        <li>
          打开 N 网页面，找到想装的 MOD
          <button
            class="link"
            type="button"
            @click="openUrl(nexusPageOf(store.settings?.gameId ?? ''))"
          >
            打开 N 网 ↗
          </button>
        </li>
        <li>点「Mod Manager Download」（免费账号即可）——安装本应用后会自动加入下载列表</li>
        <li>若浏览器没有唤起本应用：复制浏览器里的 <code class="mono">nxm://…</code> 链接，粘贴到下面</li>
      </ol>
      <textarea
        v-model="nxmUrl"
        class="nxm-input"
        rows="3"
        spellcheck="false"
        placeholder="nxm://cyberpunk2077/mods/107/files/3231?key=…&expires=…"
      />
      <p v-if="!store.nexus.hasKey" class="warn-line">
        还没填 API key ——
        <button class="link" type="button" @click="nxmOpen = false; openSettings()">去设置里填</button>
        （免费账号也有）。
      </p>
      <p v-if="nxmError" class="warn-line">{{ nxmError }}</p>
      <p class="dlg-hint">
        这里只做人工复制链接使用：链接加入下载队列后，进度和结果都在「下载列表」里看，完成后可随时安装。
      </p>
      <p class="dlg-hint nxm-net-line">
        下载网络：<b>{{ nxmNet?.label ?? '检测中…' }}</b>
        <button class="link" type="button" @click="refreshNexusNetwork">重新检测</button>
      </p>

      <template #foot>
        <button class="btn ghost" type="button" @click="openDownloads()">下载列表{{ dlActiveCount ? `（下载中 ${dlActiveCount}）` : '' }}</button>
        <button class="btn ghost" type="button" @click="nxmOpen = false">关闭</button>
        <button
          class="btn primary"
          type="button"
          :disabled="!nxmUrl.trim() || nxmBusy"
          @click="doNxmDownload"
        >
          {{ nxmBusy ? '加入中…' : '加入下载列表' }}
        </button>
      </template>
    </Modal>

    <!-- 下载列表：下载队列与下载记录合并为一个入口（持久化在后端 mods_download） -->
    <Modal
      :open="downloadsOpen"
      wide
      :layer="50"
      title="下载列表"
      :subtitle="`${store.downloads.length} 条记录${dlActiveCount ? ` · ${dlActiveCount} 个任务进行中` : ''}`"
      @close="downloadsOpen = false"
    >
      <div class="dl-list">
        <div v-if="!store.downloads.length" class="dl-empty">
          <div class="dl-empty-title">还没有 N 网下载记录</div>
          <p class="dl-empty-sub">
            在 N 网页面点「Mod Manager Download」会自动加入这里并开始下载；也可以从「安装 MOD → 从 N 网链接下载」手动粘贴 nxm:// 链接。
          </p>
        </div>
        <div
          v-for="d in store.downloads"
          :key="d.id"
          class="dl-row"
          :class="d.status"
        >
          <div class="dl-main">
            <div class="dl-title">
              <span class="dl-dot" :class="d.status" />
              <span class="dl-name">{{ dlTitle(d) }}</span>
              <span class="dl-badge st" :class="d.status">{{ dlStatusText(d) }}</span>
              <span v-if="d.installed" class="dl-badge installed" title="MOD 库中已有这条 MOD">已安装</span>
              <span
                v-if="d.status === 'done'"
                class="dl-badge"
                :class="{ ok: d.md5Ok === true, bad: d.md5Ok === false }"
              >
                {{ d.md5Ok === true ? 'MD5 通过' : d.md5Ok === false ? 'MD5 不匹配' : '未校验' }}
              </span>
            </div>
            <div v-if="d.status === 'downloading' || d.status === 'queued'" class="dl-prog">
              <span
                class="dl-prog-fill"
                :class="{ indet: !dlProgress[d.id]?.total }"
                :style="{ width: (dlProgress[d.id]?.total ? dlPercent(d) : 35) + '%' }"
              />
            </div>
            <div class="dl-meta">
              <span>{{ dlTime(d.createdAt) }}</span>
              <span v-if="dlBytesText(d)" class="mono">{{ dlBytesText(d) }}</span>
              <span v-if="d.status === 'downloading' && dlProgress[d.id]?.total">已下载 {{ dlPercent(d) }}%</span>
              <span v-else-if="d.status === 'queued'">等待前面的下载完成…</span>
              <span v-if="d.modId" class="mono">{{ d.game }} · #{{ d.modId }}{{ d.fileId ? '/' + d.fileId : '' }}</span>
              <span v-if="d.status === 'done' && !d.fileExists" class="dl-gone">文件已不在磁盘</span>
              <span v-if="d.installed" class="dl-inst">MOD 库已有，可直接启用</span>
            </div>
            <div v-if="d.error" class="dl-err">{{ d.error }}</div>
            <div v-if="d.path" class="dl-path mono" :title="d.path">{{ d.path }}</div>
          </div>
          <div class="dl-acts">
            <button
              v-if="d.status === 'done' && d.fileExists"
              class="dl-mini primary"
              type="button"
              @click="installFromDownload(d)"
            >
              {{ d.installed ? '重新安装' : '安装' }}
            </button>
            <button
              v-if="d.path && d.status === 'done'"
              class="dl-mini"
              type="button"
              :disabled="!d.fileExists"
              title="在系统文件管理器中定位并选中这个文件"
              @click="revealPath(d.path)"
            >
              打开目录
            </button>
            <button
              v-if="d.status !== 'queued' && d.status !== 'downloading'"
              class="dl-mini danger"
              type="button"
              title="移除前可选择只删记录或连同文件一起删"
              @click="askRemoveDownload(d)"
            >
              移除
            </button>
          </div>
        </div>
      </div>
      <template #foot>
        <button
          class="btn ghost"
          type="button"
          :disabled="!store.downloads.length"
          title="只清空已完成/失败的记录，磁盘上的文件保留"
          @click="clearDownloadRecords"
        >
          清空记录
        </button>
        <button class="btn ghost" type="button" @click="downloadsOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 移除下载记录：区分「只删记录」与「连文件一起删」 -->
    <Modal
      :open="!!dlRemoveTarget"
      :layer="70"
      title="移除下载记录"
      @close="dlRemoveTarget = null"
    >
      <p class="dlg-hint">选择如何处理「{{ dlRemoveTarget ? dlTitle(dlRemoveTarget) : '' }}」：</p>
      <ul class="dl-rm-notes">
        <li><b>只移除记录</b>：下载列表里不再显示，磁盘上的压缩包保留，仍可手动找到安装。</li>
        <li><b>删除记录和文件</b>：记录与下载目录里的压缩包一起删除（已安装进 MOD 库的 MOD 不受影响）。</li>
      </ul>
      <p v-if="dlRemoveTarget?.path" class="dl-path mono" :title="dlRemoveTarget.path">{{ dlRemoveTarget.path }}</p>
      <template #foot>
        <button class="btn ghost" type="button" :disabled="dlRemoveBusy" @click="dlRemoveTarget = null">取消</button>
        <button class="btn ghost" type="button" :disabled="dlRemoveBusy" @click="doRemoveDownload(false)">
          只移除记录
        </button>
        <button class="btn danger" type="button" :disabled="dlRemoveBusy" @click="doRemoveDownload(true)">
          删除记录和文件
        </button>
      </template>
    </Modal>

    <!-- 安装：批量队列（可多选 / 可拖入），坏包只标记自己 -->
        <Modal :open="pending.length > 0 || installingAll" wide :layer="60" @close="closeInstall">
      <template #title>安装 MOD<span v-if="pending.length > 1" class="muted"> · {{ pending.length }} 个包</span></template>
      <p class="dlg-hint">
        安装只解压到 MOD 库，不碰游戏目录。下面的落点预览是从包里实际读出来的，不是猜的。
      </p>
      
      <div class="pend-list">
        <div
          v-for="it in pending"
          :key="it.path"
          class="pend-row"
          :class="it.status"
          @click="it.status === 'ok' && (it.checked = !it.checked)"
        >
          <span class="pend-check" :class="{ on: it.checked }">
            {{ it.status === 'ok' ? (it.checked ? '✓' : '') : it.status === 'error' ? '✕' : '…' }}
          </span>
          <div class="pend-main">
            <div class="pend-name">
              {{ it.name }}
              <span v-if="it.dup" class="pill warn" :title="`已有同名 MOD：${it.dup}`">同名</span>
              <span v-if="it.preview?.wrapper" class="pill" :title="`外层目录 ${it.preview.wrapper}/ 会被剥掉`">
                剥一层壳
              </span>
            </div>
            <div v-if="it.status === 'inspecting'" class="pend-sub">正在读取压缩包…</div>
            <div v-else-if="it.status === 'error'" class="pend-sub err">{{ it.error }}</div>
            <div v-else class="pend-sub">
              {{ it.preview?.files }} 个文件 · {{ kb(it.preview?.bytes ?? 0) }}
              <template v-for="r in it.preview?.roots ?? []" :key="r.root">
                <span class="pend-root">{{ r.root }}/</span>
              </template>
              <span v-if="it.preview?.unknownRoot" class="pend-warn">⚠ 有文件不在已知落点</span>
            </div>
          </div>
        </div>
      </div>
      
      <div class="pend-opts">
        <label class="opt">
          <span>分类</span>
          <select v-model="installCat">
            <option :value="null">未分类</option>
            <option v-for="c in store.categories" :key="c.id" :value="c.id">{{ c.name }}</option>
          </select>
        </label>
        <span class="opt-hint">安装只入库，点右上角「部署」才生效</span>
      </div>
      
      
      <template #foot><span v-if="installingText" class="muted">
          {{ installingText }}<template v-if="installFile && installFile.total"> · 解压 {{ installFile.done }}/{{ installFile.total }} 个文件</template> · {{ installPct }}%
        </span>
        <div
          v-if="installingAll"
          class="inst-bar"
          :title="
            installFile && installFile.total
              ? `正在解压 ${installFile.done}/${installFile.total} 个文件（第 ${installIndex + 1}/${installTotal} 个包）`
              : `已安装 ${installDone} / ${installTotal} 个包`
          "
        >
          <span class="inst-fill" :style="{ width: installPct + '%' }" />
        </div>
        <button
          v-if="installingAll && deploying"
          class="btn ghost"
          type="button"
          @click="store.deployCancel()"
        >
          取消部署
        </button>
        <button
          v-else-if="installingAll"
          class="btn ghost"
          type="button"
          :disabled="installCancel"
          @click="installCancel = true"
        >
          {{ installCancel ? '正在停止…' : '取消安装' }}
        </button>
        <button v-else class="btn ghost" type="button" @click="closeInstall">取消</button>
        <button
          class="btn primary"
          type="button"
          :disabled="installingAll || !pendingChecked.length"
          @click="confirmInstallAll"
        >
          {{
            installingAll
              ? deploying
                ? `部署中… ${deployPct}%`
                : `安装中… ${installPct}%`
              : `安装选中的 ${pendingChecked.length} 个`
          }}
        </button>
        </template>
    </Modal>

    <!-- 拖文件进窗口时的整屏提示 -->
    <Teleport to="body">
      <div v-if="dropHover" class="drop-mask">
        <div class="drop-box">
          <div class="drop-icon">⇩</div>
          <div class="drop-title">松开即可加入安装队列</div>
          <div class="drop-sub">支持一次拖多个 zip / 7z / rar</div>
        </div>
      </div>
    </Teleport>

    <!-- 依赖与冲突：一眼看清谁需要谁、谁覆盖谁 -->
    <Modal :open="conflictsOpen" xl @close="conflictsOpen = false" title="依赖与冲突">
      <div class="rel-head">
        <div class="rel-tabs" role="tablist">
          <button
            class="rel-tab"
            :class="{ on: relTab === 'deps' }"
            role="tab"
            type="button"
            :aria-selected="relTab === 'deps'"
            @click="relTab = 'deps'"
          >
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M6.4 9.6 9.6 6.4" />
              <path d="M5.2 7.2 3.4 9a2.4 2.4 0 0 0 3.4 3.4l1.8-1.8" />
              <path d="M10.8 8.8 12.6 7a2.4 2.4 0 0 0-3.4-3.4L7.4 5.4" />
            </svg>
            依赖关系
            <span v-if="depIssueCount" class="rel-num danger">{{ depIssueCount }}</span>
          </button>
          <button
            class="rel-tab"
            :class="{ on: relTab === 'conflicts' }"
            role="tab"
            type="button"
            :aria-selected="relTab === 'conflicts'"
            @click="relTab = 'conflicts'"
          >
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M8 1.8 13.8 4.7v5L8 12.5 2.2 9.7v-5z" />
              <path d="M8 6.2v3.2M8 11.2v.2" />
            </svg>
            冲突
            <span v-if="conflicts?.pathLevel.total" class="rel-num warn">{{ conflicts.pathLevel.total }}</span>
          </button>
        </div>
        <div class="rel-sum">
          <span class="pill" :class="{ danger: depIssueCount > 0 }">依赖问题 {{ depIssueCount }}</span>
          <span class="pill" :class="{ warn: (conflicts?.pathLevel.total ?? 0) > 0 }">
            文件冲突 {{ conflicts?.pathLevel.total ?? 0 }}
          </span>
          <span class="pill" :class="{ warn: (conflicts?.resourceLevel.total ?? 0) > 0 }">
            资源冲突 {{ conflicts?.resourceLevel.total ?? 0 }}
          </span>
        </div>
      </div>

      <template v-if="relTab === 'deps'">
        <p class="dlg-hint">
          只体检启用中的 MOD：缺失前置要安装，被停用的前置打开开关即可；已停用的 MOD 自身不算问题。
          依赖按名字匹配，在详情「依赖 → 设置…」或「从 N 网获取」维护。
        </p>
        <div v-if="!depLinks.length" class="rel-empty">
          <svg class="tag-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M6.4 9.6 9.6 6.4" />
            <path d="M5.2 7.2 3.4 9a2.4 2.4 0 0 0 3.4 3.4l1.8-1.8" />
            <path d="M10.8 8.8 12.6 7a2.4 2.4 0 0 0-3.4-3.4L7.4 5.4" />
          </svg>
          还没有任何 MOD 声明依赖。选中 MOD 后在右侧详情「依赖 → 设置…」勾选前置，或从 N 网获取 Requirements。
        </div>
        <template v-else>
          <div v-if="!depIssueCount" class="rel-ok">✓ 启用中的 MOD 依赖全部满足</div>
          <div v-else class="rel-issues">
            <div v-for="(l, i) in depIssueLinks" :key="'iss' + i" class="dep-issue">
              <button class="rel-link" type="button" @click="jumpToModId(l.modId)">{{ l.mod }}</button>
              <span class="dep-arrow">需要</span>
              <button
                class="pill"
                :class="l.state === 'missing' ? 'warn' : 'danger'"
                type="button"
                :title="l.targetId ? '点一下跳到它' : '库里没有这个 MOD'"
                @click="l.targetId && jumpToModId(l.targetId)"
              >
                {{ l.require }}
              </button>
              <span class="dep-state">{{ l.state === 'missing' ? '未安装' : '已安装，但被停用' }}</span>
            </div>
          </div>
          <div class="dep-table">
            <div v-for="r in depRows" :key="r.mod.id" class="dep-row">
              <div class="dep-main">
                <button
                  class="rel-link"
                  :class="{ off: !r.mod.enabled }"
                  type="button"
                  @click="jumpToModId(r.mod.id)"
                >
                  {{ r.mod.name }}
                </button>
                <span class="dep-state">{{ r.mod.enabled ? '启用中' : '已停用' }}</span>
              </div>
              <div v-if="r.needs.length" class="dep-needs">
                <span class="dep-k">需要</span>
                <button
                  v-for="(n, i) in r.needs"
                  :key="'n' + i"
                  class="pill dep-pill"
                  :class="n.state"
                  type="button"
                  :title="
                    n.state === 'ok'
                      ? '依赖已安装且启用'
                      : n.state === 'disabled'
                        ? '依赖已安装但被停用'
                        : '库里没有这个依赖'
                  "
                  @click="n.targetId && jumpToModId(n.targetId)"
                >
                  <span class="dep-mark">{{ n.state === 'ok' ? '✓' : n.state === 'disabled' ? '⏸' : '✕' }}</span>
                  {{ n.require }}
                </button>
              </div>
              <div v-if="r.usedBy.length" class="dep-needs">
                <span class="dep-k">被依赖</span>
                <button
                  v-for="u in r.usedBy"
                  :key="u.id"
                  class="pill dep-pill"
                  :class="{ ok: u.enabled, disabled: !u.enabled }"
                  type="button"
                  title="这个 MOD 依赖它"
                  @click="jumpToModId(u.id)"
                >
                  {{ u.name }}
                </button>
              </div>
            </div>
          </div>
        </template>
      </template>

      <template v-else>
        <div v-if="confFocusMod" class="conf-focus">
          只看与「{{ shownName(store.items.find((m) => m.id === confFocusMod) ?? { name: '该 MOD' }) }}」相关的冲突
          <button class="link" type="button" @click="confFocusMod = ''">显示全部</button>
        </div>

        <div class="conf-list conf-pairs-wrap">
          <div class="conf-title">
            覆盖关系（每行一对：左边胜出生效，右边被覆盖；点「查看冲突」看两边文件对比）
          </div>
          <div v-if="!confShownPairs.length" class="tree-more">
            {{ confFocusMod ? '这个 MOD 没有与其它 MOD 的同路径冲突' : '没有覆盖关系（没有两个启用的 MOD 提供同一个文件）' }}
          </div>
          <div v-else class="rel-pairs">
            <div
              v-for="p in confShownPairs"
              :key="p.winnerId + '>' + p.loserId"
              class="rel-pair"
            >
              <span class="pair-side win">
                <span class="pair-role">胜出 · 生效</span>
                <button
                  class="pair-name"
                  type="button"
                  :title="`点一下跳到 ${p.winner}`"
                  @click="jumpToModId(p.winnerId)"
                >
                  {{ sideLabel({ name: p.winner, alias: store.items.find((m) => m.id === p.winnerId)?.alias }) }}
                </button>
              </span>
              <span class="rel-arrow">覆盖 →</span>
              <span class="pair-side lose">
                <span class="pair-role">被覆盖</span>
                <button
                  class="pair-name"
                  type="button"
                  :title="`点一下跳到 ${p.loser}`"
                  @click="jumpToModId(p.loserId)"
                >
                  {{ sideLabel({ name: p.loser, alias: store.items.find((m) => m.id === p.loserId)?.alias }) }}
                </button>
              </span>
              <span class="rel-count">{{ p.count }} 个冲突文件</span>
              <span v-if="p.byRule" class="pill rule" title="胜负由「覆盖规则」决定">规则</span>
              <button class="cmp-btn" type="button" @click="openConflictCompare(p)">
                查看冲突
              </button>
            </div>
          </div>
          <p class="dlg-hint conf-tip">
            这里只列「谁和谁冲突、谁覆盖谁」；具体哪些文件冲突，点对应行的「查看冲突」左右对照。
          </p>
        </div>

        <details v-if="(conflicts?.resourceLevel.total ?? 0) > 0" class="conf-res">
          <summary>
            归档内资源冲突 {{ conflicts?.resourceLevel.total ?? 0 }}
            <span class="muted">同一资源哈希被多个 MOD 修改；CP2077 里是「先加载者生效」</span>
          </summary>
          <div v-for="r in conflicts?.resourceLevel.items ?? []" :key="r.hash" class="conf-row">
            <code class="mono conf-rel">0x{{ r.hash.slice(0, 12) }}…</code>
            <span class="conf-mods">
              <span class="muted">{{ r.mods }}</span>
              <span v-if="r.archives" class="conf-arch mono">{{ r.archives }}</span>
            </span>
          </div>
          <p class="dlg-hint">
            archive 索引里只存 64 位哈希、不存路径，所以这里显示哈希；同一哈希即同一资源。
          </p>
        </details>
      </template>

      <template #foot>
        <button class="btn ghost" type="button" @click="conflictsOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 冲突对比：左 MOD A（胜出） / 右 MOD B（被覆盖），冲突文件不同颜色标注 -->
    <Modal
      :open="cmpOpen"
      xl
      :layer="60"
      :title="`冲突对比 · ${sideLabel(cmpA)} 覆盖 ${sideLabel(cmpB)}`"
      @close="cmpOpen = false"
    >
      <div class="cmp-head">
        <div class="cmp-side win">
          <span class="cmp-tag">MOD A · 胜出（生效）</span>
          <strong class="cmp-name">{{ sideLabel(cmpA) }}</strong>
          <span class="cmp-sub">{{ cmpFilesA.length }} 个文件</span>
        </div>
        <div class="cmp-vs">VS</div>
        <div class="cmp-side lose">
          <span class="cmp-tag">MOD B · 被覆盖</span>
          <strong class="cmp-name">{{ sideLabel(cmpB) }}</strong>
          <span class="cmp-sub">{{ cmpFilesB.length }} 个文件</span>
        </div>
      </div>
      <div class="cmp-toolbar">
        <span class="cmp-sum">
          同路径冲突文件 <b>{{ cmpConflictRels.size }}</b> 个
        </span>
        <label class="cmp-check">
          <input v-model="cmpOnlyConf" type="checkbox" />
          只看冲突文件
        </label>
      </div>
      <div v-if="cmpLoading" class="tree-more">正在读取两边文件清单…</div>
      <div v-else-if="cmpError" class="warn-line">{{ cmpError }}</div>
      <template v-else>
        <div class="cmp-table">
          <div class="cmp-thead">
            <span class="th a">MOD A 的文件（{{ sideLabel(cmpA) }}）</span>
            <span class="th b">MOD B 的文件（{{ sideLabel(cmpB) }}）</span>
          </div>
          <div class="cmp-body">
            <div
              v-for="r in cmpRows"
              :key="r.rel"
              class="cmp-row"
              :class="{ conflict: r.conflict }"
            >
              <span class="cmp-cell a" :class="{ win: r.conflict, miss: !r.hasA }">
                <template v-if="r.hasA">
                  <span class="cmp-path mono">{{ r.rel }}</span>
                  <span v-if="r.conflict" class="cmp-flag win-flag">生效</span>
                </template>
                <template v-else>—</template>
              </span>
              <span class="cmp-cell b" :class="{ lose: r.conflict, miss: !r.hasB }">
                <template v-if="r.hasB">
                  <span class="cmp-path mono">{{ r.rel }}</span>
                  <span v-if="r.conflict" class="cmp-flag lose-flag">被覆盖</span>
                </template>
                <template v-else>—</template>
              </span>
            </div>
            <div v-if="!cmpRows.length" class="tree-more">
              {{ cmpOnlyConf ? '没有两边同路径冲突的文件' : '两边都没有文件' }}
            </div>
          </div>
        </div>
        <p class="dlg-hint cmp-legend">
          <span class="lg win">MOD A 橙色</span> = 这一行同路径文件由 MOD A 生效；
          <span class="lg lose">MOD B 红色</span> = 同一文件被 MOD A 覆盖。
          取消勾选「只看冲突文件」可查看两边全部文件。
        </p>
      </template>
      <template #foot>
        <button class="btn ghost" type="button" @click="cmpOpen = false">关闭</button>
      </template>
    </Modal>

    <!-- 设置抽屉 -->
        <Modal :open="settingsOpen" @close="settingsOpen = false" title="MOD 设置">
      <label class="field">
        <span>游戏（各游戏的目录与 MOD 库分开存）</span>
        <select :value="store.settings?.gameId ?? 'cyberpunk2077'" @change="switchGame">
          <option v-for="g in store.games" :key="g.id" :value="g.id">{{ g.name }}</option>
        </select>
      </label>
      <p v-if="currentGameNotes" class="dlg-hint">{{ currentGameNotes }}</p>
      <label class="field">
        <span>游戏目录（{{ store.settings?.gameName }} 根目录）</span>
        <input v-model="form.gameDir" type="text" placeholder="D:\Steam\steamapps\common\Cyberpunk 2077" spellcheck="false" />
      </label>
      <label class="field">
        <span>MOD 库目录（存放解压后的文件，不写进游戏目录）</span>
        <input v-model="form.modsDir" type="text" spellcheck="false" />
      </label>
      <label class="field">
        <span>安装方式</span>
        <select v-model="form.installKind">
          <option value="hardlink">硬链接（要求与游戏同盘，省空间）</option>
          <option value="copy">复制替换（跨盘也能用，占双倍空间）</option>
        </select>
      </label>
      <p class="dlg-hint">
        跨盘时硬链接会失败（EXDEV），部署时会自动降级为复制并提示。
      </p>
      <label class="field">
        <span>同时下载数量（下载列表队列的并发下载数，默认 5）</span>
        <select v-model.number="form.downloadConcurrency">
          <option v-for="n in 10" :key="n" :value="n">{{ n }} 个任务同时下载</option>
        </select>
      </label>
      <p class="dlg-hint">
        多个 MOD 一起下载时最多同时跑这么多个；调小可以避免占满带宽，保存后立即生效。
      </p>
      <div class="nk-field">
        <div class="nk-head">
          <span class="nk-label">N 网 API key</span>
          <span class="nk-state" :class="{ on: store.nexus.hasKey }">
            {{ store.nexus.hasKey ? `已保存 ${store.nexus.keyHint}` : '未设置' }}
          </span>
        </div>
        <div class="nk-row">
          <input
            v-model="keyDraft"
            class="nk-input"
            type="password"
            placeholder="粘贴 personal API key"
            spellcheck="false"
            autocomplete="off"
            @keydown.enter.prevent="saveNexusKey"
          />
          <button class="btn ghost sm" type="button" :disabled="!keyDraft.trim()" @click="saveNexusKey">
            保存
          </button>
        </div>
        <p class="nk-hint">
          免费账号也有 key：N 网 → 设置 → API Access。只用于换下载直链与读取 MOD 缩略图（只在本地缓存），不会上传到别处。
        </p>
      </div>
      <p class="d-hint nxm-net-line">
        下载网络出口：<b>{{ nxmNet?.label ?? '检测中…' }}</b>
        <button class="link" type="button" @click="refreshNexusNetwork">重新检测</button>
      </p>
      <div class="d-row vtop">
        <span class="k">下载协议</span>
        <span class="v wrap">
          <span class="deploy-state" :class="nxmStatus?.matches ? 'ok' : 'warn'">
            {{ !nxmStatus ? '检测中…' : nxmStatus.matches ? 'nxm:// 已关联本应用' : 'nxm:// 未关联本应用' }}
          </span>
          <button class="mini" type="button" :disabled="nxmRegBusy" @click="registerNxmHandler">
            {{ nxmRegBusy ? '注册中…' : '重新注册 nxm://' }}
          </button>
        </span>
      </div>
      <p v-if="nxmStatus" class="d-hint">
        {{ nxmStatus.advice }}
        <span v-if="nxmStatus.handler" class="mono">当前：{{ nxmStatus.handler }}</span>
      </p>
      
      
      <template #foot><button class="btn ghost" type="button" @click="settingsOpen = false">取消</button>
        <button class="btn primary" type="button" @click="saveSettings">保存</button>
        </template>
    </Modal>
  </div>
</template>

<style scoped>
.req-filter {
  margin-bottom: 6px;
}
.req-cat {
  width: 100%;
  height: 26px;
  padding: 0 6px;
  font-size: 12.5px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.req-cat:focus {
  border-color: var(--ck-accent);
}

.req-search {
  width: 100%;
  height: 28px;
  padding: 0 9px;
  margin-bottom: 6px;
  font-size: 13.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.req-search:focus {
  border-color: var(--ck-accent);
}
.req-list {
  display: flex;
  flex-direction: column;
  max-height: 168px;
  overflow-y: auto;
  margin-bottom: 8px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
}
.req-empty {
  padding: 12px 10px;
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
  text-align: center;
}
.req-item {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 9px;
  font-size: 13.5px;
  border-bottom: 1px solid var(--ck-line);
}
.req-item:last-child {
  border-bottom: none;
}
.req-item.ext .req-name {
  color: var(--ck-warning);
}
.chip-x {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
  border-radius: var(--ck-radius-s);
  line-height: 1;
}
.chip-x:hover {
  color: var(--ck-danger);
  background: color-mix(in srgb, var(--ck-danger) 12%, transparent);
}
.req-item .chip-x {
  font-size: 11.5px;
  padding: 3px 4px;
}
.req-trigger {
  width: 100%;
  height: 30px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 10px;
  font-size: 13.5px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  cursor: pointer;
}
.req-trigger:hover {
  border-color: var(--ck-accent);
  color: var(--ck-on-surface);
}
.req-caret {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.req-mask {
  position: fixed;
  inset: 0;
  z-index: 69;
}
.req-panel {
  position: fixed;
  z-index: 70;
  padding: 6px;
  border: 1px solid var(--ck-line-strong);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  box-shadow: 0 14px 36px rgba(0, 0, 0, 0.32);
}
.req-options {
  max-height: 220px;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.req-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 8px;
  border: 1px solid transparent;
  border-radius: var(--ck-radius-m);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 13.5px;
  text-align: left;
  cursor: pointer;
}
.req-row:hover {
  background: var(--ck-panel-sunken);
}
.req-row.on {
  background: var(--ck-accent-soft);
}
.req-name {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.req-state {
  font-size: 11.5px;
  color: var(--ck-success);
}
.req-state.off {
  color: var(--ck-on-surface-3);
}
.req-count {
  margin-right: auto;
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
}

.d-pick {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 8px;
  padding: 8px 4px;
}
.d-pick-stat {
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
}
.d-tree-head {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 4px 0 6px;
}
.tree-toggle {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  align-self: flex-start;
  border: none;
  background: transparent;
  padding: 2px 0;
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
  cursor: pointer;
}
.tree-toggle:hover {
  color: var(--ck-on-surface);
}
.tree-legend {
  font-size: 11.5px;
  color: var(--ck-warning);
  border: 1px solid color-mix(in srgb, var(--ck-warning) 45%, transparent);
  border-radius: 999px;
  padding: 0 6px;
}
.tree-legend-line {
  margin: 4px 0 0;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.conf-focus {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 5px 8px;
  margin-bottom: 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-accent-soft);
  font-size: 11.5px;
  color: var(--ck-on-surface-2);
}
.conf-btn {
  display: inline-flex;
  gap: 4px;
  align-items: center;
  border: none;
  background: transparent;
  padding: 0;
  cursor: pointer;
  border-radius: var(--ck-radius-s);
}
.conf-btn:hover {
  outline: 1px solid var(--ck-accent);
  outline-offset: 1px;
}
.req-pill {
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  cursor: pointer;
  font-size: 11.5px;
}
.req-pill:hover {
  border-color: var(--ck-accent);
}
.inst-bar {
  width: 96px;
  height: 4px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  overflow: hidden;
}
.inst-fill {
  display: block;
  height: 100%;
  background: var(--ck-accent);
  transition: width 0.2s linear;
}
.nxm-steps {
  margin: 0 0 8px;
  padding-left: 18px;
  font-size: 12.5px;
  line-height: 1.9;
  color: var(--ck-on-surface-2);
}
.nxm-steps .link,
.warn-line .link {
  border: none;
  background: transparent;
  color: var(--ck-accent);
  font-size: inherit;
  cursor: pointer;
  padding: 0 2px;
  text-decoration: underline;
}

.more-wrap {
  position: relative;
}
.more-mask {
  position: fixed;
  inset: 0;
  z-index: 30;
}
.more-menu {
  position: absolute;
  top: calc(100% + 6px);
  right: 0;
  z-index: 31;
  min-width: 168px;
  padding: 4px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel);
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.28);
  display: flex;
  flex-direction: column;
}
.center-tabs {
  display: flex;
  gap: 2px;
  margin-bottom: 8px;
  border-bottom: 1px solid var(--ck-line);
}
.ctab {
  border: none;
  background: transparent;
  padding: 6px 12px;
  font-size: 13.5px;
  color: var(--ck-on-surface-3);
  cursor: pointer;
  border-bottom: 2px solid transparent;
  margin-bottom: -1px;
}
.ctab.on {
  color: var(--ck-on-surface);
  border-bottom-color: var(--ck-accent);
}

.undo-btn {
  flex: none;
  height: 20px;
  padding: 0 8px;
  font-size: 11.5px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-accent);
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  cursor: pointer;
}
.undo-btn:hover {
  filter: brightness(1.08);
}
.empty .link {
  border: none;
  background: transparent;
  color: var(--ck-accent);
  font-size: inherit;
  cursor: pointer;
  padding: 0 2px;
  text-decoration: underline;
}

.req-input {
  width: 100%;
  padding: 8px;
  font-family: var(--ck-mono, ui-monospace, monospace);
  font-size: 12.5px;
  line-height: 1.7;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  resize: vertical;
  outline: none;
}
.req-input:focus {
  border-color: var(--ck-accent);
}

.rows-scroll {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  outline: none;
}
.rows-scroll:focus-visible {
  box-shadow: inset 0 0 0 2px var(--ck-accent);
}
.v-pad {
  flex: none;
}
.row:focus-visible {
  box-shadow: inset 0 0 0 2px var(--ck-accent);
}
.switch:focus-visible {
  outline: 2px solid var(--ck-accent);
  outline-offset: 2px;
}

.d-meta2 {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  margin: 2px 0 6px;
  font-size: 11.5px;
}
.d-notes {
  flex-basis: 100%;
  margin: 2px 0 0;
  padding: 5px 7px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-3);
  line-height: 1.6;
  white-space: pre-wrap;
}

.edit-form {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.fld {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.fld input,
.fld textarea {
  padding: 6px 8px;
  font-size: 13.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
  resize: vertical;
}
.fld input:focus,
.fld textarea:focus {
  border-color: var(--ck-accent);
}
.fld-2 {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 10px;
}
.scan-block {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 8px 0;
  border-top: 1px solid var(--ck-line);
}
.scan-title {
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
}
.scan-block .btn.sm {
  align-self: flex-start;
}
.scan-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 4px 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  font-size: 12.5px;
}
.scan-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-family: var(--ck-mono, ui-monospace, monospace);
}
.scan-meta {
  flex: none;
}
.scan-del {
  flex: none;
}
.scan-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 4px;
}
.scan-block .scan-del-all {
  color: var(--ck-danger, #ff7a7a);
  border-color: color-mix(in srgb, var(--ck-danger, #ff7a7a) 40%, transparent);
}
.center-sep {
  width: 1px;
  height: 14px;
  background: var(--ck-line);
}
.d-title .mini {
  margin-left: 6px;
  font-weight: 400;
}

.deploy-wrap {
  display: flex;
  align-items: center;
  gap: 6px;
}
.deploy-bar {
  width: 84px;
  height: 4px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  overflow: hidden;
}
.deploy-fill {
  display: block;
  height: 100%;
  background: var(--ck-accent);
  transition: width 0.2s linear;
}

.tree-q {
  width: 100%;
  margin-top: 5px;
  height: 22px;
  padding: 0 7px;
  font-size: 11.5px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.tree-q:focus {
  border-color: var(--ck-accent);
}
.tree-row.conf .tree-rel {
  color: var(--ck-warning);
}
.tree-row.hit {
  background: var(--ck-accent-soft);
  box-shadow: inset 2px 0 0 var(--ck-accent);
}
.conf-row.jump {
  cursor: pointer;
}
.conf-row.jump:hover {
  background: var(--ck-accent-soft);
}
.jump-hint {
  margin-left: auto;
  font-size: 11.5px;
  color: var(--ck-accent);
  opacity: 0;
}
.conf-row.jump:hover .jump-hint {
  opacity: 1;
}

.pick {
  width: 15px;
  height: 15px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--ck-line-strong);
  border-radius: 3px;
  font-size: 11.5px;
  color: var(--ck-accent);
  cursor: pointer;
}
.pick.on {
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.row.picked {
  background: var(--ck-accent-soft);
  box-shadow: inset 2px 0 0 var(--ck-accent);
}
.bulk-bar {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px 10px;
  border-bottom: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  flex-wrap: wrap;
}
.bulk-count {
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
  margin-right: 4px;
}
.bulk-sep {
  width: 1px;
  height: 14px;
  background: var(--ck-line);
  margin: 0 2px;
}
.bulk-select {
  height: 22px;
  padding: 0 5px;
  font-size: 11.5px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  outline: none;
}
.btn.ghost.on {
  color: var(--ck-accent);
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.btn.sm {
  height: 22px;
  padding: 0 8px;
  font-size: 11.5px;
}

.d-empty {
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 24px 18px;
  text-align: center;
}
.d-empty-title {
  font-size: 13.5px;
  color: var(--ck-on-surface-2);
}
.d-empty-sub {
  margin: 0;
  font-size: 11.5px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}

.nxm-input {
  width: 100%;
  padding: 8px 10px;
  font-family: var(--ck-mono, ui-monospace, monospace);
  font-size: 12.5px;
  line-height: 1.6;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  resize: vertical;
  outline: none;
}
.nxm-input:focus {
  border-color: var(--ck-accent);
}

.nxm-queue {
  margin-top: 12px;
  border-top: 1px solid var(--ck-line);
  padding-top: 8px;
}
.nxm-q-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 12.5px;
  font-weight: 600;
  color: var(--ck-on-surface-2);
  margin-bottom: 6px;
}
.nxm-q-row {
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 7px 9px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  margin-bottom: 5px;
}
.nxm-q-line {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.nxm-q-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12.5px;
  color: var(--ck-on-surface);
}
.nxm-q-state {
  flex: none;
  font-size: 11.5px;
  font-weight: 600;
}
.nxm-q-state.downloading { color: var(--ck-accent); }
.nxm-q-state.done { color: var(--ck-success); }
.nxm-q-state.error { color: var(--ck-danger); }
.nxm-q-meta { font-size: 11.5px; color: var(--ck-on-surface-3); }
.nxm-q-err { font-size: 11.5px; color: var(--ck-danger); word-break: break-word; }

.pend-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  max-height: 300px;
  overflow-y: auto;
}
.pend-row {
  display: flex;
  align-items: flex-start;
  gap: 9px;
  padding: 8px 10px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  cursor: pointer;
}
.pend-row:hover {
  border-color: var(--ck-line-strong);
}
.pend-row.error {
  cursor: default;
  border-color: color-mix(in srgb, var(--ck-danger) 40%, var(--ck-line));
  background: color-mix(in srgb, var(--ck-danger) 6%, transparent);
}
.pend-check {
  width: 15px;
  height: 15px;
  flex: none;
  margin-top: 1px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--ck-line-strong);
  border-radius: 3px;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.pend-check.on {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.pend-row.error .pend-check {
  border-color: var(--ck-danger);
  color: var(--ck-danger);
}
.pend-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.pend-name {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 13.5px;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.pend-sub {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  align-items: center;
}
.pend-sub.err {
  color: var(--ck-danger);
  white-space: normal;
}
.pend-root {
  font-family: var(--ck-mono, ui-monospace, monospace);
  background: var(--ck-panel-sunken);
  border-radius: 3px;
  padding: 0 4px;
}
.pend-warn {
  color: var(--ck-warning);
}
.pend-opts {
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 8px 0 2px;
  flex-wrap: wrap;
}
.opt {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
}
.opt-hint {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
}
.opt select {
  height: 24px;
  padding: 0 6px;
  font-size: 12.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.drop-mask {
  position: fixed;
  inset: 0;
  z-index: 80;
  background: color-mix(in srgb, var(--ck-bg) 72%, transparent);
  backdrop-filter: blur(2px);
  display: flex;
  align-items: center;
  justify-content: center;
  pointer-events: none;
}
.drop-box {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding: 34px 46px;
  border: 2px dashed var(--ck-accent);
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
}
.drop-icon {
  font-size: 24px;
  color: var(--ck-accent);
}
.drop-title {
  font-size: 14.5px;
  color: var(--ck-on-surface);
}
.drop-sub {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}

.col-drag,
.col-up,
.col-down,
.col-on {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}
.col-up,
.col-down,
.col-on {
  text-align: center;
}
.col-up .mini,
.col-down .mini {
  width: 22px;
  height: 20px;
}
.col-on {
  display: flex;
  justify-content: center;
}
.list-head .col-drag {
  font-size: 11px;
  letter-spacing: 0;
}

.ctx-scrim {
  position: fixed;
  inset: 0;
  z-index: 60;
}
.ctx-menu {
  position: fixed;
  z-index: 61;
  min-width: 178px;
  padding: 4px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel);
  box-shadow: var(--ck-shadow-lg, 0 12px 32px rgba(0, 0, 0, 0.24));
  display: flex;
  flex-direction: column;
  gap: 1px;
}
.ctx-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 6px 9px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12.5px;
  text-align: left;
  cursor: pointer;
}
.ctx-item:hover {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.ctx-item.danger:hover {
  background: color-mix(in srgb, var(--ck-danger) 14%, transparent);
  color: var(--ck-danger);
}
.ctx-hint {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
}
.ctx-sep {
  height: 1px;
  margin: 3px 4px;
  background: var(--ck-line);
}
.ov-list {
  display: flex;
  flex-direction: column;
  gap: 3px;
  max-height: 300px;
  overflow-y: auto;
}
.ov-row {
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 7px 9px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12.5px;
  cursor: pointer;
  text-align: left;
}
.ov-row:hover {
  border-color: var(--ck-line-strong);
}
.ov-row.on {
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.ov-row.none {
  opacity: 0.66;
}
.ov-row.blocked {
  opacity: 0.5;
  cursor: not-allowed;
}
.ov-check {
  width: 14px;
  height: 14px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--ck-line-strong);
  border-radius: 3px;
  font-size: 11.5px;
  color: var(--ck-accent);
  flex: none;
}
.ov-row.on .ov-check {
  border-color: var(--ck-accent);
}
.ov-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ov-shared {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
  flex: none;
}
.ov-warn {
  font-size: 10.5px;
  color: var(--ck-warning);
  flex: none;
}
.tag-chip.rule {
  background: color-mix(in srgb, var(--ck-warning) 16%, transparent);
  color: var(--ck-warning);
}

.switch.sm.mixed {
  background: linear-gradient(
    90deg,
    var(--ck-accent) 0 50%,
    var(--ck-line-strong) 50% 100%
  );
}
.switch.sm.mixed::after {
  left: 7px;
}

.sort-pick {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  flex: none;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.sort-pick select {
  height: 24px;
  padding: 0 6px;
  font-size: 12.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.list-search {
  display: flex;
  align-items: center;
  gap: 8px;
}
.view-note {
  padding: 6px 12px;
  font-size: 11.5px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
  background: var(--ck-panel-sunken);
  border-bottom: 1px solid var(--ck-line);
}
.link {
  border: none;
  background: transparent;
  color: var(--ck-accent);
  font-size: 11.5px;
  cursor: pointer;
  padding: 0;
  text-decoration: underline;
}

.prio-btn {
  border: 1px dashed var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 12.5px;
  font-variant-numeric: tabular-nums;
  border-radius: var(--ck-radius-s);
  padding: 1px 4px;
  cursor: pointer;
  min-width: 20px;
}
.prio-btn:hover {
  border-color: var(--ck-line-strong);
  color: var(--ck-accent);
}
.prio-input {
  width: 46px;
  height: 20px;
  padding: 0 2px;
  text-align: center;
  font-size: 12.5px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-accent);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  outline: none;
}
.prio-input::-webkit-outer-spin-button,
.prio-input::-webkit-inner-spin-button {
  -webkit-appearance: none;
  margin: 0;
}
.prio-input.inline {
  width: 60px;
  height: 22px;
  font-size: 12.5px;
}
.prio-line {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  white-space: nowrap;
}

.group {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 2px 6px 2px 2px;
  border: 1px solid var(--ck-line);
  border-radius: 999px;
}
.group.on {
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.group.mixed {
  opacity: 0.62;
}
.group-name {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11.5px;
  padding: 2px 4px 2px 8px;
  cursor: pointer;
}
.bundle.on .group-name {
  color: var(--ck-accent);
}
.switch.sm {
  width: 24px;
  height: 14px;
}
.switch.sm::after {
  width: 10px;
  height: 10px;
}
.switch.sm.on::after {
  transform: translateX(10px);
}
.row.blocked .nm,
.row.blocked .col-cat {
  opacity: 0.55;
}
.warn-hint {
  color: var(--ck-warning);
}

.grip {
  width: 14px;
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
  line-height: 1;
  letter-spacing: -1px;
  cursor: grab;
  user-select: none;
  flex: none;
}
.grip:active {
  cursor: grabbing;
}
.row.dragging {
  opacity: 0.45;
  background: var(--ck-accent-soft);
}
.row.drop-before {
  box-shadow: inset 0 2px 0 var(--ck-accent);
}
.row.drop-after {
  box-shadow: inset 0 -2px 0 var(--ck-accent);
}
.tag-chip {
  font-size: 10.5px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  flex: none;
}
.tag-bar {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px 10px;
  border-bottom: 1px solid var(--ck-line);
  flex-wrap: wrap;
}
.tag-bar-label {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.tag-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  border: 1px solid var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface-2);
  border-radius: 999px;
  padding: 2px 4px 2px 8px;
  font-size: 11.5px;
  cursor: pointer;
}
.tag-btn.on {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.tag-count {
  color: var(--ck-on-surface-3);
  font-variant-numeric: tabular-nums;
}
.tag-power {
  font-size: 10.5px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
}
.tag-power:hover {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.tag-power.off {
  background: color-mix(in srgb, var(--ck-success) 16%, transparent);
  color: var(--ck-success);
}
.tag-pick {
  font-size: 11.5px;
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
}
.tag-pick.on {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.tag-input {
  width: 82px;
  height: 20px;
  padding: 0 7px;
  font-size: 11.5px;
  border-radius: 999px;
  border: 1px dashed var(--ck-line-strong);
  background: transparent;
  color: var(--ck-on-surface);
  outline: none;
}
.d-row.vtop {
  align-items: flex-start;
}
.d-row .v.wrap {
  flex-wrap: wrap;
  display: flex;
  gap: 4px;
}

.d-row .v .nowrap {
  white-space: nowrap;
}

.sw-label {
  margin-left: 6px;
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
}
.d-row .v {
  display: flex;
  align-items: center;
  gap: 4px;
}

.game-note {
  font-size: 11.5px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
  padding: 6px 8px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
}

.list-search {
  padding: 7px 10px;
  border-bottom: 1px solid var(--ck-line);
}
.list-search input {
  flex: 1;
  min-width: 0;
  height: 26px;
  padding: 0 9px;
  font-size: 12.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.row.over {
  box-shadow: inset 0 2px 0 var(--ck-accent);
}
.d-select {
  height: 24px;
  padding: 0 6px;
  font-size: 12.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.conf-mods {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 1px;
  max-width: 46%;
}
.conf-arch {
  font-size: 10.5px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 100%;
}

.center-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.center-actions .btn.sm {
  height: 24px;
  padding: 0 10px;
  font-size: 12.5px;
}
.center-block {
  display: flex;
  flex-direction: column;
  gap: 6px;
  border-top: 1px solid var(--ck-line);
  padding-top: 10px;
}
.block-title {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.block-title .muted {
  font-weight: 400;
  margin-left: 4px;
}
.fw-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  gap: 4px 14px;
}
.fw-row {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
}
.fw-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--ck-line-strong);
  flex: none;
}
.fw-dot.ok {
  background: var(--ck-success);
}
.fw-name {
  color: var(--ck-on-surface);
  min-width: 74px;
  flex: none;
}
.fw-path {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  flex: 1;
  min-width: 0;
}
.fw-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.fw-auto {
  height: 24px;
  padding: 0 10px;
  font-size: 12.5px;
  border-color: color-mix(in srgb, var(--ck-accent) 45%, transparent);
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 600;
}
.fw-auto:hover:not(:disabled) {
  background: color-mix(in srgb, var(--ck-accent) 24%, transparent);
  color: #fff;
}
.fw-all-ok {
  font-size: 11.5px;
  color: var(--ck-success);
  flex: none;
}
.fw-status {
  margin-left: auto;
  flex: none;
  display: inline-flex;
  align-items: center;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}
.fw-status.downloading,
.fw-status.installing,
.fw-status.queued {
  color: var(--ck-accent);
}
.fw-status.done {
  color: var(--ck-success);
}
.fw-err {
  color: var(--ck-danger);
}
.fw-dot.busy {
  background: var(--ck-accent);
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--ck-accent) 28%, transparent);
  animation: fw-pulse 1.1s ease-in-out infinite;
}
.fw-dot.err {
  background: var(--ck-danger);
}
@keyframes fw-pulse {
  0%,
  100% {
    opacity: 0.35;
  }
  50% {
    opacity: 1;
  }
}
.fw-dl {
  height: 20px;
  padding: 0 8px;
  border-radius: 6px;
  border: 1px solid color-mix(in srgb, var(--ck-accent) 45%, transparent);
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-family: var(--ck-font);
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease;
}
.fw-dl:hover:not(:disabled) {
  background: color-mix(in srgb, var(--ck-accent) 26%, transparent);
  color: #fff;
}
.fw-dl:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
.fw-page {
  margin-left: 6px;
  height: 20px;
  padding: 0 8px;
  border-radius: 6px;
  border: 1px solid var(--ck-outline);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-family: var(--ck-font);
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
  transition: background 140ms ease, color 140ms ease;
}
.fw-page:hover {
  background: var(--ck-surface-2);
  color: var(--ck-on-surface);
}
.order-list {
  display: flex;
  flex-direction: column;
  gap: 3px;
  max-height: 132px;
  overflow-y: auto;
}
.order-row {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12.5px;
}
.order-idx {
  width: 16px;
  color: var(--ck-on-surface-3);
  font-variant-numeric: tabular-nums;
}
.order-file {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.redmod-note {
  font-size: 11.5px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}
.prof-row {
  display: flex;
  gap: 8px;
}
.prof-row .cat-input {
  flex: 1;
  margin-top: 0;
}
.prof-item {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12.5px;
}
.prof-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.drift-bar {
  padding: 8px 12px;
  border-radius: var(--ck-radius-m);
  background: color-mix(in srgb, var(--ck-warning) 14%, transparent);
  color: var(--ck-warning);
  font-size: 12.5px;
  line-height: 1.6;
}
.install-sum {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 13.5px;
}
.roots {
  display: flex;
  flex-direction: column;
  gap: 4px;
  max-height: 160px;
  overflow-y: auto;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  padding: 8px 10px;
}
.root-row {
  display: flex;
  gap: 10px;
  font-size: 12.5px;
}
.root-row code {
  min-width: 84px;
  color: var(--ck-on-surface);
}
.warn-line {
  margin: 0;
  font-size: 12.5px;
  line-height: 1.6;
  color: var(--ck-warning);
}
.conf-tabs {
  display: flex;
  gap: 8px;
}
.conf-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 220px;
  overflow-y: auto;
}
.conf-title {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
}
.conf-row {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 12.5px;
}
.conf-rel {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ck-on-surface);
}
.chain {
  display: flex;
  align-items: center;
  gap: 3px;
  flex-wrap: wrap;
  justify-content: flex-end;
  max-width: 55%;
}
.chain .pill {
  font-size: 11.5px;
}
.chain .pill.win {
  background: color-mix(in srgb, var(--ck-success) 18%, transparent);
  color: var(--ck-success);
}
.arrow {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
}
.d-sub {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
  margin-top: 2px;
}
.tree {
  display: flex;
  flex-direction: column;
  gap: 2px;
  max-height: 200px;
  overflow-y: auto;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  padding: 6px 8px;
  font-size: 11.5px;
}
.tree-row {
  display: flex;
  gap: 8px;
}
.tree-rel {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ck-on-surface);
  user-select: text;
}
.tree-size {
  color: var(--ck-on-surface-3);
  flex: none;
}
.tree-more {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
}
.badge-dot {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 15px;
  height: 15px;
  padding: 0 4px;
  margin-left: 5px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--ck-warning) 18%, transparent);
  color: var(--ck-warning);
  font-size: 10.5px;
  font-weight: 600;
}
.mini.danger {
  color: var(--ck-danger);
  border-color: color-mix(in srgb, var(--ck-danger) 40%, transparent);
}
.mods-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  height: 100%;
  padding: 0 24px 20px;
}
.mods-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
}
.mods-bar.warn {
  border-color: color-mix(in srgb, var(--ck-danger) 40%, transparent);
}
.mods-bar .dot {
  width: 6px;
  height: 6px;
  border-radius: 3px;
  background: var(--ck-success);
}
.mods-bar.warn .dot {
  background: var(--ck-danger);
}
.deploy-state {
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 12.5px;
  font-weight: 600;
  white-space: nowrap;
  border: 1px solid transparent;
}
.deploy-state.ok {
  color: var(--ck-success);
  background: color-mix(in srgb, var(--ck-success) 12%, transparent);
  border-color: color-mix(in srgb, var(--ck-success) 30%, transparent);
}
.deploy-state.busy {
  color: var(--ck-accent);
  background: color-mix(in srgb, var(--ck-accent) 12%, transparent);
  border-color: color-mix(in srgb, var(--ck-accent) 30%, transparent);
}
.deploy-state.warn {
  color: var(--ck-warning);
  background: color-mix(in srgb, var(--ck-warning) 12%, transparent);
  border-color: color-mix(in srgb, var(--ck-warning) 30%, transparent);
}
.deploy-state.err {
  color: var(--ck-danger);
  background: color-mix(in srgb, var(--ck-danger) 12%, transparent);
  border-color: color-mix(in srgb, var(--ck-danger) 30%, transparent);
}
.bar-main {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}
.bar-main b {
  font-weight: 600;
  color: var(--ck-on-surface);
}
.warn-text {
  color: var(--ck-danger);
}
.sep {
  color: var(--ck-on-surface-3);
}
.note {
  margin-left: auto;
  color: var(--ck-accent);
}
.note.error {
  color: var(--ck-danger);
}
.bar-x {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
}
.mods-split {
  position: relative;
  display: grid;
  grid-template-columns: var(--cat-w, 208px) minmax(0, 1fr) 244px;
  gap: 12px;
  flex: 1;
  min-height: 0;
}
/* 左侧栏宽度可拖动：拖柄贴在分类栏右边缘（绝对定位在栏间距上，不影响内容布局） */
.mods-page .cat-resizer {
  position: absolute;
  top: 0;
  bottom: 0;
  left: calc(var(--cat-w, 208px) - 6px);
  width: 14px;
  z-index: 6;
  display: flex;
  align-items: center;
  justify-content: center;
  cursor: col-resize;
  touch-action: none;
}
.mods-page .cat-resizer::after {
  content: '';
  width: 2px;
  height: 34px;
  border-radius: 2px;
  background: rgba(255, 215, 94, 0.24);
  transition: background 0.15s ease, height 0.15s ease;
}
.mods-page .cat-resizer:hover::after,
.mods-page .cat-resizer:active::after {
  height: 64px;
  background: var(--m-gold);
}
.cat-pane,
.list-pane,
.detail-pane {
  border: 1px solid rgba(255, 215, 94, 0.13);
  border-radius: var(--ck-radius-l);
  background: rgba(16, 13, 8, 0.32);
  min-height: 0;
  display: flex;
  flex-direction: column;
}
.cat-pane {
  padding: 10px;
  gap: 2px;
}
.pane-title {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
  padding: 2px 6px 6px;
}
.cat-row {
  display: flex;
  align-items: center;
  gap: 6px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 13.5px;
  padding: 5px 6px;
  border-radius: var(--ck-radius-m);
  cursor: pointer;
  text-align: left;
}
.cat-row:hover {
  background: var(--ck-panel-sunken);
}
.cat-row.on {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.cat-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cat-row .n {
  margin-left: auto;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.cat-x {
  display: none;
  flex: none;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.cat-row .n {
  flex: none;
}
.cat-row:hover .cat-x {
  display: inline;
}
.cat-x:hover {
  color: var(--ck-danger);
}
.cat-input {
  margin-top: 6px;
  height: 26px;
  padding: 0 8px;
  font-size: 12.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.list-pane {
  overflow: hidden;
}
.list-head,
.row {
  display: grid;
  /* 拖动 34 | 封面 64 | MOD 1fr | 分类 96 | 标签 118 | MOD组 118 | 覆盖 64 | 冲突 108 | 上移 34 | 下移 34 | 启用 40 */
  grid-template-columns: 36px 66px minmax(0, 1fr) 104px 128px 128px 70px 112px 36px 36px 44px;
  align-items: center;
  gap: 8px;
  padding: 7px 12px;
  font-size: 13.5px;
}
.list-head {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
  border-bottom: 1px solid var(--ck-line);
}
.row {
  border: none;
  background: transparent;
  color: var(--ck-on-surface);
  border-bottom: 1px solid var(--ck-line);
  cursor: pointer;
  text-align: left;
  width: 100%;
}
.row:hover {
  background: var(--ck-panel-sunken);
}
.row.on {
  background: var(--ck-accent-soft);
}
.row.off {
  opacity: 0.5;
}
.col-pri {
  color: var(--ck-on-surface-3);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.col-name {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}
.nm {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ver {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.tag-empty {
  font-size: 10.5px;
  padding: 1px 5px;
  border-radius: 999px;
  border: 1px dashed var(--ck-line-strong);
  color: var(--ck-on-surface-3);
}
.col-cat {
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.pill {
  font-size: 11.5px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
}
.pill.warn {
  background: color-mix(in srgb, var(--ck-warning) 16%, transparent);
  color: var(--ck-warning);
}
.pill.danger {
  background: color-mix(in srgb, var(--ck-danger) 14%, transparent);
  color: var(--ck-danger);
}
.muted {
  color: var(--ck-on-surface-3);
  font-size: 12.5px;
}
.col-act {
  display: flex;
  gap: 2px;
  justify-content: flex-end;
}
.mini {
  border: 1px solid var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface-2);
  border-radius: var(--ck-radius-s);
  font-size: 11.5px;
  height: 18px;
  min-width: 18px;
  cursor: pointer;
  line-height: 1;
}
.mini:hover {
  border-color: var(--ck-line-strong);
}
.mini.wide {
  width: 100%;
  height: 26px;
}
.switch {
  width: 28px;
  height: 16px;
  border-radius: 999px;
  background: var(--ck-line-strong);
  position: relative;
  cursor: pointer;
}
.switch::after {
  content: '';
  position: absolute;
  top: 2px;
  left: 2px;
  width: 12px;
  height: 12px;
  border-radius: 50%;
  background: var(--ck-panel);
  transition: transform var(--ck-dur) var(--ck-ease);
}
.switch.on {
  background: var(--ck-accent);
}
.switch.on::after {
  transform: translateX(12px);
}
.detail-pane {
  padding: 12px;
  gap: 8px;
  overflow-y: auto;
}
.d-title {
  font-size: 14.5px;
  font-weight: 600;
  user-select: text;
}
.d-meta {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.d-row {
  display: flex;
  gap: 8px;
  font-size: 12.5px;
}
.d-row .k {
  width: 52px;
  color: var(--ck-on-surface-3);
  flex: none;
}
.d-row .v {
  color: var(--ck-on-surface);
}
.d-hint {
  margin-top: 4px;
  font-size: 11.5px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}
.d-foot {
  margin-top: auto;
}
.d-empty {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
  padding: 20px 0;
  text-align: center;
}
.d-new {
  margin-top: auto;
  padding-top: 10px;
  border-top: 1px dashed var(--ck-line);
}
.empty {
  padding: 28px 16px;
  font-size: 13.5px;
  color: var(--ck-on-surface-2);
}
.empty-sub {
  margin-top: 6px;
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
}
.field {
  display: flex;
  flex-direction: column;
  gap: 5px;
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
}
.field input,
.field select {
  height: 30px;
  padding: 0 10px;
  font-size: 13.5px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.dlg-hint {
  margin: 0;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}

/* ==========================================================================
 * MOD 工作区视觉改造（v0.3.87）—— 夜之城控制台
 * 独立暗色皮肤：只作用于 .mods-page 与其后代，不改全局令牌。
 * 通过把 --ck-* 重绑为暗色霓虹，页面里既有的按钮/输入/树/弹层层控件自动跟随。
 * ========================================================================== */
.mods-page {
  /* 配色随模块主题走：取壳上的 --m-accent（MOD 管理 = 夜之城橄榄金） */
  --m-gold: var(--m-accent, #ffd75e);
  --m-flare: #ff9f43;
  --m-bg: #0a0906;
  --m-panel: rgba(22, 19, 12, 0.88);
  --m-panel-2: rgba(32, 27, 16, 0.8);
  --m-line: rgba(255, 215, 94, 0.14);
  --m-line-2: rgba(255, 224, 130, 0.3);
  --m-text: #f5f1e6;
  --m-text-2: #bdb49f;
  --m-text-3: #8f8873;
  --m-cyan: var(--m-gold);
  --m-pink: var(--m-flare);
  --m-amber: #ffc857;
  --m-mint: #3df0a5;
  --m-mono: ui-monospace, 'Cascadia Code', 'JetBrains Mono', 'SF Mono', Consolas, monospace;

  /* 局部重绑全局令牌：暗色 + 模块强调色 */
  --ck-panel: #1b1710;
  --ck-panel-solid: #1b1710;
  --ck-panel-sunken: rgba(255, 255, 255, 0.045);
  --ck-panel-hover: rgba(255, 255, 255, 0.08);
  --ck-on-surface: var(--m-text);
  --ck-on-surface-2: var(--m-text-2);
  --ck-on-surface-3: var(--m-text-3);
  --ck-line: var(--m-line);
  --ck-line-strong: var(--m-line-2);
  --ck-accent: var(--m-gold);
  --ck-accent-hover: #fff0b8;
  --ck-accent-soft: rgba(255, 215, 94, 0.12);
  --ck-accent-contrast: #221a02;
  --ck-success: var(--m-mint);
  --ck-warning: var(--m-amber);
  --ck-danger: #ff7a7a;
  --ck-danger-soft: rgba(255, 122, 122, 0.14);
  --ck-track: rgba(255, 255, 255, 0.1);
  --ck-focus-ring: 0 0 0 2px rgba(255, 215, 94, 0.55);

  position: relative;
  isolation: isolate;
  color-scheme: dark;
  gap: 10px;
  padding: 4px 6px 10px;
  border-radius: 0;
  border: none;
  background: transparent;
  color: var(--m-text);
  box-shadow: none;
}
.mods-page::before {
  display: none;
}
.mods-page ::-webkit-scrollbar {
  width: 8px;
  height: 8px;
}
.mods-page ::-webkit-scrollbar-track {
  background: transparent;
}
.mods-page ::-webkit-scrollbar-thumb {
  background: linear-gradient(180deg, rgba(255, 159, 67, 0.55), rgba(255, 215, 94, 0.55));
  border-radius: 999px;
  border: 2px solid transparent;
  background-clip: padding-box;
}
.mods-page ::-webkit-scrollbar-thumb:hover {
  background: linear-gradient(180deg, rgba(255, 159, 67, 0.85), rgba(255, 215, 94, 0.85));
  background-clip: padding-box;
}

/* ---- 自定义页头 ---- */
/* 切换游戏：当前游戏名 + 双向箭头，金色描边 */
.mods-page .game-switch {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  border-color: color-mix(in srgb, var(--m-gold) 34%, transparent);
  background: color-mix(in srgb, var(--m-gold) 10%, transparent);
  color: #fff3c9;
}
.mods-page .game-switch:hover {
  border-color: color-mix(in srgb, var(--m-gold) 58%, transparent);
  background: color-mix(in srgb, var(--m-gold) 18%, transparent);
  color: #fff;
}
.game-switch .gs-ico {
  width: 13px;
  height: 13px;
  flex: none;
  color: var(--m-gold);
}
.game-switch .gs-name {
  max-width: 150px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-weight: 600;
}
.game-switch .gs-hint {
  font-family: var(--m-mono);
  font-size: 10.5px;
  padding: 2px 5px;
  border-radius: 5px;
  background: color-mix(in srgb, var(--m-gold) 18%, transparent);
  color: var(--m-gold);
}

.mods-page .mods-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex: none;
  min-height: 54px;
  padding: 2px 2px 0;
}
.mh-left {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
}
.mh-back {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  height: 28px;
  padding: 0 10px 0 6px;
  border-radius: 8px;
  border: 1px solid var(--m-line);
  background: rgba(14, 12, 8, 0.65);
  color: var(--m-text-2);
  font-size: 12.5px;
  cursor: pointer;
  transition: border-color var(--ck-dur) var(--ck-ease), color var(--ck-dur) var(--ck-ease),
    background var(--ck-dur) var(--ck-ease);
}
.mh-back:hover {
  color: var(--m-gold);
  border-color: rgba(255, 215, 94, 0.45);
  background: rgba(255, 215, 94, 0.08);
}
.mh-back-arrow {
  font-size: 16.5px;
  line-height: 1;
}
.mh-titles {
  min-width: 0;
}
.mh-eyebrow {
  display: flex;
  align-items: center;
  gap: 6px;
  font: 600 9.5px/1 var(--m-mono);
  letter-spacing: 0.18em;
  text-transform: uppercase;
  color: var(--m-gold);
  white-space: nowrap;
  opacity: 0.92;
}
.mh-eyebrow .sig {
  font-size: 7px;
  color: var(--m-flare);
  text-shadow: 0 0 8px var(--m-flare);
}
.mh-slash {
  color: var(--m-text-3);
}
.mh-game {
  color: var(--m-text-2);
  overflow: hidden;
  text-overflow: ellipsis;
  max-width: 220px;
}
.mh-title-row {
  display: flex;
  align-items: baseline;
  gap: 10px;
  margin-top: 4px;
  min-width: 0;
}
.mh-title-row h1 {
  margin: 0;
  font-size: 25px;
  line-height: 1.05;
  font-weight: 800;
  letter-spacing: 0.02em;
  background: linear-gradient(92deg, #ffffff 0%, #fff0b8 55%, var(--m-gold) 100%);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
  filter: drop-shadow(0 0 12px rgba(255, 215, 94, 0.25));
  white-space: nowrap;
}
.mh-count {
  font: 500 10px/1 var(--m-mono);
  letter-spacing: 0.08em;
  color: var(--m-text-3);
  white-space: nowrap;
}
.mh-count b {
  color: var(--m-amber);
  font-weight: 700;
  font-size: 13.5px;
}
.mh-count-sep {
  margin: 0 3px;
  color: var(--m-text-3);
}
.mh-actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 7px;
}
.mods-page .deploy-chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 26px;
  padding: 0 9px;
  border-radius: 999px;
  border: 1px solid var(--m-line);
  background: rgba(14, 12, 8, 0.55);
  color: var(--m-text-2);
  font-size: 12px;
  font-weight: 600;
  white-space: nowrap;
  max-width: 260px;
  overflow: hidden;
  text-overflow: ellipsis;
}
.mods-page .deploy-chip .deploy-dot {
  flex: none;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.mods-page .deploy-chip.ok {
  color: #7ee8c0;
  border-color: rgba(61, 240, 165, 0.35);
  background: rgba(61, 240, 165, 0.08);
}
.mods-page .deploy-chip.busy {
  color: var(--m-gold);
  border-color: rgba(255, 215, 94, 0.4);
  background: rgba(255, 215, 94, 0.1);
}
.mods-page .deploy-chip.warn {
  color: #ffd166;
  border-color: rgba(255, 209, 102, 0.38);
  background: rgba(255, 209, 102, 0.09);
}
.mods-page .deploy-chip.err {
  color: #ff8aac;
  border-color: rgba(255, 107, 149, 0.4);
  background: rgba(255, 107, 149, 0.12);
}
.mods-page .mh-actions .btn {
  height: 31px;
  padding: 0 12px;
  border-radius: 8px;
  font-size: 13px;
  background: rgba(14, 12, 8, 0.62);
  border: 1px solid var(--m-line);
  color: var(--m-text-2);
}
.mods-page .mh-actions .btn:hover:not(:disabled) {
  color: #fff;
  border-color: var(--m-line-2);
  background: rgba(255, 215, 94, 0.09);
}
.mods-page .mh-actions .install-btn {
  border-color: rgba(255, 159, 67, 0.45);
  color: #ffc27a;
  background: rgba(255, 159, 67, 0.08);
}
.mods-page .mh-actions .install-btn:hover:not(:disabled) {
  border-color: rgba(255, 159, 67, 0.8);
  background: rgba(255, 159, 67, 0.18);
  color: #fff;
  box-shadow: 0 0 16px rgba(255, 159, 67, 0.22);
}
.mods-page .mh-actions .btn.primary {
  border: none;
  background: linear-gradient(92deg, var(--m-gold) 0%, #ffc061 100%);
  color: #221a02;
  font-weight: 800;
  box-shadow: 0 0 18px rgba(255, 215, 94, 0.32), inset 0 1px 0 rgba(255, 255, 255, 0.35);
}
.mods-page .mh-actions .btn.primary:hover:not(:disabled) {
  filter: brightness(1.07);
  background: linear-gradient(92deg, var(--m-gold) 0%, #ffc061 100%);
  color: #221a02;
  box-shadow: 0 0 24px rgba(255, 215, 94, 0.45);
}
.mods-page .mh-actions .btn.on {
  border-color: rgba(255, 215, 94, 0.5);
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.1);
}
.mods-page .more-menu {
  background: #1c1810;
  border-color: rgba(255, 215, 94, 0.28);
  box-shadow: 0 18px 40px rgba(0, 0, 0, 0.55);
}
.mods-page .more-menu .ctx-item {
  color: var(--m-text-2);
}
 .mods-page .mh-actions .settings-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}
.mods-page .mh-actions .settings-btn .sb-ico {
  width: 13px;
  height: 13px;
  opacity: 0.85;
}
.mods-page .mh-actions .install-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.mods-page .mh-actions .install-btn .caret {
  font-size: 10.5px;
  line-height: 1;
  opacity: 0.8;
  transform: translateY(1px);
}
.mods-page .install-menu {
  min-width: 208px;
}
.mods-page .install-menu .ctx-item {
  padding: 7px 9px;
}
.mods-page .install-menu .ctx-hint {
  font-family: var(--m-mono);
  font-size: 8.5px;
  color: var(--m-text-3);
  letter-spacing: 0.04em;
}
.chip-btn.on {
  border-color: rgba(255, 215, 94, 0.55);
  background: rgba(255, 215, 94, 0.14);
  color: var(--m-gold);
  box-shadow: 0 0 12px rgba(255, 215, 94, 0.18);
}
.chip-btn.on:hover:not(:disabled) {
  border-color: rgba(255, 215, 94, 0.8);
  background: rgba(255, 215, 94, 0.22);
  color: #fff3c9;
}
.mods-page .more-menu .ctx-item:hover {
  background: rgba(255, 215, 94, 0.1);
  color: #fff;
}

/* ---- 系统状态条 ---- */
.mods-page .mods-bar {
  flex: none;
  gap: 7px;
  padding: 7px 11px;
  border-radius: 10px;
  border: 1px solid var(--m-line);
  background: rgba(12, 10, 6, 0.72);
  font-family: var(--m-mono);
  font-size: 11.5px;
  letter-spacing: 0.01em;
  color: var(--m-text-2);
}
.mods-page .mods-bar .bar-tag {
  flex: none;
  padding: 1px 6px;
  border-radius: 4px;
  border: 1px solid rgba(255, 215, 94, 0.35);
  color: var(--m-gold);
  font-size: 8.5px;
  letter-spacing: 0.14em;
}
.mods-page .mods-bar .dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--m-mint);
  box-shadow: 0 0 8px var(--m-mint);
}
.mods-page .mods-bar.warn {
  border-color: rgba(255, 107, 149, 0.4);
}
.mods-page .mods-bar.warn .dot {
  background: var(--ck-danger);
  box-shadow: 0 0 8px var(--ck-danger);
}
.mods-page .bar-main b {
  color: var(--m-text);
  font-weight: 600;
}
.mods-page .deploy-state {
  font-family: var(--m-mono);
  font-size: 11px;
  letter-spacing: 0.03em;
  padding: 2px 7px;
  border-radius: 5px;
}
.mods-page .drift-bar {
  flex: none;
  padding: 7px 12px;
  border-radius: 9px;
  border: 1px solid rgba(255, 209, 102, 0.28);
  background: rgba(255, 209, 102, 0.08);
  color: #ffe2a0;
  font-size: 12px;
}
.mods-page .deploy-bar {
  background: rgba(255, 255, 255, 0.08);
}
.mods-page .deploy-fill {
  background: linear-gradient(90deg, var(--m-flare), var(--m-gold));
  box-shadow: 0 0 10px rgba(255, 215, 94, 0.45);
}

/* ---- 三栏骨架 ---- */
.mods-page .mods-split {
  grid-template-columns: var(--cat-w, 208px) minmax(0, 1fr) 308px;
  gap: 10px;
}
.mods-page .cat-pane,
.mods-page .list-pane,
.mods-page .detail-pane {
  border: 1px solid var(--m-line);
  border-radius: 12px;
  background: var(--m-panel);
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.04), 0 10px 30px rgba(0, 0, 0, 0.22);
}

/* ---- 左：统计 + 分类 ---- */
.mods-page .cat-pane {
  padding: 12px 10px;
  gap: 2px;
  overflow-y: auto;
}
.mods-page .pane-title {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 2px 6px 8px;
  font: 600 9px/1 var(--m-mono);
  letter-spacing: 0.18em;
  text-transform: uppercase;
  color: var(--m-text-3);
}
.mods-page .pane-title::before {
  content: '';
  width: 5px;
  height: 5px;
  border-radius: 1px;
  background: var(--m-gold);
  box-shadow: 0 0 8px var(--m-gold);
}
.cat-stats {
  padding: 2px 2px 10px;
  margin-bottom: 6px;
  border-bottom: 1px solid var(--m-line);
}
.stat-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
  padding: 0 4px;
}
.stat {
  padding: 8px 4px 6px;
  border-radius: 8px;
  border: 1px solid var(--m-line);
  background: rgba(255, 255, 255, 0.035);
  text-align: center;
}
.stat b {
  display: block;
  font: 700 16px/1.1 var(--m-mono);
  color: var(--m-text);
}
.stat span {
  display: block;
  margin-top: 3px;
  font-size: 10.5px;
  color: var(--m-text-3);
  letter-spacing: 0.04em;
}
.stat.on b {
  color: var(--m-mint);
  text-shadow: 0 0 12px rgba(61, 240, 165, 0.45);
}
.stat.off b {
  color: var(--m-text-3);
}
.mods-page .cat-row {
  position: relative;
  padding: 6px 8px;
  border-radius: 8px;
  border: 1px solid transparent;
  color: var(--m-text-2);
  font-size: 13.5px;
  transition: background var(--ck-dur) var(--ck-ease), color var(--ck-dur) var(--ck-ease),
    border-color var(--ck-dur) var(--ck-ease);
}
.mods-page .cat-row:hover {
  background: rgba(255, 255, 255, 0.05);
  color: var(--m-text);
}
.mods-page .cat-row.on {
  background: linear-gradient(90deg, rgba(255, 215, 94, 0.17), rgba(255, 215, 94, 0.03));
  border-color: rgba(255, 215, 94, 0.38);
  color: #fff0b8;
}
.mods-page .cat-row.on::before {
  content: '';
  position: absolute;
  left: -1px;
  top: 8px;
  bottom: 8px;
  width: 2px;
  border-radius: 2px;
  background: var(--m-gold);
  box-shadow: 0 0 10px var(--m-gold);
}
.mods-page .cat-row .n {
  padding: 1px 5px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.055);
  font: 600 9.5px/1.4 var(--m-mono);
  color: var(--m-text-3);
}
.mods-page .cat-row.on .n {
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.12);
}
.mods-page .cat-input {
  height: 28px;
  border-radius: 8px;
  border-color: var(--m-line);
  background: rgba(10, 8, 4, 0.6);
  color: var(--m-text);
  font-size: 12.5px;
}
.mods-page .cat-input::placeholder {
  color: var(--m-text-3);
}
.mods-page .cat-input:focus {
  border-color: var(--m-gold);
  box-shadow: 0 0 0 2px rgba(255, 215, 94, 0.16);
}

/* ---- 中：工具栏 ---- */
.mods-page .list-pane {
  position: relative;
}
.mods-page .list-search {
  flex: none;
  flex-wrap: wrap;
  gap: 8px;
  padding: 10px;
  border-bottom: 1px solid var(--m-line);
  background: rgba(12, 10, 6, 0.35);
}
.search-box {
  flex: 1 1 190px;
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  height: 32px;
  padding: 0 10px;
  border-radius: 9px;
  border: 1px solid var(--m-line);
  background: rgba(10, 8, 4, 0.62);
  transition: border-color var(--ck-dur) var(--ck-ease), box-shadow var(--ck-dur) var(--ck-ease);
}
.search-box:focus-within {
  border-color: var(--m-gold);
  box-shadow: 0 0 0 2px rgba(255, 215, 94, 0.15), 0 0 22px rgba(255, 215, 94, 0.1);
}
.search-ico {
  flex: none;
  font-size: 16.5px;
  line-height: 1;
  color: var(--m-gold);
  opacity: 0.85;
}
.mods-page .search-box input {
  flex: 1;
  min-width: 0;
  height: 100%;
  padding: 0;
  border: none;
  background: transparent;
  color: var(--m-text);
  font-size: 13.5px;
  outline: none;
}
.mods-page .search-box input::placeholder {
  color: var(--m-text-3);
}
.mods-page .search-box input::-webkit-search-cancel-button {
  filter: invert(0.7);
}
.mods-page .sort-pick {
  gap: 6px;
  font-size: 11.5px;
}
.mods-page .sort-pick > span {
  font: 600 8.5px/1 var(--m-mono);
  letter-spacing: 0.14em;
  color: var(--m-text-3);
}
.mods-page .sort-pick select {
  height: 32px;
  padding: 0 8px;
  border-radius: 9px;
  border-color: var(--m-line);
  background: rgba(10, 8, 4, 0.62);
  color: var(--m-text-2);
  font-size: 12.5px;
}
.search-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-left: auto;
}
.chip-btn {
  height: 30px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid var(--m-line);
  background: rgba(255, 255, 255, 0.03);
  color: var(--m-text-2);
  font-size: 12.5px;
  font-family: var(--ck-font);
  cursor: pointer;
  white-space: nowrap;
  transition: background var(--ck-dur) var(--ck-ease), border-color var(--ck-dur) var(--ck-ease),
    color var(--ck-dur) var(--ck-ease), box-shadow var(--ck-dur) var(--ck-ease);
}
.chip-btn:hover:not(:disabled) {
  color: #fff;
  border-color: var(--m-line-2);
  background: rgba(255, 215, 94, 0.09);
}
.chip-btn:disabled {
  opacity: 0.34;
  cursor: not-allowed;
}
.chip-btn.scan {
  border-color: transparent;
  background: linear-gradient(92deg, var(--m-gold), #ffe08a);
  color: #221a02;
  font-weight: 800;
  box-shadow: 0 0 14px rgba(255, 215, 94, 0.26);
}
.chip-btn.scan:hover:not(:disabled) {
  filter: brightness(1.06);
  color: #221a02;
  background: linear-gradient(92deg, var(--m-gold), #ffe08a);
  box-shadow: 0 0 20px rgba(255, 215, 94, 0.4);
}

/* 视角提示 / MOD组筛选 / 多选批量条 */
.mods-page .view-note {
  flex: none;
  padding: 6px 12px;
  border-bottom: 1px solid var(--m-line);
  background: rgba(255, 209, 102, 0.06);
  color: #d9c789;
  font-size: 11.5px;
}
.mods-page .view-note .link {
  color: var(--m-amber);
}
.mods-page .tag-bar {
  flex: none;
  gap: 6px;
  padding: 8px 10px;
  border-bottom: 1px solid var(--m-line);
}
.mods-page .tag-bar-label {
  font: 600 8.5px/1 var(--m-mono);
  letter-spacing: 0.14em;
  color: var(--m-text-3);
  margin-right: 2px;
}
.mods-page .group {
  background: rgba(255, 255, 255, 0.03);
  border-color: var(--m-line);
}
.mods-page .group.on {
  border-color: rgba(255, 215, 94, 0.5);
  background: rgba(255, 215, 94, 0.1);
}
.mods-page .group-name {
  color: var(--m-text-2);
}
.mods-page .tag-count {
  font-family: var(--m-mono);
  font-size: 10.5px;
  color: var(--m-text-3);
}
.mods-page .bulk-bar {
  flex: none;
  padding: 7px 10px;
  border-bottom: 1px solid var(--m-line);
  background: linear-gradient(90deg, rgba(255, 159, 67, 0.12), rgba(255, 215, 94, 0.07));
}
.mods-page .bulk-count {
  color: #ffc27a;
  font-weight: 600;
}

/* ---- 中：表头与行（封面 + 双行元数据） ---- */
.mods-page .list-head,
.mods-page .row {
  display: grid;
  grid-template-columns: 24px 42px minmax(0, 1fr) 76px 104px 104px 54px 96px 24px 24px 40px;
  align-items: center;
  column-gap: 8px;
}
.mods-page .list-head {
  flex: none;
  height: 32px;
  padding: 0 20px;
  border-bottom: 1px solid var(--m-line);
  background: rgba(12, 10, 6, 0.5);
  font: 600 11px/1 var(--m-mono);
  letter-spacing: 0.08em;
  color: var(--m-text-2);
}
.mods-page .list-head > span {
  text-align: center;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mods-page .list-head .col-name {
  text-align: left;
  padding-left: 2px;
}
.mods-page .rows-scroll {
  padding: 6px 0 8px;
}
.mods-page .row {
  position: relative;
  height: 50px;
  width: calc(100% - 16px);
  margin: 2px 8px;
  padding: 0 12px;
  border: 1px solid transparent;
  border-radius: 10px;
  background: rgba(255, 255, 255, 0.018);
  color: var(--m-text);
  cursor: pointer;
  text-align: left;
  transition: background var(--ck-dur) var(--ck-ease), border-color var(--ck-dur) var(--ck-ease),
    box-shadow var(--ck-dur) var(--ck-ease);
}
.mods-page .row:hover {
  background: rgba(255, 215, 94, 0.055);
  border-color: rgba(255, 215, 94, 0.16);
}
.mods-page .row.on {
  background: linear-gradient(90deg, rgba(255, 159, 67, 0.17) 0%, rgba(255, 159, 67, 0.05) 40%, rgba(255, 215, 94, 0.05) 100%);
  border-color: rgba(255, 159, 67, 0.55);
  box-shadow: inset 3px 0 0 var(--m-flare), 0 0 18px rgba(255, 159, 67, 0.12);
}
.mods-page .row.off {
  opacity: 1;
}
.mods-page .row.off .cover {
  filter: saturate(0.18) brightness(0.62);
  opacity: 0.72;
}
.mods-page .row.off .nm {
  color: var(--m-text-2);
}
.mods-page .row.off .switch {
  background: rgba(255, 255, 255, 0.09);
}
.mods-page .row.picked {
  border-color: rgba(255, 215, 94, 0.45);
  background: rgba(255, 215, 94, 0.08);
  box-shadow: inset 2px 0 0 var(--m-gold);
}
.mods-page .row.dragging {
  opacity: 0.5;
}
.mods-page .row.drop-before {
  box-shadow: inset 0 2px 0 var(--m-gold);
}
.mods-page .row.drop-after {
  box-shadow: inset 0 -2px 0 var(--m-gold);
}
.mods-page .row:focus-visible {
  box-shadow: inset 0 0 0 1px var(--m-gold), 0 0 0 2px rgba(255, 215, 94, 0.25);
  outline: none;
}
.mods-page .grip {
  color: var(--m-text-3);
  font-size: 11.5px;
  letter-spacing: -1px;
  opacity: 0.6;
}
.mods-page .row:hover .grip {
  opacity: 1;
  color: var(--m-text-2);
}
.mods-page .pick {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 16px;
  height: 16px;
  border-radius: 5px;
  border: 1px solid var(--m-line-2);
  color: #221a02;
  font-size: 11.5px;
  font-weight: 800;
}
.mods-page .pick.on {
  background: var(--m-gold);
  border-color: var(--m-gold);
  box-shadow: 0 0 10px rgba(255, 215, 94, 0.4);
}
.mods-page .col-cover {
  display: flex;
  align-items: center;
  justify-content: center;
}
.cover {
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  flex: none;
  width: 38px;
  height: 38px;
  border-radius: 9px;
  overflow: hidden;
  border: 1px solid hsl(var(--cv-h) 90% 66% / 0.38);
  background:
    radial-gradient(120% 120% at 15% 0%, hsl(var(--cv-h) 95% 62% / 0.55), transparent 55%),
    linear-gradient(140deg, hsl(var(--cv-h) 72% 24%), hsl(var(--cv-h2) 78% 10%));
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.35), inset 0 1px 0 rgba(255, 255, 255, 0.15);
}
.cover::after {
  content: '';
  position: absolute;
  inset: 0;
  background: repeating-linear-gradient(0deg, rgba(0, 0, 0, 0.16) 0 1px, transparent 1px 3px);
  opacity: 0.4;
  mix-blend-mode: overlay;
  pointer-events: none;
}
.cover-mono {
  position: relative;
  z-index: 1;
  font: 800 13px/1 var(--m-mono);
  letter-spacing: 0.02em;
  color: #fff;
  text-shadow: 0 1px 6px rgba(0, 0, 0, 0.55), 0 0 12px hsl(var(--cv-h) 95% 70% / 0.45);
  user-select: none;
}
/* 真实 N 网缩略图：铺满裁切；保留极淡扫描线质感 */
.cover img {
  position: absolute;
  inset: 0;
  z-index: 1;
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  pointer-events: none;
}
.cover.has-img {
  border-color: rgba(255, 255, 255, 0.2);
}
.cover.has-img::after {
  opacity: 0.16;
}
.mods-page .col-name {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 3px;
  min-width: 0;
}
.nm-row {
  display: flex;
  align-items: center;
  gap: 5px;
  min-width: 0;
  max-width: 100%;
  overflow: hidden;
}
.mods-page .nm {
  font-size: 14px;
  font-weight: 600;
  letter-spacing: 0.01em;
  color: var(--m-text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mods-page .row.on .nm {
  color: #fff;
}
.meta-row {
  display: flex;
  align-items: center;
  gap: 6px;
  max-width: 100%;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  font-size: 11.5px;
  color: var(--m-text-3);
}
.mods-page .meta-row .ver {
  flex: none;
  padding: 0 4px;
  border-radius: 4px;
  background: rgba(255, 215, 94, 0.08);
  color: var(--m-gold);
  font: 600 9px/1.5 var(--m-mono);
}
.mods-page .meta-row .author {
  overflow: hidden;
  text-overflow: ellipsis;
  color: var(--m-text-2);
}
/* 分类独立一列：纯文本，不套标签外壳 */
.mods-page .col-cat {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-align: center;
  color: var(--m-text-2);
  font-size: 12px;
}
.mods-page .col-cat.none {
  color: var(--m-text-3);
  opacity: 0.72;
}
.mods-page .col-ov {
  display: flex;
  align-items: center;
  justify-content: center;
  min-width: 0;
}
.mods-page .ov-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 3px;
  height: 24px;
  min-width: 36px;
  max-width: 100%;
  padding: 0 5px;
  border: 1px solid transparent;
  border-radius: 7px;
  background: transparent;
  color: var(--m-text-3);
  font: 600 9px/1 var(--m-mono);
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, color 140ms ease;
}
.mods-page .ov-btn svg {
  width: 12px;
  height: 12px;
  flex: none;
}
.mods-page .ov-btn.on {
  color: var(--m-amber);
  background: rgba(255, 209, 102, 0.1);
  border-color: rgba(255, 209, 102, 0.26);
}
.mods-page .ov-btn:hover {
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.13);
  border-color: rgba(255, 215, 94, 0.4);
}
.mods-page .ov-count {
  font-family: var(--m-mono);
  font-size: 10.5px;
  line-height: 1;
  white-space: nowrap;
}
.mods-page .ov-none {
  opacity: 0.65;
}
.mods-page .tag-chip {
  padding: 1px 6px;
  border-radius: 999px;
  background: rgba(217, 199, 137, 0.14);
  color: #d9c789;
  font-size: 10.5px;
}
.mods-page .tag-chip.rule {
  background: rgba(255, 209, 102, 0.1);
  color: var(--m-amber);
}
.mods-page .tag-empty {
  padding: 1px 5px;
  border-color: var(--m-line-2);
  color: var(--m-text-3);
}
.mods-page .col-pri {
  justify-self: center;
  text-align: center;
}
.mods-page .prio-btn {
  height: 22px;
  min-width: 36px;
  padding: 0 6px;
  border-radius: 6px;
  border: 1px solid transparent;
  background: rgba(255, 255, 255, 0.045);
  color: var(--m-text-2);
  font: 600 10px/1 var(--m-mono);
}
.mods-page .prio-btn:hover {
  border-color: rgba(255, 215, 94, 0.42);
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.08);
}
.mods-page .prio-input {
  width: 46px;
  height: 22px;
  padding: 0 4px;
  font: 600 10px/1 var(--m-mono);
  border-radius: 6px;
  border-color: rgba(255, 215, 94, 0.5);
  background: rgba(10, 8, 4, 0.8);
  color: var(--m-gold);
}
.mods-page .col-conf {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
  overflow: hidden;
}
.mods-page .conf-btn {
  display: inline-flex;
  flex-direction: column;
  align-items: center;
  gap: 2px;
}
.mods-page .col-conf .pill {
  padding: 1px 5px;
  font: 600 8.5px/1.45 var(--m-mono);
}
.mods-page .pill {
  border: 1px solid transparent;
  background: rgba(255, 255, 255, 0.06);
  color: var(--m-text-2);
  font-size: 11px;
  padding: 2px 6px;
  border-radius: 999px;
}
.mods-page .col-conf .pill.warn,
.mods-page .pill.warn {
  background: rgba(255, 209, 102, 0.11);
  border-color: rgba(255, 209, 102, 0.24);
  color: var(--m-amber);
}
.mods-page .col-conf .pill.danger,
.mods-page .pill.danger {
  background: rgba(255, 107, 149, 0.12);
  border-color: rgba(255, 107, 149, 0.3);
  color: #ff8aac;
}
.mods-page .col-up,
.mods-page .col-down,
.mods-page .col-on {
  justify-self: center;
}
.mods-page .col-up .mini,
.mods-page .col-down .mini {
  width: 22px;
  height: 22px;
  padding: 0;
  border-color: transparent;
  background: transparent;
  color: var(--m-text-2);
  opacity: 0;
  transition: opacity var(--ck-dur) var(--ck-ease), background var(--ck-dur) var(--ck-ease);
}
.mods-page .row:hover .col-up .mini,
.mods-page .row:hover .col-down .mini,
.mods-page .row.on .col-up .mini,
.mods-page .row.on .col-down .mini,
.mods-page .col-up .mini:focus-visible,
.mods-page .col-down .mini:focus-visible {
  opacity: 1;
}
.mods-page .col-up .mini:hover,
.mods-page .col-down .mini:hover {
  background: rgba(255, 215, 94, 0.12);
  border-color: rgba(255, 215, 94, 0.35);
  color: var(--m-gold);
}

/* 开关：青色霓虹（列表与详情共用这套尺寸，sm 变体保持更小） */
.mods-page .switch {
  width: 34px;
  height: 19px;
  border-radius: 999px;
  border: 1px solid rgba(255, 255, 255, 0.1);
  background: rgba(255, 255, 255, 0.12);
  transition: background var(--ck-dur) var(--ck-ease), border-color var(--ck-dur) var(--ck-ease),
    box-shadow var(--ck-dur) var(--ck-ease);
}
.mods-page .switch::after {
  top: 2px;
  left: 2px;
  width: 13px;
  height: 13px;
  background: #d8cfb8;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.4);
  transition: transform var(--ck-dur) var(--ck-ease), background var(--ck-dur) var(--ck-ease);
}
.mods-page .switch.on {
  border-color: rgba(255, 215, 94, 0.55);
  background: linear-gradient(90deg, #ffb347, var(--m-gold));
  box-shadow: 0 0 14px rgba(255, 215, 94, 0.45), inset 0 0 4px rgba(255, 255, 255, 0.35);
}
.mods-page .switch.on::after {
  transform: translateX(15px);
  background: #fff;
}
.mods-page .switch.sm {
  width: 24px;
  height: 14px;
}
.mods-page .switch.sm::after {
  top: 2px;
  left: 2px;
  width: 10px;
  height: 10px;
}
.mods-page .switch.sm.on::after {
  transform: translateX(10px);
}

/* 空态 / 搜索空态 */
.mods-page .empty {
  padding: 34px 18px;
  color: var(--m-text-2);
  font-size: 13.5px;
  line-height: 1.8;
}
.mods-page .empty-sub {
  color: var(--m-text-3);
  font-size: 12.5px;
}

/* ---- 右：详情面板（封面 hero + 分区 + 渐变 CTA） ---- */
.mods-page .detail-pane {
  padding: 0;
  gap: 0;
  overflow: hidden;
}
.d-hero {
  position: relative;
  flex: none;
  height: 126px;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  border-bottom: 1px solid var(--m-line);
  background:
    radial-gradient(110% 130% at 18% 0%, hsl(var(--cv-h) 92% 58% / 0.55), transparent 58%),
    radial-gradient(90% 100% at 100% 100%, hsl(var(--cv-h2) 88% 52% / 0.42), transparent 62%),
    linear-gradient(150deg, hsl(var(--cv-h) 65% 20%), #0a0906 78%);
}
.d-hero::before {
  content: '';
  position: absolute;
  inset: 0;
  background:
    repeating-linear-gradient(0deg, rgba(0, 0, 0, 0.18) 0 1px, transparent 1px 4px),
    linear-gradient(180deg, transparent 45%, rgba(10, 9, 6, 0.82) 100%);
  opacity: 0.55;
  pointer-events: none;
}
.d-hero::after {
  content: '';
  position: absolute;
  inset: 0;
  background: linear-gradient(105deg, transparent 35%, rgba(255, 255, 255, 0.14) 48%, transparent 60%);
  pointer-events: none;
}
.d-hero.off {
  filter: saturate(0.45) brightness(0.82);
}
/* 真实缩略图作为 hero 满幅背景（上面压渐变保证徽标/分类可读） */
.d-hero-img {
  position: absolute;
  inset: 0;
  z-index: 0;
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  pointer-events: none;
  user-select: none;
}
.d-hero.has-img {
  background: #0a0906;
}
.d-hero.has-img::before {
  background:
    linear-gradient(180deg, rgba(10, 9, 6, 0.38) 0%, rgba(10, 9, 6, 0.12) 38%, rgba(10, 9, 6, 0.86) 100%);
  opacity: 1;
}
.d-hero-art {
  position: relative;
  z-index: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 78px;
  height: 78px;
  border-radius: 16px;
  border: 1px solid rgba(255, 255, 255, 0.24);
  background: linear-gradient(145deg, hsl(var(--cv-h) 80% 26% / 0.7), hsl(var(--cv-h2) 85% 10% / 0.75));
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.45), inset 0 1px 0 rgba(255, 255, 255, 0.22);
}
.d-hero-art .cover-mono {
  font-size: 28px;
  letter-spacing: 0.04em;
}
.d-hero-badge {
  position: absolute;
  top: 10px;
  left: 10px;
  z-index: 2;
  padding: 3px 7px;
  border-radius: 999px;
  border: 1px solid rgba(255, 255, 255, 0.22);
  background: rgba(10, 8, 4, 0.62);
  color: var(--m-text-2);
  font: 700 8.5px/1.2 var(--m-mono);
  letter-spacing: 0.12em;
}
.d-hero-badge.on {
  border-color: rgba(61, 240, 165, 0.45);
  color: var(--m-mint);
  box-shadow: 0 0 12px rgba(61, 240, 165, 0.25);
}
.d-hero-cat {
  position: absolute;
  right: 10px;
  bottom: 9px;
  z-index: 2;
  padding: 2px 7px;
  border-radius: 999px;
  border: 1px solid var(--m-line);
  background: rgba(10, 8, 4, 0.55);
  color: var(--m-text-2);
  font: 600 8.5px/1.4 var(--m-mono);
  letter-spacing: 0.06em;
}
.d-scroll {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px 14px 14px;
}
.d-scroll > * {
  flex: none;
}
.mods-page .d-title {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  font-size: 14.5px;
  font-weight: 700;
  line-height: 1.35;
  letter-spacing: 0.01em;
  color: #fff;
  user-select: text;
}
.mods-page .d-name {
  flex: 1;
  min-width: 0;
  word-break: break-word;
}
.mods-page .d-title .mini {
  margin-left: auto;
  flex: none;
}
.mods-page .d-meta {
  gap: 6px;
}
.mods-page .d-meta .pill {
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.1);
  border-color: rgba(255, 215, 94, 0.28);
  font-family: var(--m-mono);
  font-size: 10.5px;
}
.mods-page .d-meta2 {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  padding: 8px 9px;
  border: 1px solid var(--m-line);
  border-radius: 9px;
  background: rgba(255, 255, 255, 0.025);
  font-size: 11.5px;
}
.mods-page .d-meta2 .pill {
  background: rgba(255, 209, 102, 0.1);
  color: var(--m-amber);
  font-family: var(--m-mono);
}
.mods-page .d-meta2 .link {
  color: var(--m-gold);
  font-size: 11.5px;
}
.mods-page .d-notes {
  flex-basis: 100%;
  margin: 0;
  padding: 6px 8px;
  border-radius: 7px;
  border-left: 2px solid rgba(255, 159, 67, 0.6);
  background: rgba(255, 255, 255, 0.03);
  color: var(--m-text-2);
  font-size: 12px;
  line-height: 1.65;
  white-space: pre-wrap;
}
.mods-page .d-row {
  display: grid;
  grid-template-columns: 62px minmax(0, 1fr);
  align-items: center;
  gap: 8px;
  padding: 7px 0;
  border-bottom: 1px solid rgba(255, 215, 94, 0.08);
  font-size: 12.5px;
}
.mods-page .d-row:last-of-type {
  border-bottom: none;
}
.mods-page .d-row.vtop {
  align-items: start;
}
.mods-page .d-row .k {
  width: auto;
  flex: none;
  padding-top: 2px;
  font: 600 8.5px/1.5 var(--m-mono);
  letter-spacing: 0.08em;
  text-transform: uppercase;
  color: var(--m-text-3);
}
.mods-page .d-row .v {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  min-width: 0;
  color: var(--m-text);
}
.mods-page .d-row .v.wrap {
  gap: 5px;
}
.mods-page .d-row .muted {
  font-size: 11.5px;
}
.mods-page .d-hint {
  margin: 0;
  color: var(--m-text-3);
  font-size: 11.5px;
  line-height: 1.65;
}
.mods-page .d-tree-head {
  margin: 2px 0 4px;
  gap: 5px;
}
.mods-page .tree-toggle {
  color: var(--m-text-2);
  font-size: 12px;
  font-weight: 600;
}
.mods-page .tree-toggle:hover {
  color: var(--m-gold);
}
.mods-page .tree-legend {
  border-color: rgba(255, 209, 102, 0.4);
  color: var(--m-amber);
  font-family: var(--m-mono);
  font-size: 8.5px;
  padding: 1px 6px;
}
.mods-page .tree-q {
  height: 26px;
  border-radius: 7px;
  border-color: var(--m-line);
  background: rgba(10, 8, 4, 0.6);
  color: var(--m-text);
  font-size: 12px;
}
.mods-page .tree {
  gap: 1px;
  padding: 6px 8px;
  border-radius: 8px;
  border-color: var(--m-line);
  background: rgba(10, 8, 4, 0.48);
  font-family: var(--m-mono);
  font-size: 11px;
  color: var(--m-text-2);
}
.mods-page .tree-row {
  padding: 1px 2px;
  border-radius: 4px;
}
.mods-page .tree-row:hover {
  background: rgba(255, 255, 255, 0.04);
}
.mods-page .tree-row.hit {
  background: rgba(255, 215, 94, 0.12);
}
.mods-page .tree-rel {
  color: var(--m-text-2);
}
.mods-page .tree-size {
  color: var(--m-text-3);
}
.mods-page .tree-legend-line,
.mods-page .tree-more {
  color: var(--m-text-3);
  font-size: 11px;
}
.mods-page .d-select {
  height: 26px;
  padding: 0 8px;
  border-radius: 7px;
  border-color: var(--m-line);
  background: rgba(10, 8, 4, 0.6);
  color: var(--m-text);
  font-size: 12px;
}
.mods-page .tag-pick {
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--m-line);
  background: rgba(255, 255, 255, 0.03);
  color: var(--m-text-2);
  font-size: 11.5px;
}
.mods-page .tag-pick.on {
  border-color: rgba(255, 215, 94, 0.5);
  background: rgba(255, 215, 94, 0.12);
  color: var(--m-gold);
}
.mods-page .tag-input {
  height: 24px;
  padding: 0 8px;
  border-radius: 999px;
  border-color: var(--m-line);
  background: rgba(10, 8, 4, 0.6);
  color: var(--m-text);
  font-size: 11.5px;
}
.mods-page .req-pill {
  background: rgba(255, 255, 255, 0.045);
  border-color: var(--m-line);
  color: var(--m-text-2);
  font-size: 11px;
  padding: 2px 7px;
}
.mods-page .req-pill.warn {
  background: rgba(255, 209, 102, 0.1);
  border-color: rgba(255, 209, 102, 0.28);
  color: var(--m-amber);
}
.mods-page .req-pill.danger {
  background: rgba(255, 107, 149, 0.12);
  border-color: rgba(255, 107, 149, 0.3);
  color: #ff8aac;
}
.mods-page .mini {
  height: 24px;
  padding: 0 9px;
  border-radius: 7px;
  border-color: var(--m-line);
  background: rgba(255, 255, 255, 0.035);
  color: var(--m-text-2);
  font-size: 11.5px;
}
.mods-page .mini:hover:not(:disabled) {
  border-color: var(--m-line-2);
  background: rgba(255, 215, 94, 0.09);
  color: #fff;
}
.mods-page .mini.danger {
  color: #ff8aac;
  border-color: rgba(255, 107, 149, 0.3);
  background: rgba(255, 107, 149, 0.08);
}
.mods-page .mini.danger:hover:not(:disabled) {
  background: rgba(255, 107, 149, 0.18);
  color: #fff;
  border-color: rgba(255, 107, 149, 0.55);
}
.mods-page .d-foot {
  flex: none;
  margin-top: 0;
  padding: 10px 14px 12px;
  border-top: 1px solid var(--m-line);
  background: rgba(12, 10, 6, 0.6);
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.d-cta {
  width: 100%;
  height: 38px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  border: none;
  border-radius: 10px;
  cursor: pointer;
  color: #221a02;
  font-family: var(--ck-font);
  font-size: 13.5px;
  font-weight: 800;
  letter-spacing: 0.04em;
  background: linear-gradient(92deg, var(--m-flare) 0%, #ff9f43 48%, var(--m-gold) 100%);
  background-size: 170% 100%;
  box-shadow: 0 8px 22px rgba(255, 159, 67, 0.22), 0 0 18px rgba(255, 215, 94, 0.18);
  transition: transform var(--ck-dur) var(--ck-ease), box-shadow var(--ck-dur) var(--ck-ease),
    background-position 0.3s var(--ck-ease);
}
.d-cta:hover {
  background-position: 100% 0;
  transform: translateY(-1px);
  box-shadow: 0 10px 26px rgba(255, 159, 67, 0.3), 0 0 24px rgba(255, 215, 94, 0.26);
}
.d-cta:active {
  transform: translateY(0);
}
.d-foot-row {
  display: flex;
  gap: 6px;
}
.d-foot-row .mini {
  flex: 1;
  height: 28px;
}
.mods-page .d-pick,
.mods-page .d-empty {
  padding: 24px 16px;
}
.mods-page .d-empty-title {
  color: var(--m-text);
  font-size: 13.5px;
  font-weight: 600;
}
.mods-page .d-empty-sub {
  color: var(--m-text-3);
  font-size: 12px;
  line-height: 1.7;
}
.mods-page .d-new {
  flex: none;
  margin-top: 0;
  padding: 10px 12px;
  border-top: 1px solid var(--m-line);
  background: rgba(12, 10, 6, 0.45);
}
.mods-page .d-new .cat-input {
  width: 100%;
}

/* 右键菜单（Teleport 到 body，拿不到 .mods-page 的局部令牌，这里写死暗色） */
.ctx-scrim {
  background: transparent;
}
.ctx-menu {
  background: #1c1810;
  border: 1px solid rgba(255, 215, 94, 0.28);
  border-radius: 10px;
  box-shadow: 0 18px 44px rgba(0, 0, 0, 0.55);
  padding: 5px;
}
.ctx-menu .ctx-item {
  color: #bdb49f;
  border-radius: 7px;
  font-size: 12.5px;
}
.ctx-menu .ctx-item:hover {
  background: rgba(255, 215, 94, 0.1);
  color: #fff;
}
.ctx-menu .ctx-item.danger {
  color: #ff8aac;
}
.ctx-menu .ctx-item.danger:hover {
  background: rgba(255, 107, 149, 0.14);
}
.ctx-menu .ctx-sep {
  background: rgba(255, 215, 94, 0.14);
}
.ctx-menu .ctx-hint {
  color: #8f8873;
}

/* ---- 下载列表弹窗（暗色控制台风格，与 MOD 工作区一致） ---- */
.dl-list {
  --dl-line: rgba(255, 215, 94, 0.14);
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 56vh;
  overflow-y: auto;
  padding: 10px;
  border-radius: 12px;
  border: 1px solid rgba(255, 215, 94, 0.16);
  background: linear-gradient(180deg, #121008 0%, #0a0906 100%);
  color: #f5f1e6;
}
.dl-empty {
  padding: 28px 16px;
  text-align: center;
  color: #8f8873;
}
.dl-empty-title {
  color: #f5f1e6;
  font-size: 14.5px;
  font-weight: 600;
}
.dl-empty-sub {
  margin: 6px 0 0;
  font-size: 12.5px;
  line-height: 1.7;
}
.dl-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 9px 10px;
  border-radius: 9px;
  border: 1px solid var(--dl-line);
  background: rgba(255, 255, 255, 0.03);
}
.dl-row.error {
  border-color: rgba(255, 107, 149, 0.28);
  background: rgba(255, 107, 149, 0.05);
}
.dl-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.dl-title {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}
.dl-dot {
  flex: none;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #3df0a5;
  box-shadow: 0 0 8px #3df0a5;
}
.dl-dot.error {
  background: #ff6b95;
  box-shadow: 0 0 8px #ff6b95;
}
.dl-dot.queued {
  background: #ffd75e;
  box-shadow: 0 0 8px rgba(255, 215, 94, 0.8);
}
.dl-dot.downloading {
  background: #6fc3ff;
  box-shadow: 0 0 8px #6fc3ff;
  animation: dl-pulse 1.1s ease-in-out infinite;
}
@keyframes dl-pulse {
  0%,
  100% {
    opacity: 1;
    transform: scale(1);
  }
  50% {
    opacity: 0.45;
    transform: scale(0.8);
  }
}
.dl-prog {
  height: 5px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.08);
  overflow: hidden;
}
.dl-prog-fill {
  display: block;
  height: 100%;
  border-radius: inherit;
  background: linear-gradient(90deg, #6fc3ff, #3df0a5);
  transition: width 0.25s linear;
}
.dl-prog-fill.indet {
  animation: dl-indet 1.2s ease-in-out infinite;
}
@keyframes dl-indet {
  0% {
    transform: translateX(-100%);
  }
  100% {
    transform: translateX(320%);
  }
}
.dl-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 14px;
  font-weight: 600;
  color: #f5f1e6;
}
.dl-badge {
  flex: none;
  padding: 1px 6px;
  border-radius: 999px;
  border: 1px solid transparent;
  background: rgba(255, 255, 255, 0.06);
  color: #bdb49f;
  font: 600 8.5px/1.5 var(--ck-mono);
}
.dl-badge.ok {
  color: #3df0a5;
  background: rgba(61, 240, 165, 0.1);
  border-color: rgba(61, 240, 165, 0.3);
}
.dl-badge.bad {
  color: #ff8aac;
  background: rgba(255, 107, 149, 0.12);
  border-color: rgba(255, 107, 149, 0.3);
}
.dl-badge.st.done {
  color: #3df0a5;
  background: rgba(61, 240, 165, 0.1);
  border-color: rgba(61, 240, 165, 0.3);
}
.dl-badge.st.queued {
  color: #ffd75e;
  background: rgba(255, 215, 94, 0.1);
  border-color: rgba(255, 215, 94, 0.3);
}
.dl-badge.st.downloading {
  color: #6fc3ff;
  background: rgba(111, 195, 255, 0.12);
  border-color: rgba(111, 195, 255, 0.35);
}
.dl-badge.st.error {
  color: #ff8aac;
  background: rgba(255, 107, 149, 0.12);
  border-color: rgba(255, 107, 149, 0.3);
}
.dl-badge.installed {
  color: #c9a7ff;
  background: rgba(185, 140, 255, 0.14);
  border-color: rgba(185, 140, 255, 0.42);
  font-family: var(--ck-font);
  font-size: 10.5px;
  letter-spacing: 0;
}
.dl-inst {
  color: #c9a7ff;
}
.dl-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  font-size: 11.5px;
  color: #8f8873;
}
.dl-meta .mono {
  font-family: var(--ck-mono);
}
.dl-gone {
  color: #ffd75e;
}
.dl-err {
  font-size: 12px;
  line-height: 1.55;
  color: #ff8aac;
  word-break: break-word;
}
.dl-path {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-family: var(--ck-mono);
  font-size: 11px;
  color: #8f8873;
  user-select: text;
}
.dl-acts {
  flex: none;
  display: flex;
  align-items: center;
  gap: 5px;
}
.dl-mini {
  height: 24px;
  padding: 0 9px;
  border-radius: 7px;
  border: 1px solid rgba(255, 215, 94, 0.18);
  background: rgba(255, 255, 255, 0.04);
  color: #bdb49f;
  font-size: 11.5px;
  font-family: var(--ck-font);
  cursor: pointer;
  white-space: nowrap;
}
.dl-mini:hover:not(:disabled) {
  border-color: rgba(255, 224, 130, 0.4);
  color: #fff;
  background: rgba(255, 215, 94, 0.1);
}
.dl-mini:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
.dl-mini.primary {
  border-color: #ffe9a8;
  background: linear-gradient(92deg, #ffd75e, #ffb347);
  color: #1d1401;
  font-weight: 800;
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
}
.dl-mini.primary:hover:not(:disabled) {
  border-color: #fff6d8;
  background: linear-gradient(92deg, #ffe07a, #ffc061);
  color: #1d1401;
}
.dl-mini.danger {
  color: #ff8aac;
  border-color: rgba(255, 107, 149, 0.3);
  background: rgba(255, 107, 149, 0.08);
}
.dl-mini.danger:hover:not(:disabled) {
  background: rgba(255, 107, 149, 0.18);
  color: #fff;
}

/* ---- 分割线行：醒目的金色横条 ---- */
.mods-page .row.divider-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 0 12px;
  background: linear-gradient(
    90deg,
    rgba(255, 215, 94, 0.14) 0%,
    rgba(255, 159, 67, 0.07) 50%,
    rgba(255, 215, 94, 0.14) 100%
  );
  border: 1px solid rgba(255, 215, 94, 0.32);
  border-radius: 9px;
  cursor: grab;
  user-select: none;
}
.mods-page .row.divider-row:hover {
  border-color: rgba(255, 215, 94, 0.62);
  background: linear-gradient(
    90deg,
    rgba(255, 215, 94, 0.2) 0%,
    rgba(255, 159, 67, 0.1) 50%,
    rgba(255, 215, 94, 0.2) 100%
  );
}
.mods-page .divider-row .grip {
  flex: none;
  opacity: 0.75;
}
.mods-page .divider-rule {
  flex: 1;
  min-width: 24px;
  height: 2px;
  border-radius: 2px;
  background: linear-gradient(90deg, transparent, rgba(255, 215, 94, 0.82));
  box-shadow: 0 0 10px rgba(255, 215, 94, 0.4);
}
.mods-page .divider-rule:last-of-type {
  background: linear-gradient(90deg, rgba(255, 215, 94, 0.82), transparent);
}
.mods-page .divider-title {
  flex: 0 1 auto;
  max-width: 58%;
  padding: 4px 12px;
  border-radius: 999px;
  border: 1px solid rgba(255, 215, 94, 0.38);
  background: rgba(255, 215, 94, 0.13);
  color: #ffe89a;
  font: 700 12px/1.25 var(--ck-font);
  letter-spacing: 0.08em;
  text-shadow: 0 0 18px rgba(255, 215, 94, 0.4);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.mods-page .divider-act {
  flex: none;
  width: 22px;
  height: 22px;
  padding: 0;
  border-radius: 6px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--m-text-2);
  font-size: 12.5px;
  line-height: 1;
  opacity: 0;
  cursor: pointer;
  transition: opacity 140ms ease, background 140ms ease, color 140ms ease;
}
.mods-page .divider-row:hover .divider-act,
.mods-page .divider-act:focus-visible {
  opacity: 1;
}
.mods-page .divider-act:hover {
  background: rgba(255, 215, 94, 0.14);
  border-color: rgba(255, 215, 94, 0.35);
  color: var(--m-gold);
}
.mods-page .divider-act.danger:hover {
  background: rgba(255, 107, 149, 0.14);
  border-color: rgba(255, 107, 149, 0.35);
  color: #ff8aac;
}

/* ---- MOD 组：编辑按钮与新建按钮 ---- */
.mods-page .group-edit {
  flex: none;
  width: 20px;
  height: 20px;
  padding: 0;
  border-radius: 6px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--m-text-3);
  font-size: 11.5px;
  line-height: 1;
  cursor: pointer;
  opacity: 0.55;
  transition: opacity 140ms ease, background 140ms ease, color 140ms ease;
}
.mods-page .group:hover .group-edit,
.mods-page .group-edit:focus-visible {
  opacity: 1;
}
.mods-page .group-edit:hover {
  background: rgba(255, 215, 94, 0.12);
  border-color: rgba(255, 215, 94, 0.35);
  color: var(--m-gold);
}
.mods-page .tag-add {
  flex: none;
  height: 24px;
  padding: 0 9px;
  border-radius: 999px;
  border: 1px dashed rgba(255, 215, 94, 0.4);
  background: rgba(255, 215, 94, 0.05);
  color: var(--m-gold);
  font-family: var(--ck-font);
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, color 140ms ease;
}
.mods-page .tag-add:hover {
  background: rgba(255, 215, 94, 0.16);
  border-color: rgba(255, 215, 94, 0.75);
  color: #fff3c9;
}

/* ---- MOD 组管理弹窗 ---- */
.edit-form {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.grp-tools {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 7px;
  margin: 12px 0 8px;
}
.grp-search {
  flex: 1 1 180px;
  min-width: 0;
  height: 30px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 13.5px;
  outline: none;
}
.grp-search:focus {
  border-color: var(--ck-accent);
}
.grp-count {
  font-size: 12.5px;
  color: var(--ck-on-surface-3);
}
.grp-list {
  max-height: 46vh;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 6px;
  border-radius: 10px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
}
.grp-row {
  display: flex;
  align-items: center;
  gap: 9px;
  min-height: 32px;
  padding: 4px 9px;
  border: 1px solid transparent;
  border-radius: 8px;
  background: transparent;
  color: var(--ck-on-surface);
  font-family: var(--ck-font);
  font-size: 13.5px;
  text-align: left;
  cursor: pointer;
}
.grp-row:hover {
  background: var(--ck-panel-hover);
}
.grp-row.on {
  border-color: color-mix(in srgb, var(--ck-accent) 45%, transparent);
  background: var(--ck-accent-soft);
}
.grp-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-weight: 600;
}
.grp-cat {
  flex: none;
  max-width: 120px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.grp-state {
  flex: none;
  font-size: 11.5px;
  color: var(--ck-success);
}
.grp-state.off {
  color: var(--ck-on-surface-3);
}
.grp-del {
  color: var(--ck-danger);
  margin-right: auto;
}

/* ---- N 网依赖弹窗 ---- */
.nxreq-list {
  max-height: 48vh;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-top: 8px;
  padding: 6px;
  border-radius: 10px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
}
.nxreq-row {
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 7px 9px;
  border: 1px solid transparent;
  border-radius: 8px;
  background: transparent;
  color: var(--ck-on-surface);
  font-family: var(--ck-font);
  text-align: left;
  cursor: pointer;
}
.nxreq-row:hover {
  background: var(--ck-panel-hover);
}
.nxreq-row.on {
  border-color: color-mix(in srgb, var(--ck-accent) 45%, transparent);
  background: var(--ck-accent-soft);
}
.nxreq-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.nxreq-name {
  font-size: 13.5px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.nxreq-notes {
  font-size: 11.5px;
  line-height: 1.5;
  color: var(--ck-on-surface-3);
  word-break: break-word;
}
.nxreq-badges {
  flex: none;
  display: flex;
  gap: 4px;
}
.nxreq-badges .pill.ok {
  color: var(--ck-success);
  border-color: color-mix(in srgb, var(--ck-success) 35%, transparent);
  background: color-mix(in srgb, var(--ck-success) 10%, transparent);
}
.nxreq-badges .pill.warn {
  color: var(--ck-warning);
  border-color: color-mix(in srgb, var(--ck-warning) 35%, transparent);
  background: color-mix(in srgb, var(--ck-warning) 10%, transparent);
}
.nxreq-badges .pill.danger {
  color: var(--ck-danger);
  border-color: color-mix(in srgb, var(--ck-danger) 35%, transparent);
  background: var(--ck-danger-soft);
}
.nxreq-actions {
  flex: none;
  display: flex;
  align-items: center;
  gap: 5px;
}
.nxreq-dl {
  height: 24px;
  padding: 0 10px;
  border-radius: 7px;
  border: 1px solid transparent;
  background: var(--ck-accent, #ffd75e);
  color: var(--ck-accent-contrast, #221a02);
  font-size: 11.5px;
  font-weight: 700;
  font-family: var(--ck-font);
  white-space: nowrap;
  cursor: pointer;
}
.nxreq-dl:hover:not(:disabled) {
  filter: brightness(1.08);
}
.nxreq-dl:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
.nxreq-link {
  height: 24px;
  padding: 0 8px;
  border-radius: 7px;
  border: 1px solid var(--ck-outline);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11.5px;
  font-weight: 600;
  font-family: var(--ck-font);
  white-space: nowrap;
  cursor: pointer;
}
.nxreq-link:hover {
  background: var(--ck-surface-2);
  color: var(--ck-on-surface);
}

/* ---- 标签列（独立一列，带清晰标签图标） ---- */
.mods-page .list-head .col-tags,
.mods-page .list-head .col-group {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  color: var(--m-text-2);
}
.mods-page .list-head .col-tags .tag-ico,
.mods-page .list-head .col-group .grp-ico {
  width: 11px;
  height: 11px;
  color: var(--m-gold);
}
.mods-page .list-head .th-manage {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 16px;
  height: 16px;
  padding: 0;
  margin-left: 1px;
  border: 1px solid transparent;
  border-radius: 5px;
  background: transparent;
  color: var(--m-text-3);
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, color 140ms ease;
}
.mods-page .list-head .th-manage svg {
  width: 11px;
  height: 11px;
  display: block;
}
.mods-page .list-head .th-manage:hover {
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.12);
  border-color: rgba(255, 215, 94, 0.38);
}
.mods-page .col-tags,
.mods-page .col-group {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
}
.tag-ico {
  flex: none;
  width: 10px;
  height: 10px;
  display: block;
}
.grp-ico {
  flex: none;
  width: 10px;
  height: 10px;
  display: block;
}
.tag-chip.tg {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  min-width: 0;
  max-width: 100%;
  height: 18px;
  padding: 0 7px 0 5px;
  border: 1px solid hsl(var(--tg) 85% 65% / 0.5);
  background: hsl(var(--tg) 85% 55% / 0.22);
  color: hsl(var(--tg) 95% 84%);
  font-size: 11px;
  font-weight: 600;
  line-height: 1;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.09);
}
.tag-chip.tg .tag-ico,
.tag-chip.tg .grp-ico {
  width: 10px;
  height: 10px;
  stroke-width: 1.8;
}
.tag-chip-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.tag-more {
  flex: none;
  padding: 1px 4px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.06);
  color: var(--m-text-3);
  font: 600 8.5px/1.4 var(--m-mono);
}
.tag-none {
  color: var(--m-text-3);
  font-size: 11.5px;
  opacity: 0.6;
}
.mods-page .tag-bar-label {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.mods-page .tag-bar-label .tag-ico {
  width: 10px;
  height: 10px;
  color: var(--m-gold);
}

/* ---- 分类行内重命名 ---- */
.mods-page .cat-row .cat-x {
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  border-radius: 5px;
  font-size: 11.5px;
  line-height: 1;
}
.mods-page .cat-row .cat-x svg {
  width: 11px;
  height: 11px;
  display: block;
}
.mods-page .cat-row:hover .cat-x {
  display: inline-flex;
}
.mods-page .cat-row .cat-edit:hover {
  background: rgba(255, 215, 94, 0.14);
  color: var(--m-gold);
}
.mods-page .cat-row.editing {
  padding: 2px 4px;
  background: rgba(10, 8, 4, 0.6);
  border-color: rgba(255, 215, 94, 0.5);
}
.cat-rename {
  width: 100%;
  height: 24px;
  padding: 0 6px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--m-text);
  font-size: 13.5px;
  outline: none;
}
.mods-page .group-edit {
  opacity: 0.85;
  border-color: var(--m-line);
}
.mods-page .group-edit svg {
  width: 11px;
  height: 11px;
  display: block;
  margin: auto;
}

/* ---- 依赖与冲突总览 ---- */
.rel-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  margin-bottom: 10px;
}
.rel-tabs {
  display: inline-flex;
  gap: 4px;
  padding: 3px;
  border-radius: 10px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
}
.rel-tab {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 28px;
  padding: 0 10px;
  border: 1px solid transparent;
  border-radius: 8px;
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 12.5px;
  font-weight: 600;
  cursor: pointer;
}
.rel-tab svg {
  width: 12px;
  height: 12px;
}
.rel-tab.on {
  background: var(--ck-accent-soft);
  border-color: color-mix(in srgb, var(--ck-accent) 45%, transparent);
  color: var(--ck-accent);
}
.rel-num {
  min-width: 16px;
  height: 15px;
  padding: 0 4px;
  border-radius: 999px;
  font: 600 9px/15px var(--m-mono);
}
.rel-num.warn {
  background: rgba(255, 209, 102, 0.16);
  color: var(--ck-warning);
}
.rel-num.danger {
  background: rgba(255, 107, 149, 0.16);
  color: var(--ck-danger);
}
.rel-sum {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.rel-ok {
  margin: 4px 0 10px;
  padding: 7px 10px;
  border-radius: 8px;
  border: 1px solid color-mix(in srgb, var(--ck-success) 28%, transparent);
  background: color-mix(in srgb, var(--ck-success) 10%, transparent);
  color: var(--ck-success);
  font-size: 12.5px;
}
.rel-issues {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 10px;
  padding: 8px;
  border-radius: 10px;
  border: 1px solid rgba(255, 107, 149, 0.26);
  background: rgba(255, 107, 149, 0.06);
}
.dep-issue {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
  font-size: 12.5px;
}
.dep-arrow {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
}
.dep-state {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
  white-space: nowrap;
}
.rel-link {
  padding: 0;
  border: none;
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12.5px;
  font-weight: 600;
  cursor: pointer;
  text-align: left;
}
.rel-link:hover {
  color: var(--ck-accent);
  text-decoration: underline;
}
.rel-link.off {
  color: var(--ck-on-surface-3);
  font-weight: 500;
}
.dep-table {
  display: flex;
  flex-direction: column;
  gap: 5px;
  max-height: 320px;
  overflow-y: auto;
}
.dep-row {
  display: grid;
  grid-template-columns: minmax(120px, 0.8fr) minmax(0, 1.4fr) minmax(0, 0.9fr);
  align-items: center;
  gap: 8px;
  padding: 7px 9px;
  border-radius: 9px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  font-size: 12.5px;
}
.dep-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.dep-main .rel-link {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.dep-needs {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-wrap: wrap;
  min-width: 0;
}
.dep-k {
  flex: none;
  font: 600 8.5px/1 var(--m-mono);
  letter-spacing: 0.08em;
  color: var(--ck-on-surface-3);
}
.dep-pill {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  border: 1px solid transparent;
  cursor: pointer;
  font-size: 11.5px;
}
.dep-mark {
  font-size: 10.5px;
  font-weight: 800;
}
.dep-pill.ok {
  background: color-mix(in srgb, var(--ck-success) 14%, transparent);
  border-color: color-mix(in srgb, var(--ck-success) 30%, transparent);
  color: var(--ck-success);
}
.dep-pill.disabled {
  background: rgba(255, 107, 149, 0.12);
  border-color: rgba(255, 107, 149, 0.3);
  color: #ff8aac;
}
.dep-pill.missing {
  background: rgba(255, 209, 102, 0.11);
  border-color: rgba(255, 209, 102, 0.3);
  color: var(--ck-warning);
}
.rel-empty {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 14px 12px;
  border-radius: 10px;
  border: 1px dashed var(--ck-line-strong);
  color: var(--ck-on-surface-3);
  font-size: 12.5px;
  line-height: 1.6;
}
.rel-empty .tag-ico {
  width: 14px;
  height: 14px;
  margin-top: 2px;
}
.rel-pairs {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.rel-pair {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  padding: 5px 8px;
  border: 1px solid var(--ck-line);
  border-radius: 8px;
  background: var(--ck-panel-sunken);
  cursor: pointer;
  text-align: left;
}
.rel-pair:hover {
  border-color: color-mix(in srgb, var(--ck-accent) 45%, transparent);
  background: var(--ck-accent-soft);
}
.rel-arrow {
  color: var(--ck-on-surface-3);
  font-size: 11.5px;
}
.rel-count {
  font: 600 9.5px/1 var(--m-mono);
  color: var(--ck-on-surface-3);
}
.pill.win {
  background: color-mix(in srgb, var(--ck-success) 16%, transparent);
  border-color: color-mix(in srgb, var(--ck-success) 32%, transparent);
  color: var(--ck-success);
  font-weight: 600;
}
.pill.lose {
  color: var(--ck-on-surface-3);
  text-decoration: line-through;
}
.pill.rule {
  background: rgba(255, 209, 102, 0.1);
  border-color: rgba(255, 209, 102, 0.28);
  color: var(--ck-warning);
}
.rel-pill {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  border: 1px solid transparent;
  cursor: pointer;
  font-size: 11px !important;
  padding: 2px 7px !important;
}
.rel-pill.win {
  background: color-mix(in srgb, var(--ck-success) 14%, transparent);
  border-color: color-mix(in srgb, var(--ck-success) 30%, transparent);
  color: var(--ck-success);
}
.rel-pill.lose {
  background: rgba(255, 107, 149, 0.11);
  border-color: rgba(255, 107, 149, 0.28);
  color: #ff8aac;
}
.rel-pill-n {
  font-family: var(--m-mono);
  font-size: 8.5px;
  opacity: 0.85;
}
.rel-btn-ico {
  width: 13px;
  height: 13px;
  flex: none;
}
.mods-page .rel-btn .badge-dot {
  margin-left: 2px;
}
.mods-page .group-name {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.mods-page .group-name .tag-ico {
  width: 9px;
  height: 9px;
  color: var(--m-gold);
  opacity: 0.9;
}

/* ---- N 网下载网络出口提示 ---- */
.nxm-net-line {
  margin: 2px 0 6px;
  color: var(--m-text-3);
}
.nxm-net-line b {
  color: var(--m-text-2);
  font-weight: 600;
  font-family: var(--m-mono);
  font-size: 11.5px;
}
.nxm-net-line .link {
  margin-left: 4px;
  font-size: 11.5px;
  color: var(--m-gold);
}

/* ---- 侧栏：分类 / 标签 / MOD组 页签 ---- */
.mods-page .side-tabs {
  display: grid;
  grid-template-columns: 1fr 1fr 1.15fr;
  gap: 3px;
  padding: 3px;
  margin: 2px 0 8px;
  border-radius: 9px;
  border: 1px solid var(--m-line);
  background: rgba(10, 8, 4, 0.55);
}
.mods-page .side-tab {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 2px;
  height: 26px;
  min-width: 0;
  padding: 0 2px;
  border-radius: 7px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--m-text-3);
  font-size: 11.5px;
  font-weight: 600;
  white-space: nowrap;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, color 140ms ease;
}
.mods-page .side-tab .tag-ico {
  width: 10px;
  height: 10px;
}
.mods-page .side-tab:hover {
  color: var(--m-text);
  background: rgba(255, 255, 255, 0.04);
}
.mods-page .side-tab.on {
  color: #fff0b8;
  border-color: rgba(255, 215, 94, 0.42);
  background: linear-gradient(90deg, rgba(255, 215, 94, 0.17), rgba(255, 215, 94, 0.05));
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.05);
}
.mods-page .side-tab-n {
  font: 600 8px/1 var(--m-mono);
  padding: 1px 3px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.07);
  color: var(--m-text-3);
}
.mods-page .side-tab.on .side-tab-n {
  color: var(--m-gold);
  background: rgba(255, 215, 94, 0.14);
}
.mods-page .tag-pane-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  margin: 0 2px 4px;
}
.mods-page .tag-pane-hint {
  font-size: 11px;
  color: var(--m-text-3);
  line-height: 1.3;
}
.mods-page .pane-add {
  margin-left: auto;
  height: 20px;
  padding: 0 6px;
  border-radius: 6px;
  border: 1px solid rgba(255, 215, 94, 0.32);
  background: rgba(255, 215, 94, 0.07);
  color: var(--m-gold);
  font-family: var(--ck-font);
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, color 140ms ease;
}
.mods-page .pane-add:hover {
  background: rgba(255, 215, 94, 0.16);
  border-color: rgba(255, 215, 94, 0.65);
  color: #fff3c9;
}
.mods-page .tag-nav-row {
  gap: 5px;
}
.mods-page .tag-nav-row .tag-ico,
.mods-page .tag-nav-row .grp-ico {
  width: 11px;
  height: 11px;
  color: hsl(var(--tg, 42) 88% 68%);
  transition: color 140ms ease;
}
.mods-page .tag-nav-row.on .tag-ico,
.mods-page .tag-nav-row.on .grp-ico {
  color: var(--m-gold);
}
.mods-page .group-nav-row {
  gap: 4px;
}
.mods-page .group-nav-row .switch {
  flex: none;
}
.mods-page .tag-nav-row .cat-name {
  font-size: 13.5px;
}
.mods-page .tag-nav-row .cat-x {
  margin-left: 0;
}
.mods-page .side-empty {
  margin: 2px 6px 4px;
  padding: 6px 8px;
  border-radius: 7px;
  border: 1px dashed var(--m-line-2);
  color: var(--m-text-3);
  font-size: 11.5px;
  line-height: 1.5;
}
.mods-page .tag-input-side {
  margin-top: 4px;
}

/* 窄窗口收敛列宽，保证列表主列仍有空间 */
@media (max-width: 1400px) {
  .mods-page .mods-split {
    grid-template-columns: var(--cat-w, 208px) minmax(0, 1fr) 292px;
  }
}
@media (max-width: 1200px) {
  .mods-page .mods-split {
    grid-template-columns: var(--cat-w, 208px) minmax(0, 1fr) 268px;
  }
  .mods-page .list-head,
  .mods-page .row {
    grid-template-columns: 22px 38px minmax(0, 1fr) 64px 84px 84px 46px 80px 22px 22px 36px;
    column-gap: 6px;
  }
  .mods-page .mh-count {
    display: none;
  }
}
@media (max-width: 1040px) {
  .mods-page .list-head,
  .mods-page .row {
    grid-template-columns: 22px 38px minmax(0, 1fr) 64px 46px 22px 22px 36px;
  }
  .mods-page .list-head .col-conf,
  .mods-page .row .col-conf,
  .mods-page .list-head .col-tags,
  .mods-page .row .col-tags,
  .mods-page .list-head .col-group,
  .mods-page .row .col-group {
    display: none;
  }
  .mods-page .deploy-chip {
    display: none;
  }
}

/* ==========================================================================
 * 分割线 = 分类：分类色底框 + 折叠 + 二级缩进
 * 颜色由每行 inline 的 --sec-h（分类 color 序号映射色相）驱动，亮/暗主题都自适应。
 * ========================================================================== */
.mods-page .row.mod-in-sec {
  background: hsl(var(--sec-h, 42) 78% 58% / 0.075);
  border-bottom-color: hsl(var(--sec-h, 42) 78% 58% / 0.13);
  box-shadow: inset 3px 0 0 hsl(var(--sec-h, 42) 82% 62% / 0.55);
}
.mods-page .row.mod-in-sec:hover {
  background: hsl(var(--sec-h, 42) 78% 58% / 0.13);
}
.mods-page .row.mod-in-sec.on {
  background: hsl(var(--sec-h, 42) 78% 58% / 0.2);
}
.mods-page .row.mod-in-sec.sec-l2 {
  box-shadow: inset 3px 0 0 hsl(var(--sec-h, 42) 82% 62% / 0.4);
}
.mods-page .row.mod-in-sec.sec-first {
  border-top: 1px solid hsl(var(--sec-h, 42) 78% 58% / 0.22);
  border-top-left-radius: 10px;
  border-top-right-radius: 10px;
}
.mods-page .row.mod-in-sec.sec-last {
  border-bottom: 1px solid hsl(var(--sec-h, 42) 78% 58% / 0.3);
  border-bottom-left-radius: 10px;
  border-bottom-right-radius: 10px;
  margin-bottom: 8px;
}

.mods-page .row.divider-row {
  margin-top: 10px;
  background: hsl(var(--sec-h, 42) 78% 58% / 0.13);
  border: 1px solid hsl(var(--sec-h, 42) 82% 62% / 0.42);
}
.mods-page .row.divider-row:hover {
  background: hsl(var(--sec-h, 42) 78% 58% / 0.2);
  border-color: hsl(var(--sec-h, 42) 82% 62% / 0.72);
}
.mods-page .row.divider-row.sec-l2 {
  /* 与一级对齐，不做缩进错位；用层级图标与稍浅底色区分 */
  background: hsl(var(--sec-h, 42) 78% 58% / 0.09);
}
.mods-page .row.divider-row.collapsed {
  margin-bottom: 6px;
}
.mods-page .divider-row .divider-rule {
  background: linear-gradient(90deg, transparent, hsl(var(--sec-h, 42) 82% 64% / 0.82));
  box-shadow: 0 0 10px hsl(var(--sec-h, 42) 82% 64% / 0.4);
}
.mods-page .divider-row .divider-title ~ .divider-rule {
  background: linear-gradient(90deg, hsl(var(--sec-h, 42) 82% 64% / 0.82), transparent);
}
.mods-page .divider-row .divider-title {
  border-color: hsl(var(--sec-h, 42) 82% 64% / 0.45);
  background: hsl(var(--sec-h, 42) 78% 58% / 0.16);
  color: hsl(var(--sec-h, 42) 85% 82%);
  text-shadow: 0 0 16px hsl(var(--sec-h, 42) 82% 64% / 0.35);
  font-size: 15.5px;
}
.mods-page .divider-row .divider-toggle {
  opacity: 1;
  width: 24px;
  height: 24px;
  font-size: 14.5px;
  color: hsl(var(--sec-h, 42) 85% 76%);
  border-color: hsl(var(--sec-h, 42) 82% 64% / 0.32);
}
.mods-page .divider-row .divider-toggle:hover {
  background: hsl(var(--sec-h, 42) 78% 58% / 0.22);
  border-color: hsl(var(--sec-h, 42) 82% 64% / 0.6);
  color: #fff;
}
.mods-page .divider-row .divider-muted {
  flex: none;
  font-size: 13.5px;
  color: hsl(var(--sec-h, 42) 40% 68%);
  opacity: 0.85;
}
/* 一/二级标识图标：一级是层叠（顶层分类），二级是折线箭头（子分类） */
.mods-page .divider-lv {
  flex: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 24px;
  border-radius: 7px;
  color: hsl(var(--sec-h, 42) 85% 74%);
  background: hsl(var(--sec-h, 42) 78% 58% / 0.12);
  border: 1px solid hsl(var(--sec-h, 42) 82% 64% / 0.32);
}
.mods-page .divider-lv svg {
  width: 14px;
  height: 14px;
}
.mods-page .divider-lv.lv2 {
  color: #fff;
  background: hsl(var(--sec-h, 42) 78% 58% / 0.26);
  border-color: hsl(var(--sec-h, 42) 82% 64% / 0.55);
}

/* 侧栏分类树：一级分类下挂二级分类，用树线与分支横线表达层级（不再用字符） */
.mods-page .cat-children {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 2px;
  margin-left: 14px;
  padding-left: 12px;
  border-left: 1px solid rgba(255, 215, 94, 0.24);
}
.mods-page .cat-row.cat-child {
  position: relative;
  padding-left: 6px;
  font-size: 13px;
  color: var(--ck-on-surface-2);
}
.mods-page .cat-row.cat-child::before {
  content: '';
  position: absolute;
  left: -12px;
  top: 50%;
  width: 10px;
  height: 1px;
  background: rgba(255, 215, 94, 0.24);
}
.mods-page .cat-row .cat-sub-btn {
  font-weight: 700;
}
</style>

<style>
/* ==========================================================================
 * Teleport 到 body 的浮层（弹窗 / 确认框 / 右键菜单 / 依赖下拉 / Toast）脱离 .mods-page，
 * 拿不到上面的暖黑暗金令牌。壳把当前模块 id 同步到 <html data-module="mods">，
 * 这里在根元素补同一套令牌，保证 MOD 模块的弹窗/下拉也是暖黑暗金，而不是全局蓝黑。
 * .app-root 自带令牌，作用域内的页面不受本规则影响。
 * ========================================================================== */
html[data-ck-shell][data-module='mods'] {
  color-scheme: dark;
  /* 与 .mods-page 保持同一套暖黑暗金变量：弹窗/浮层被 Teleport 到 body，
     拿不到 .mods-page 上的 --m-* 令牌，这里补一份，否则弹窗里的金色按钮等会掉色。 */
  --m-gold: var(--m-accent, #ffd75e);
  --m-flare: #ff9f43;
  --m-bg: #0a0906;
  --m-panel: rgba(22, 19, 12, 0.88);
  --m-panel-2: rgba(32, 27, 16, 0.8);
  --m-line: rgba(255, 215, 94, 0.14);
  --m-line-2: rgba(255, 224, 130, 0.3);
  --m-text: #f5f1e6;
  --m-text-2: #bdb49f;
  --m-text-3: #8f8873;
  --m-cyan: var(--m-gold);
  --m-pink: var(--m-flare);
  --m-amber: #ffc857;
  --m-mint: #3df0a5;
  --m-mono: ui-monospace, 'Cascadia Code', 'JetBrains Mono', 'SF Mono', Consolas, monospace;
  --ck-panel: #1b1710;
  --ck-panel-solid: #1b1710;
  --ck-panel-sunken: rgba(255, 255, 255, 0.045);
  --ck-panel-hover: rgba(255, 255, 255, 0.08);
  --ck-on-surface: #f5f1e6;
  --ck-on-surface-2: #bdb49f;
  --ck-on-surface-3: #8f8873;
  --ck-line: rgba(255, 215, 94, 0.14);
  --ck-line-strong: rgba(255, 224, 130, 0.3);
  --ck-scrim: rgba(8, 6, 3, 0.56);
  --ck-accent: var(--m-accent, #ffd75e);
  --ck-accent-hover: #fff0b8;
  --ck-accent-soft: rgba(255, 215, 94, 0.12);
  --ck-accent-contrast: #221a02;
  --ck-success: #3df0a5;
  --ck-warning: #ffc857;
  --ck-danger: #ff7a7a;
  --ck-danger-soft: rgba(255, 122, 122, 0.14);
  --ck-track: rgba(255, 255, 255, 0.1);
  --ck-focus-ring: 0 0 0 2px rgba(255, 215, 94, 0.55);
  --ck-shadow-e1: 0 1px 2px rgba(0, 0, 0, 0.32);
  --ck-shadow-e2: 0 8px 22px rgba(0, 0, 0, 0.4);
  --ck-shadow-e3: 0 18px 48px rgba(0, 0, 0, 0.55);
}
/* 移除下载记录确认框 */
.dl-rm-notes {
  margin: 8px 0 10px;
  padding-left: 18px;
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 12.5px;
  line-height: 1.65;
  color: var(--ck-on-surface-2);
}
.dl-rm-notes b {
  color: var(--ck-on-surface);
}

/* MOD 设置 · N 网 API key（大输入框 + 独立状态 + 明确区分的说明块） */
.nk-field {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px 12px 11px;
  margin: 4px 0 10px;
  border-radius: 10px;
  border: 1px solid var(--ck-line);
  background: rgba(255, 255, 255, 0.025);
}
.nk-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.nk-label {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--ck-on-surface);
  letter-spacing: 0.02em;
}
.nk-state {
  font-size: 11.5px;
  padding: 1px 8px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  color: var(--ck-on-surface-3);
  background: rgba(255, 255, 255, 0.04);
}
.nk-state.on {
  color: #3df0a5;
  border-color: rgba(61, 240, 165, 0.32);
  background: rgba(61, 240, 165, 0.1);
}
.nk-row {
  display: flex;
  align-items: center;
  gap: 8px;
}
.nk-input {
  flex: 1;
  min-width: 0;
  height: 36px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid var(--ck-line-strong, var(--ck-line));
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-family: var(--ck-mono);
  font-size: 13px;
  letter-spacing: 0.02em;
  outline: none;
  transition: border-color 140ms ease, box-shadow 140ms ease;
}
.nk-input::placeholder {
  color: var(--ck-on-surface-3);
  font-family: var(--ck-font);
  letter-spacing: 0;
}
.nk-input:focus {
  border-color: var(--ck-accent);
  box-shadow: 0 0 0 2px rgba(255, 215, 94, 0.18);
}
.nk-hint {
  margin: 0;
  padding: 8px 10px;
  border-radius: 8px;
  border-left: 2px solid rgba(255, 215, 94, 0.55);
  background: rgba(255, 215, 94, 0.055);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  line-height: 1.65;
}

/* ---- 覆盖选项：只看有冲突 ---- */
.ov-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  margin: 2px 0 8px;
}
.ov-stat {
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.ov-stat b {
  color: var(--ck-warning);
  font-family: var(--ck-mono);
}
.ov-filter {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 26px;
  padding: 0 9px;
  border: 1px solid var(--ck-line);
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
}
.ov-filter:hover {
  border-color: var(--ck-line-strong);
}
.ov-filter.on {
  border-color: color-mix(in srgb, var(--ck-warning) 55%, transparent);
  background: rgba(255, 209, 102, 0.12);
  color: var(--ck-warning);
}
.ov-filter-box {
  width: 13px;
  height: 13px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--ck-line-strong);
  border-radius: 3px;
  font-size: 10px;
  line-height: 1;
  color: var(--ck-warning);
}
.ov-filter.on .ov-filter-box {
  border-color: var(--ck-warning);
}

/* ---- 列表冲突列：覆盖 / 被覆盖 / 全被覆盖 区分明显 ---- */
.mods-page .pill.ov-all {
  color: var(--ck-danger);
  border-color: color-mix(in srgb, var(--ck-danger) 45%, transparent);
  background: color-mix(in srgb, var(--ck-danger) 16%, transparent);
  font-weight: 700;
  white-space: nowrap;
}

/* ---- 详情页：别名与 N 网链接 ---- */
.d-orig {
  margin-top: 2px;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.nx-page-link {
  font-weight: 600;
}

/* ---- 依赖与冲突总览（放大后可读） ---- */
.ck-modal-scrim .ck-modal.xl .rel-pair {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  padding: 11px 14px;
  border-radius: 10px;
  background: var(--ck-panel-sunken);
  font-size: 13px;
}
.ck-modal-scrim .ck-modal.xl .rel-pair:hover {
  border-color: color-mix(in srgb, var(--ck-accent) 50%, transparent);
  background: var(--ck-accent-soft);
}
.conf-pairs-wrap {
  max-height: none;
}
.conf-pairs-wrap .conf-title {
  font-size: 13px;
  margin-bottom: 4px;
}
.pair-side {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  min-width: 0;
  padding: 4px 10px 4px 8px;
  border-radius: 8px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  max-width: 42%;
}
.pair-side.win {
  border-color: color-mix(in srgb, var(--ck-warning) 45%, transparent);
  background: color-mix(in srgb, var(--ck-warning) 12%, transparent);
}
.pair-side.lose {
  border-color: color-mix(in srgb, var(--ck-danger) 40%, transparent);
  background: color-mix(in srgb, var(--ck-danger) 10%, transparent);
}
.pair-role {
  flex: none;
  font: 600 10.5px/1 var(--ck-font);
  padding: 3px 6px;
  border-radius: 999px;
  color: var(--ck-on-surface-3);
  background: var(--ck-panel-sunken);
}
.pair-side.win .pair-role {
  color: var(--ck-warning);
  background: rgba(255, 209, 102, 0.16);
}
.pair-side.lose .pair-role {
  color: var(--ck-danger);
  background: rgba(255, 107, 149, 0.14);
}
.pair-name {
  border: none;
  background: transparent;
  padding: 0;
  color: var(--ck-on-surface);
  font-size: 13.5px;
  font-weight: 700;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-align: left;
}
.pair-name:hover {
  text-decoration: underline;
}
.cmp-btn {
  margin-left: auto;
  height: 28px;
  padding: 0 12px;
  border: 1px solid color-mix(in srgb, var(--ck-accent) 55%, transparent);
  border-radius: 8px;
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-size: 12.5px;
  font-weight: 700;
  cursor: pointer;
  white-space: nowrap;
}
.cmp-btn:hover {
  background: color-mix(in srgb, var(--ck-accent) 22%, transparent);
}
.conf-tip {
  margin-top: 8px;
}
.conf-res {
  margin-top: 14px;
  padding-top: 10px;
  border-top: 1px solid var(--ck-line);
}
.conf-res summary {
  cursor: pointer;
  font-size: 13px;
  font-weight: 600;
  color: var(--ck-on-surface-2);
  margin-bottom: 6px;
}
.conf-res summary .muted {
  font-weight: 400;
  margin-left: 6px;
}
.rel-count {
  font: 600 11px/1 var(--ck-mono);
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}

/* ---- 冲突对比弹窗（左右双栏） ---- */
.cmp-head {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
  align-items: stretch;
  gap: 12px;
  margin-bottom: 10px;
}
.cmp-side {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
  padding: 10px 12px;
  border: 1px solid var(--ck-line);
  border-radius: 10px;
  background: var(--ck-panel-sunken);
}
.cmp-side.win {
  border-color: color-mix(in srgb, var(--ck-warning) 50%, transparent);
  background: color-mix(in srgb, var(--ck-warning) 10%, transparent);
}
.cmp-side.lose {
  border-color: color-mix(in srgb, var(--ck-danger) 45%, transparent);
  background: color-mix(in srgb, var(--ck-danger) 10%, transparent);
}
.cmp-tag {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.03em;
}
.cmp-side.win .cmp-tag {
  color: var(--ck-warning);
}
.cmp-side.lose .cmp-tag {
  color: var(--ck-danger);
}
.cmp-name {
  font-size: 15px;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cmp-sub {
  font-size: 11.5px;
  color: var(--ck-on-surface-3);
}
.cmp-vs {
  align-self: center;
  font: 700 12px/1 var(--ck-mono);
  color: var(--ck-on-surface-3);
  padding: 4px 8px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
}
.cmp-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  margin-bottom: 8px;
}
.cmp-sum {
  font-size: 13px;
  color: var(--ck-on-surface-2);
}
.cmp-sum b {
  color: var(--ck-danger);
  font-family: var(--ck-mono);
  font-size: 14px;
}
.cmp-check {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  color: var(--ck-on-surface-2);
  cursor: pointer;
  user-select: none;
}
.cmp-table {
  border: 1px solid var(--ck-line);
  border-radius: 10px;
  overflow: hidden;
  background: var(--ck-panel-sunken);
}
.cmp-thead {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  border-bottom: 1px solid var(--ck-line);
  background: var(--ck-panel);
}
.cmp-thead .th {
  padding: 8px 12px;
  font-size: 12px;
  font-weight: 700;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cmp-thead .th.a {
  color: var(--ck-warning);
  border-right: 1px solid var(--ck-line);
}
.cmp-thead .th.b {
  color: var(--ck-danger);
}
.cmp-body {
  max-height: 50vh;
  overflow-y: auto;
}
.cmp-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  border-bottom: 1px solid color-mix(in srgb, var(--ck-line) 60%, transparent);
}
.cmp-row:last-child {
  border-bottom: none;
}
.cmp-row.conflict {
  background: color-mix(in srgb, var(--ck-danger) 5%, transparent);
}
.cmp-cell {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  min-height: 30px;
  padding: 5px 12px;
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.cmp-cell.a {
  border-right: 1px solid var(--ck-line);
}
.cmp-cell.miss {
  color: var(--ck-on-surface-3);
  opacity: 0.55;
}
.cmp-cell.win {
  background: color-mix(in srgb, var(--ck-warning) 12%, transparent);
  color: var(--ck-warning);
}
.cmp-cell.lose {
  background: color-mix(in srgb, var(--ck-danger) 13%, transparent);
  color: var(--ck-danger);
}
.cmp-path {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cmp-flag {
  flex: none;
  padding: 2px 6px;
  border-radius: 999px;
  font-size: 10.5px;
  font-weight: 700;
}
.cmp-flag.win-flag {
  color: var(--ck-warning);
  background: rgba(255, 209, 102, 0.16);
  border: 1px solid color-mix(in srgb, var(--ck-warning) 45%, transparent);
}
.cmp-flag.lose-flag {
  color: var(--ck-danger);
  background: rgba(255, 107, 149, 0.14);
  border: 1px solid color-mix(in srgb, var(--ck-danger) 45%, transparent);
}
.cmp-legend .lg {
  display: inline-block;
  padding: 1px 6px;
  border-radius: 999px;
  font-weight: 700;
}
.cmp-legend .lg.win {
  color: var(--ck-warning);
  background: rgba(255, 209, 102, 0.14);
}
.cmp-legend .lg.lose {
  color: var(--ck-danger);
  background: rgba(255, 107, 149, 0.14);
}

/* 弹窗字号与 MOD 页面对齐（Modal 在 body 下） */
.ck-modal-scrim .ck-modal-head h2 {
  font-size: 15px;
}
.ck-modal-scrim .ck-modal-body {
  font-size: 13.5px;
}
</style>
