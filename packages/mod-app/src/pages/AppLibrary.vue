<script setup lang="ts">
/**
 * A-01 应用库（M5+）：两视图（图标 / 列表）+ A-02 编辑抽屉。
 * 分类体系统一走 group 归属（右键菜单「分类▸」/ 多选归类 / 抽屉下拉 / pill 拖归类），
 * 分组视图与吸附成组手势已移除（Lei 定稿：不需要分组）。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader, FilterBar, ConfirmDialog, ToastStack, Skeleton, CloseButton } from '@ck/ui'
import { escStack, onDragDrop, shellPickFile, usePlatform } from '@ck/kernel'
import { useAppStore } from '../store'
import { useLongPress } from '../longPress'
import type { AppRow, ComboRow } from '../store'

const router = useRouter()
const route = useRoute()
const store = useAppStore()
const { isMac } = usePlatform()

/** 统一的错误文案（IPC 抛出来的可能是字符串也可能是 {message}） */
function errText(e: unknown): string {
  if (typeof e === 'string') return e
  if (e && typeof e === 'object' && 'message' in e) return String((e as { message: unknown }).message)
  return String(e)
}

// ---------------- 视图状态 ----------------
const activeCategory = ref<string>('全部')
/** 分类侧边栏宽度：拖动右边缘调整并记住偏好 */
const catSideWidth = ref(188)
const LS_CAT_SIDE = 'ck:app:catSideWidth'
try {
  const w = Number(localStorage.getItem(LS_CAT_SIDE) ?? 0)
  if (w >= 140 && w <= 360) catSideWidth.value = w
} catch {
  /* ignore */
}
function startCatSideResize(e: PointerEvent) {
  e.preventDefault()
  const startX = e.clientX
  const startW = catSideWidth.value
  const move = (ev: PointerEvent) => {
    catSideWidth.value = Math.min(360, Math.max(140, startW + ev.clientX - startX))
  }
  const up = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', up)
    try {
      localStorage.setItem(LS_CAT_SIDE, String(catSideWidth.value))
    } catch {
      /* ignore */
    }
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', up)
}
const query = ref('')

/** A1 图标尺寸三档（参考 AppMgr 的 --icon-size 方案），localStorage 持久化 */
type IconSize = 'sm' | 'md' | 'lg'
// px 值写进 label，用户能看出对应 Windows 哪一档（小 32 = 任务栏/平铺，中 48 = 中图标）
// 三档都取 Windows / ICO 原生尺寸：24（任务栏）、32（平铺，默认）、48（中图标 / 桌面）
const ICON_SIZES: Array<{ id: IconSize; label: string; px: number }> = [
  { id: 'sm', label: '小', px: 24 },
  { id: 'md', label: '中', px: 32 },
  { id: 'lg', label: '大', px: 48 },
]
const iconSize = ref<IconSize>((localStorage.getItem('ck.app.iconSize') as IconSize) || 'md')
function setIconSize(v: IconSize) {
  iconSize.value = v
  localStorage.setItem('ck.app.iconSize', v)
}

/** A2 扫描范围：是否包含系统自带应用（公共开始菜单 = ProgramData） */
const includeSystem = ref(localStorage.getItem('ck.app.scanSystem') !== '0')
function toggleIncludeSystem() {
  includeSystem.value = !includeSystem.value
  localStorage.setItem('ck.app.scanSystem', includeSystem.value ? '1' : '0')
}

/** 统一扫描入口（各处按钮都走它，带上扫描范围） */
function doScan() {
  void store.scan(includeSystem.value)
}

// F-02 右键菜单「分类」子菜单 + 新建分类对话框（入口在页面头统一按钮区，命令域「新建命令」同款）
const ctxSub = ref<'category' | null>(null)
/** 分类管理弹窗（新增 + 删除集中管理） */
const catMgr = ref(false)
const newCatName = ref('')
/** 删除分类确认（管理弹窗 ✕ 触发；删除后组内应用回到未分类） */
const confirmCat = ref<{ id: number; name: string } | null>(null)

/** 分类行内改名草稿（管理弹窗） */
const renamingCat = ref<{ id: number; from: string; to: string } | null>(null)

/** 分类成员计数（管理弹窗列表） */
function catCount(id: number): number {
  return store.items.filter((it) => it.groupId === id).length
}

async function doRenameCategory() {
  const r = renamingCat.value
  if (!r) return
  const to = r.to.trim()
  if (!to || to === r.from) {
    renamingCat.value = null
    return
  }
  await store.groupRename(r.id, to)
  toasts.value?.pushToast({ tone: 'success', title: '分类已改名', subtitle: `${r.from} → ${to}` })
  renamingCat.value = null
}

async function createCategory() {
  const name = newCatName.value.trim()
  if (!name) return
  await store.groupCreate(name)
  newCatName.value = ''
  toasts.value?.pushToast({ tone: 'success', title: '分类已创建', subtitle: name })
}

async function confirmCatYes() {
  if (!confirmCat.value) return
  await store.groupDelete(confirmCat.value.id)
  toasts.value?.pushToast({
    tone: 'success',
    title: '分类已删除',
    subtitle: `「${confirmCat.value.name}」内的应用已回到未分类`,
  })
  confirmCat.value = null
}

// A-02 编辑抽屉
const drawerOpen = ref(false)
const form = ref({
  id: undefined as number | undefined,
  name: '',
  path: '',
  args: '',
  workdir: '',
  category: '',
  favorite: false,
  groupId: undefined as number | undefined,
})
const confirmDelete = ref<AppRow | null>(null)

// ---------------- F-05 拖入导入 ----------------
const dropActive = ref(false)
const dropCount = ref(0)
const toasts = ref<InstanceType<typeof ToastStack> | null>(null)
let progressId: number | null = null
let scanProgressId: number | null = null
let unlistenDrop: (() => void) | null = null

async function registerDrop() {
  unlistenDrop = await onDragDrop((e) => {
    if (e.type === 'enter') {
      dropActive.value = true
      dropCount.value = e.paths?.length ?? 0
    } else if (e.type === 'drop') {
      dropActive.value = false
      if (e.paths?.length) void store.importFiles(e.paths)
    } else {
      dropActive.value = false
    }
  })
}

watch(
  () => store.importProgress,
  (p) => {
    if (!p) return
    progressId = toasts.value?.upsertProgress({
      id: progressId ?? undefined,
      title: '导入文件',
      done: p.done,
      total: p.total,
    }) ?? progressId
  }
)

watch(
  () => store.lastImport,
  (r) => {
    if (!r) return
    if (progressId !== null) {
      toasts.value?.finishProgress(progressId)
      progressId = null
    }
    toasts.value?.pushToast({
      tone: r.added > 0 ? 'success' : 'info',
      title: '导入完成',
      subtitle: `已添加 ${r.added} / 跳过 ${r.skipped}`,
    })
  }
)

// ---------------- O-01 扫描本机 ----------------
watch(
  () => store.scanProgress,
  (p) => {
    if (!p) return
    // ⚠ 必须回传 id：upsertProgress 只有带 id 才更新已有条目，
    // 否则每个进度事件都会新建一条（表现为"进度条出现多个"）
    scanProgressId = toasts.value?.upsertProgress({
      id: scanProgressId ?? undefined,
      title: '扫描本机应用',
      subtitle: p.name ? `正在添加：${p.name}` : '正在收集快捷方式…',
      done: p.done,
      total: p.total,
    }) ?? scanProgressId
  }
)

watch(
  () => store.lastScan,
  (r) => {
    if (!r) return
    if (scanProgressId !== null) {
      toasts.value?.finishProgress(scanProgressId)
      scanProgressId = null
    }
    toasts.value?.pushToast({
      tone: r.added > 0 ? 'success' : 'info',
      title: '扫描完成',
      subtitle: `发现 ${r.found} · 已添加 ${r.added} / 跳过 ${r.skipped}`,
    })
  }
)

onMounted(async () => {
  await store.init()
  void registerDrop()
  window.addEventListener('pointerup', onGlobalPointerUp)
  window.addEventListener('pointercancel', onGlobalPointerUp)
  // W-02 实体直达：/app?select=ID → 定位并打开编辑抽屉
  const sel = Number(route.query.select ?? 0)
  if (sel) {
    const it = store.items.find((x) => x.id === sel)
    if (it) openEditor(it)
  }
})

onUnmounted(() => {
  unlistenDrop?.()
  unlistenDrop = null
  window.removeEventListener('pointerup', onGlobalPointerUp)
  window.removeEventListener('pointercancel', onGlobalPointerUp)
  clearSnap()
  press.cancel()
})

// ---------------- 图标 / 列表视图共用筛选 ----------------
const filtered = computed(() =>
  store.items.filter((it) => {
    const catOk =
      // 「全部」不显示系统应用（Win 自带那批只在「系统应用」里出现）
      (activeCategory.value === '全部' && !it.isSystem) ||
      (activeCategory.value === '系统应用' && it.isSystem) ||
      (activeCategory.value === '收藏' && it.favorite) ||
      (activeCategory.value === '未分类' && !it.groupId) ||
      (activeCategory.value !== '全部' &&
        activeCategory.value !== '收藏' &&
        activeCategory.value !== '未分类' &&
        String(it.groupId ?? '') === activeCategory.value)
    const q = query.value.trim().toLowerCase()
    const qOk = !q || it.name.toLowerCase().includes(q) || it.path.toLowerCase().includes(q)
    return catOk && qOk
  })
)

// ---------------- 组合（把多个应用收成一个文件夹瓦片） ----------------
/** 组合配色：建组时随机取一个，弹窗里可换（与分类色板同源，观感统一） */
const COMBO_COLORS = [
  '#5B7CFA', '#00A68C', '#F0913C', '#C1547B',
  '#7C6BD6', '#4B9CD3', '#8DA34A', '#B5643C',
]
/** 打开中的组合弹窗（combo id）；null = 关闭 */
const comboOpen = ref<number | null>(null)
/** 拖拽悬停中的组合瓦片（收纳口高亮） */
const dropComboId = ref<number | null>(null)
/** 弹窗里的名称草稿（回车 / 失焦提交，避免每敲一个字就落库） */
const comboNameDraft = ref('')
watch(comboOpen, (id) => {
  comboNameDraft.value = id === null ? '' : store.combos.find((c) => c.id === id)?.name ?? ''
  if (id === null) {
    escStack.pop('popover-detail')
  } else {
    escStack.push('popover-detail', () => {
      comboOpen.value = null
    })
  }
})

/** 组合总成员数：角标说的是「这一堆一共几项」，不随当前分类过滤变小 */
function comboTotal(id: number): number {
  return store.items.filter((it) => it.comboId === id).length
}

type GridNode =
  | { kind: 'app'; key: string; item: AppRow }
  | { kind: 'combo'; key: string; combo: ComboRow; members: AppRow[] }

/**
 * 网格节点：默认把同一组合折叠成一格（位置 = 组内第一项的排序位置）。
 * 搜索时**摊平** —— 组里的每一项都必须搜得到；当前过滤下只剩 1 项的组合也摊平，
 * 画成文件夹却只装一张卡没有意义（与原版 normalizeGroups 的取舍一致）。
 */
const nodes = computed<GridNode[]>(() => {
  const items = filtered.value
  if (query.value.trim()) {
    return items.map((it) => ({ kind: 'app' as const, key: `a${it.id}`, item: it }))
  }
  const byCombo = new Map<number, AppRow[]>()
  for (const it of items) {
    if (it.comboId == null) continue
    const arr = byCombo.get(it.comboId)
    if (arr) arr.push(it)
    else byCombo.set(it.comboId, [it])
  }
  const seen = new Set<number>()
  const out: GridNode[] = []
  for (const it of items) {
    if (it.comboId == null) {
      out.push({ kind: 'app', key: `a${it.id}`, item: it })
      continue
    }
    if (seen.has(it.comboId)) continue
    seen.add(it.comboId)
    const members = byCombo.get(it.comboId) ?? []
    const combo = store.combos.find((c) => c.id === it.comboId)
    if (!combo || members.length < 2) out.push({ kind: 'app', key: `a${it.id}`, item: it })
    else out.push({ kind: 'combo', key: `c${combo.id}`, combo, members })
  }
  return out
})

/** 弹窗当前展示的组合（组合被解散时自动为 null，弹窗随之关闭） */
const comboView = computed(() => {
  const id = comboOpen.value
  if (id === null) return null
  const combo = store.combos.find((c) => c.id === id)
  if (!combo) return null
  return { combo, members: store.comboMembers(id) }
})

// ---------------- 组合内成员拖动排序 ----------------
/**
 * 组内顺序没有独立字段：成员顺序就是全局 sort_order 的相对次序。
 * 所以拖完只把「这几个成员占的格位」按新顺序重填，其余应用的相对位置不动。
 */
const comboDrag = ref<{ id: number; over: number } | null>(null)
let comboPress: { id: number; x: number; y: number } | null = null

function onTileDown(e: PointerEvent, m: AppRow) {
  if (e.button !== 0) return
  comboPress = { id: m.id, x: e.clientX, y: e.clientY }
  ;(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
}

function onTileMove(e: PointerEvent) {
  if (!comboPress) return
  // 5px 死区：避免手抖把「双击启动」变成拖动
  if (!comboDrag.value && Math.hypot(e.clientX - comboPress.x, e.clientY - comboPress.y) < 5) return
  const tiles = Array.from(document.querySelectorAll<HTMLElement>('.combo-tile'))
  let over = tiles.length
  for (let i = 0; i < tiles.length; i++) {
    const r = tiles[i].getBoundingClientRect()
    if (e.clientY < r.top + r.height / 2) {
      over = i
      break
    }
  }
  comboDrag.value = { id: comboPress.id, over }
}

function onTileUp() {
  const press = comboPress
  const drag = comboDrag.value
  comboPress = null
  comboDrag.value = null
  const view = comboView.value
  if (!press || !drag || !view) return
  const from = view.members.findIndex((m) => m.id === press.id)
  if (from < 0) return
  let to = drag.over
  if (to > from) to -= 1
  if (to === from) return
  const next = [...view.members]
  const [moving] = next.splice(from, 1)
  next.splice(to, 0, moving)
  void applyComboOrder(next.map((m) => m.id))
}

async function applyComboOrder(memberIds: number[]) {
  const all = store.items.map((i) => i.id)
  const moving = new Set(memberIds)
  const slots: number[] = []
  all.forEach((id, idx) => {
    if (moving.has(id)) slots.push(idx)
  })
  if (slots.length !== memberIds.length) return
  const next = [...all]
  slots.forEach((slot, i) => {
    next[slot] = memberIds[i]
  })
  await store.setOrder(next)
}

/** 单击组合瓦片：多选态 = 整组选中（组合是一个单位）；否则打开弹窗 */
function onComboClick(n: { combo: ComboRow; members: AppRow[] }) {
  // 长按收尾 / 拖拽收尾的那次 click 都不该再触发「打开弹窗」
  const eaten = press.consumeClick()
  if (suppressClick || eaten) {
    suppressClick = false
    return
  }
  if (store.selecting) {
    const ids = n.members.map((m) => m.id)
    const all = ids.every((id) => store.selected.includes(id))
    if (all) store.selected = store.selected.filter((id) => !ids.includes(id))
    else for (const id of ids) if (!store.selected.includes(id)) store.selected.push(id)
    return
  }
  comboOpen.value = n.combo.id
}

/** 多选工具条「组合」：把选中项收成一个新组合（至少 2 项） */
async function createComboFromSelection() {
  const ids = [...store.selected]
  if (ids.length < 2) return
  const color = COMBO_COLORS[Math.floor(Math.random() * COMBO_COLORS.length)]
  const c = await store.comboCreate(ids, color)
  if (!c) {
    toasts.value?.pushToast({ tone: 'error', title: '创建组合失败', subtitle: '至少需要选择 2 个应用' })
    return
  }
  store.exitSelecting()
  toasts.value?.pushToast({ tone: 'success', title: '已创建组合', subtitle: `${c.name} · ${ids.length} 项` })
}

async function renameCombo(name: string) {
  const v = comboView.value
  if (!v) return
  const to = name.trim()
  if (!to || to === v.combo.name) return
  await store.comboRename(v.combo.id, to)
}

async function setComboColor(color: string) {
  const v = comboView.value
  if (!v || v.combo.color === color) return
  await store.comboColor(v.combo.id, color)
}

async function dissolveCombo() {
  const v = comboView.value
  if (!v) return
  const n = v.members.length
  await store.comboDissolve(v.combo.id)
  comboOpen.value = null
  toasts.value?.pushToast({ tone: 'info', title: '组合已解散', subtitle: `${n} 个应用已回到应用库` })
}

/** 弹窗里把某个成员移出组合（剩 1 项时后端会顺手解散，弹窗随 comboView 变 null 自动关） */
async function removeFromCombo(id: number) {
  await store.comboAssign([id], null)
}

/** 弹窗里双击成员 = 启动（和网格里双击应用卡一致） */
function launchFromCombo(it: AppRow) {
  void launchAndReport(it)
}

/** F-02 右键菜单（组合瓦片）：打开 / 解散 */
const comboCtx = ref<{ x: number; y: number; combo: ComboRow } | null>(null)

function openComboCtxMenu(e: MouseEvent, combo: ComboRow) {
  comboCtx.value = {
    x: Math.min(e.clientX, window.innerWidth - 240),
    y: Math.min(e.clientY, window.innerHeight - 140),
    combo,
  }
}

async function comboCtxRun(action: 'open' | 'dissolve') {
  const c = comboCtx.value?.combo
  comboCtx.value = null
  if (!c) return
  if (action === 'open') {
    comboOpen.value = c.id
    return
  }
  const n = comboTotal(c.id)
  await store.comboDissolve(c.id)
  toasts.value?.pushToast({ tone: 'info', title: '组合已解散', subtitle: `${n} 个应用已回到应用库` })
}

// ---------------- A-02 抽屉 ----------------
function openEditor(item?: AppRow) {
  form.value = item
    ? {
        id: item.id,
        name: item.name,
        path: item.path,
        args: item.args ?? '',
        workdir: item.workdir ?? '',
        category: item.category ?? '',
        favorite: item.favorite,
        groupId: item.groupId ?? undefined,
      }
    : {
        id: undefined,
        name: '',
        path: '',
        args: '',
        workdir: '',
        category: '',
        favorite: false,
        groupId: undefined,
      }
  drawerOpen.value = true
}

async function saveDrawer() {
  await store.upsert({
    id: form.value.id,
    name: form.value.name || '未命名',
    path: form.value.path,
    args: form.value.args || undefined,
    workdir: form.value.workdir || undefined,
    favorite: form.value.favorite,
    groupId: form.value.groupId,
  })
  drawerOpen.value = false
}

/** A5：系统选文件（.exe/.lnk/.app），选中后自动补名称 */
async function pickAppPath() {
  const picked = await shellPickFile('程序', 'exe,lnk,app,desktop')
  if (!picked) return
  form.value.path = picked
  if (!form.value.name.trim()) {
    const base = picked.replace(/\\/g, '/').split('/').pop() ?? ''
    form.value.name = base.replace(/\.(exe|lnk|app|desktop)$/i, '')
  }
}

function onBack() {
  router.push('/')
}

async function confirmDeleteYes() {
  if (confirmDelete.value) await store.remove(confirmDelete.value.id)
  confirmDelete.value = null
}

/** 卡片首字母色（PE 图标抽取后续接） */
function letterColor(name: string): string {
  const palette = ['#4C5BD4', '#3E6BD4', '#2C8FD6', '#E05252', '#7A63CF', '#DE8B2E', '#1F9D62']
  let h = 0
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) >>> 0
  return palette[h % palette.length]
}

/** 列表视图状态点：24h 内用过 = 绿，否则灰 */
// ---------------- 拖拽归类 / 排序（Pointer Events 统一手势） ----------------
// 时序照搬原版 app-mgr：按住不动 450ms → 编辑模式；一动就取消长按 → 拖拽排序/归类。
// 两条手势互斥，但编辑模式下仍可拖（拖已选中的卡 = 整批一起走，与原版一致）。
const DRAG_THRESHOLD = 6 // px，径向位移超过即判定为拖拽
const LONG_PRESS_MS = 450
const LONG_PRESS_TOLERANCE = 8 // px，单轴位移超过即取消长按（原版同值）
/** 本次拖拽携带的 id 集合：编辑模式拖已选卡 = 整批，否则只有一张 */
const dragIds = ref<number[]>([])
const dropPill = ref<string | null>(null)
const dropCardId = ref<number | null>(null)
/** 插入点在目标卡的右半边（松手插到它之后），随指针在卡片左右半区切换 */
const dropAfter = ref(false)
/** 拖到网格空白处：松手把这批卡追加到列表末尾（落点标在「添加应用」卡左侧） */
const dropAppend = ref(false)
/** 悬停在某张卡上「停住」的目标：松手就与它合成一个组合（原版吸附成组） */
const snapCardId = ref<number | null>(null)
const SNAP_MS = 620
let snapTimer: ReturnType<typeof setTimeout> | null = null
/** 开始为某张卡计时，换目标就重新计 */
function armSnap(id: number | null) {
  if (snapTimer) {
    clearTimeout(snapTimer)
    snapTimer = null
  }
  if (snapCardId.value !== null && snapCardId.value !== id) snapCardId.value = null
  if (id === null) return
  snapTimer = setTimeout(() => {
    snapCardId.value = id
    snapTimer = null
  }, SNAP_MS)
}
function clearSnap() {
  if (snapTimer) {
    clearTimeout(snapTimer)
    snapTimer = null
  }
  snapCardId.value = null
}
const dragGhost = ref<{
  x: number
  y: number
  name: string
  color: string
  /** 'combo' = 拖的是整个组合（携带全体成员 id） */
  kind?: 'app' | 'combo'
  count?: number
} | null>(null)
/** 正在被拖动的组合 id（瓦片淡出，表示它已经「拿在手上」） */
const dragComboId = ref<number | null>(null)
let pointerDragging = false
let dragPointerId: number | null = null
let dragOrigin: { x: number; y: number } | null = null
let pressItem: AppRow | null = null
/** 按下的是组合瓦片时记下它：拖动 / 长按复用同一套手势，只是携带的 id 换成全体成员 */
let pressCombo: ComboRow | null = null
let pressComboMembers: AppRow[] = []
/** 拖拽收尾的 click 要吞掉；长按收尾的 click 由 press.consumeClick() 吞 */
let suppressClick = false

/** 长按手势：复用原版 app-mgr 的时序（450ms / 8px 容差 / 吞尾随 click 与双击） */
const press = useLongPress(
  () => {
    if ((!pressItem && !pressCombo) || drawerOpen.value) return
    // 已在编辑模式时不重置选中集（原版 store.enterEdit 也是幂等的）。
    // 与原版一致：进入编辑态不预选按下的那张，只让整片图标抖动，点选才开始。
    store.enterSelecting()
  },
  { ms: LONG_PRESS_MS, tolerance: LONG_PRESS_TOLERANCE }
)

/** 分类卡片配色调色板（纯色占位，按序取色；白字在明暗主题下都可读） */
const CAT_COLORS = [
  // 取 AppMgr 六套主题主色（靛蓝 / 翡翠 / 海蓝 / 琥珀 / 玫红 / 紫罗兰），
  // 换成淡紫柔光底后，饱和度高的旧色块会显得浮，这组更沉、更贴主题。
  '#4A5BD4', '#1E6B52', '#00639B', '#7D5700',
  '#984061', '#6A4FA8', '#3F5BA8', '#5C6B2E',
]
/** 分类卡片（动态）：全部 + 已建分类 + 未分类 + 收藏 */
const categoryPills = computed(() => [
  // 「全部」不含系统应用：那是 Windows 自带的一堆，混进来会把常用应用冲淡
  { key: '全部', label: '全部', count: store.items.filter((it) => !it.isSystem).length },
  { key: '系统应用', label: '系统应用', count: store.items.filter((it) => it.isSystem).length },
  ...store.groups.map((g) => ({ key: String(g.id), label: g.name, count: catCount(g.id) })),
  { key: '未分类', label: '未分类', count: store.items.filter((it) => !it.groupId).length },
  { key: '收藏', label: '收藏', count: store.favorites.length },
].map((c, i) => ({ ...c, color: CAT_COLORS[i % CAT_COLORS.length] })))

/** 命中检测：分类卡（归类）/ 组合瓦片（收进组合）/ 应用卡（排序） */
function hitTest(x: number, y: number): {
  catKey: string | null
  cardId: number | null
  comboId: number | null
  /** 指针落在目标卡的右半边 → 插入点在该卡之后 */
  cardAfter: boolean
  /** 指针是否还在图标网格里（判断「拖到空白 = 追加到末尾」用） */
  inGrid: boolean
} {
  const el = document.elementFromPoint(x, y) as HTMLElement | null
  const cat = el?.closest('[data-cat-key]') as HTMLElement | null
  const combo = el?.closest('[data-combo-id]') as HTMLElement | null
  const card = el?.closest('[data-app-id]') as HTMLElement | null
  const catKey = cat?.dataset.catKey ?? null
  const cardId = card?.dataset.appId ? Number(card.dataset.appId) : null
  const comboId = combo?.dataset.comboId ? Number(combo.dataset.comboId) : null
  let cardAfter = false
  if (card) {
    const rect = card.getBoundingClientRect()
    cardAfter = x > rect.left + rect.width / 2
  }
  return {
    catKey: catKey === '全部' ? null : catKey,
    cardId,
    comboId,
    cardAfter,
    inGrid: el !== null && el.closest('.grid') !== null,
  }
}

/** 按下即捕获指针：即便光标移出卡片（分类区/另一张卡）也能持续收到 move/up */
function onCardPointerDown(e: PointerEvent, it: AppRow) {
  if (drawerOpen.value || e.button !== 0) return
  // 卡片上的收藏星标等控件自己处理点击：不启动拖拽/长按手势，也不抢指针捕获
  if ((e.target as HTMLElement | null)?.closest?.('button, .star')) return
  suppressClick = false
  press.onPointerDown(e)
  pressItem = it
  pressCombo = null
  pressComboMembers = []
  dragOrigin = { x: e.clientX, y: e.clientY }
  pointerDragging = false
  dragPointerId = e.pointerId
  dragIds.value = []
  try {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
  } catch {
    /* 捕获失败也不影响：move/up 仍会派发到命中的元素 */
  }
}

/** 组合瓦片按下：与卡片同一套手势，只是「携带的 id」换成整组成员（原版 beginGroupDrag） */
function onComboPointerDown(e: PointerEvent, n: { combo: ComboRow; members: AppRow[] }) {
  if (drawerOpen.value || e.button !== 0) return
  suppressClick = false
  press.onPointerDown(e)
  pressItem = null
  pressCombo = n.combo
  pressComboMembers = n.members
  dragOrigin = { x: e.clientX, y: e.clientY }
  pointerDragging = false
  dragPointerId = e.pointerId
  dragIds.value = []
  try {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
  } catch {
    /* noop */
  }
}

/** 移动：越过阈值 → 撤掉长按并进入拖拽；否则长按倒计时继续走 */
function onCardPointerMove(e: PointerEvent) {
  if (dragPointerId !== null && e.pointerId !== dragPointerId) return
  // 单轴超容差时原版长按自己就取消；已触发的长按不会被这里撤销
  press.onPointerMove(e)
  if (pointerDragging) {
    if (dragGhost.value) {
      dragGhost.value = { ...dragGhost.value, x: e.clientX, y: e.clientY }
    }
    const hit = hitTest(e.clientX, e.clientY)
    dropPill.value = hit.catKey
    // 拖到本次没在动的卡上 → 高亮为排序目标（拖一整批时不会落到自己身上）
    const target = hit.cardId !== null && !dragIds.value.includes(hit.cardId) ? hit.cardId : null
    dropCardId.value = target
    dropAfter.value = target !== null && hit.cardAfter
    // 没落在卡片 / 组合 / 分类上，但人还在网格里 → 松手追加到末尾
    dropAppend.value = target === null && hit.comboId === null && hit.catKey === null && hit.inGrid
    // 组合不能并进组合（同原版「组卡不能并进组卡」）：拖组合时不高亮别的组合
    dropComboId.value = pressCombo ? null : hit.comboId
    // 在另一张卡上停住 → 吸附成组（分类卡 / 组合瓦片上不停留，语义不同）
    armSnap(target !== null && !pressCombo && hit.catKey === null && hit.comboId === null ? target : null)
    return
  }
  if (!dragOrigin || (!pressItem && !pressCombo)) return
  const dx = e.clientX - dragOrigin.x
  const dy = e.clientY - dragOrigin.y
  if (dx * dx + dy * dy <= DRAG_THRESHOLD * DRAG_THRESHOLD) return
  // 越过阈值 → 取消长按，进入拖拽（先撤定时器，别让按住不动的编辑模式再冒出来）
  press.cancel()
  pointerDragging = true
  // 单张拖动时顺手退出多选态：整片图标抖着被拖，看起来就像界面卡死了
  if (store.selecting && store.selected.length <= 1) store.exitSelecting()
  clearSnap()
  if (pressCombo) {
    // 拖组合 = 整组一起走：位置由「组内第一项」决定，所以只要按顺序搬成员即可
    dragIds.value = pressComboMembers.map((m) => m.id)
    dragComboId.value = pressCombo.id
    dragGhost.value = {
      x: e.clientX,
      y: e.clientY,
      name: pressCombo.name,
      color: pressCombo.color,
      kind: 'combo',
      count: dragIds.value.length,
    }
  } else if (pressItem) {
    dragIds.value =
      store.selecting && store.selected.length > 1 && store.selected.includes(pressItem.id)
        ? [...store.selected]
        : [pressItem.id]
    const name = pressItem.name
    dragGhost.value = { x: e.clientX, y: e.clientY, name, color: letterColor(name) }
  }
  const hit = hitTest(e.clientX, e.clientY)
  dropPill.value = hit.catKey
  dropComboId.value = pressCombo ? null : hit.comboId
  dropCardId.value = null
  dropAfter.value = false
  dropAppend.value = false
}

/** 松手：优先归类到分类卡；否则若落在另一张卡上则排序；都没有则当普通点击处理 */
function onCardPointerUp(e: PointerEvent) {
  if (dragPointerId !== null && e.pointerId !== dragPointerId) return
  press.cancel() // 保留 fired 标记，尾随 click 由 consumeClick 吞掉
  try {
    (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId)
  } catch {
    /* noop */
  }
  const wasDragging = pointerDragging
  const catKey = dropPill.value
  const comboId = dropComboId.value
  const targetId = dropCardId.value
  const targetAfter = dropAfter.value
  const append = dropAppend.value
  const snapTarget = snapCardId.value
  const ids = dragIds.value
  /** 本次拖的是组合：落到别的组合上不做「并入」（整组塞进另一组没有意义） */
  const fromCombo = pressCombo !== null
  pointerDragging = false
  dragPointerId = null
  dragOrigin = null
  dragIds.value = []
  dropPill.value = null
  dropComboId.value = null
  dropCardId.value = null
  dropAfter.value = false
  dropAppend.value = false
  dragGhost.value = null
  dragComboId.value = null
  clearSnap()
  pressItem = null
  pressCombo = null
  pressComboMembers = []
  if (!wasDragging) return
  suppressClick = true // 吞掉拖拽后紧随的 click
  if (catKey) {
    if (catKey === '收藏') for (const id of ids) void store.setFavorite(id, true)
    else if (catKey === '未分类') void store.groupAssign(ids, null)
    else void store.groupAssign(ids, Number(catKey))
  } else if (comboId !== null && !fromCombo) {
    // 拖到组合瓦片上 = 收进这个组合（已是成员的会被后端忽略）
    void store.comboAssign(ids, comboId).then(() => {
      const c = store.combos.find((x) => x.id === comboId)
      if (c) {
        toasts.value?.pushToast({
          tone: 'success',
          title: '已收进组合',
          subtitle: `${c.name} · ${comboTotal(comboId)} 项`,
        })
      }
    })
  } else if (snapTarget !== null && !fromCombo) {
    // 在目标卡上停住了 → 与它合成一个组合（原版「停住成组」手势）
    const members = [snapTarget, ...ids].filter((v, i, a) => a.indexOf(v) === i)
    const color = COMBO_COLORS[Math.floor(Math.random() * COMBO_COLORS.length)]
    void store.comboCreate(members, color).then((c) => {
      if (!c) {
        toasts.value?.pushToast({
          tone: 'error',
          title: '合并失败',
          subtitle: '至少需要 2 个应用（拖动时停在目标图标上约 0.6 秒）',
        })
        return
      }
      toasts.value?.pushToast({
        tone: 'success',
        title: '已合并成组合',
        subtitle: `${c.name} · ${members.length} 项`,
      })
    })
  } else if (targetId !== null) {
    reorder(ids, targetId, targetAfter)
  } else if (append) {
    appendToEnd(ids)
  }
}

/** 拖到网格空白处松手：整批移到列表末尾（「添加应用」卡之前） */
function appendToEnd(moving: number[]) {
  if (!moving.length) return
  const movingSet = new Set(moving)
  const order = store.items.map((i) => i.id).filter((id) => !movingSet.has(id))
  order.push(...moving)
  void store.setOrder(order)
}

/**
 * 全局兜底：指针捕获失败（setPointerCapture 抛错 / 指针被系统抢走）时，
 * 元素级 pointerup 收不到 → 拖拽状态会一直挂着（浮层不消失、图标一直抖，像卡死）。
 * 元素处理器先执行，这里只在「还在拖」时才收尾。
 */
function onGlobalPointerUp() {
  if (!pointerDragging) return
  pointerDragging = false
  dragPointerId = null
  dragOrigin = null
  dragIds.value = []
  dropPill.value = null
  dropComboId.value = null
  dropCardId.value = null
  dropAfter.value = false
  dropAppend.value = false
  dragGhost.value = null
  dragComboId.value = null
  clearSnap()
  pressItem = null
  pressCombo = null
  pressComboMembers = []
  suppressClick = true
}

/** 把 moving 里的 id 按现有顺序整体插到 target 前（after=true 则插到它后面） */
function reorder(moving: number[], target: number, after = false) {
  if (!moving.length || moving.includes(target)) return
  const movingSet = new Set(moving)
  const order = store.items.map((i) => i.id).filter((id) => !movingSet.has(id))
  const to = order.indexOf(target)
  if (to < 0) return
  order.splice(after ? to + 1 : to, 0, ...moving)
  void store.setOrder(order)
}

/** F-02 右键菜单（应用卡）：启动 / 分类▸ / 定位 / 编辑 / 删除 */
const ctxMenu = ref<{ x: number; y: number; item: AppRow } | null>(null)

function openCtxMenu(e: MouseEvent, it: AppRow) {
  ctxMenu.value = {
    x: Math.min(e.clientX, window.innerWidth - 320),
    y: Math.min(e.clientY, window.innerHeight - 240),
    item: it,
  }
  ctxSub.value = null
}

function closeCtxMenu() {
  ctxMenu.value = null
  ctxSub.value = null
}

function ctxRun(action: 'launch' | 'reveal' | 'edit' | 'remove') {
  const it = ctxMenu.value?.item
  ctxMenu.value = null
  ctxSub.value = null
  if (!it) return
  if (action === 'launch') {
    void launchAndReport(it)
  }
  else if (action === 'reveal') {
    void store
      .reveal(it.id)
      .then((r) => {
        toasts.value?.pushToast({ tone: 'info', title: '已定位', subtitle: r.opened })
      })
      .catch((e) => {
        toasts.value?.pushToast({ tone: 'error', title: '定位失败', subtitle: errText(e) })
      })
  }
  else if (action === 'edit') openEditor(it)
  else confirmDelete.value = it
}

/** 归类到指定分类（右键菜单「分类▸」点击） */
async function ctxAssignTo(groupId: number | null) {
  const it = ctxMenu.value?.item
  ctxMenu.value = null
  ctxSub.value = null
  if (!it) return
  await store.groupAssign([it.id], groupId)
}

// ---------------- A-03 多选（长按 450ms 进入；brief 手感参数） ----------------
/**
 * 抖动是 transform 动画：按下卡片后卡片边缘会微动，松手时 click 的 target
 * 可能落到 .grid 上被当成「点了空白」而误退出编辑模式（原版踩过这个坑）。
 * 判据看按下那一刻落在哪，而不是松手时弹到哪。
 */
let pressInBlank = true
function onGridPointerDown(e: PointerEvent) {
  const t = e.target as HTMLElement | null
  pressInBlank = !t?.closest?.('.card')
}
function onGridClick() {
  if (pressInBlank && store.selecting) store.exitSelecting()
}

function onCardClick(it: AppRow) {
  // 长按收尾的那次 click 属于「进编辑模式」，不能顺手把这张卡又切换一次
  const eaten = press.consumeClick()
  if (suppressClick || eaten) {
    suppressClick = false
    return
  }
  if (store.selecting) {
    store.toggleSelect(it.id)
    return
  }
  // 单选态单击不动作（启动靠双击 / 右键菜单）
  void it
}

/**
 * 文件类条目右下角的小角标：显示大写扩展名。
 * 存在的意义：图标现在是「默认打开它的程序」的图标，两个都用 WPS 打开的
 * .pdf 和 .docx 会长得一样，靠角标区分。可执行/应用本身不需要（它自己就是主体）。
 */
const NO_BADGE_EXT = new Set(['exe', 'app', 'lnk', 'desktop', 'command'])
function extBadge(it: AppRow): string {
  const base = (it.path ?? '').split(/[\\/]/).pop() ?? ''
  const dot = base.lastIndexOf('.')
  if (dot <= 0) return ''
  const ext = base.slice(dot + 1).toLowerCase()
  if (!ext || ext.length > 5 || NO_BADGE_EXT.has(ext)) return ''
  return ext.toUpperCase()
}

/**
 * 双击启动「图标回应」动效（对齐 AppMgr）：图标本体弹跳 + 中心光环，
 * 卡片外壳不动、不抢戏。本地状态触发（不依赖 store.launching），用 ref 精确控制
 * 动画类的挂/撤，连点时先撤再加并强制回流，保证每次都能重播。
 */
const launchFxId = ref<number | null>(null)
let launchFxTimer: ReturnType<typeof setTimeout> | null = null
function playLaunchFx(id: number) {
  launchFxId.value = null
  void nextTick(() => {
    launchFxId.value = id
    if (launchFxTimer) clearTimeout(launchFxTimer)
    // 光环 0.6s 收尾，留余量再撤类，避免动画被中途打断瞬间复位
    launchFxTimer = setTimeout(() => {
      launchFxId.value = null
      launchFxTimer = null
    }, 680)
  })
}

/** 启动 + 失败要能看见：后端现在会把 open 的 stderr 带回来，别静默吞掉 */
async function launchAndReport(it: AppRow) {
  playLaunchFx(it.id)
  try {
    await store.launch(it.id)
  } catch (e) {
    toasts.value?.pushToast({
      tone: 'error',
      title: `打开「${it.name}」失败`,
      subtitle: errText(e),
    })
  }
}

/** 双击启动：长按刚触发时那一下不算双击（同原版 ItemCard 的 hasFired 拦截） */
function onCardDblClick(it: AppRow) {
  if (store.selecting || press.hasFired()) return
  void launchAndReport(it)
}

/** Esc 逐层退出：多选态入栈（brief §7：多选态在右键菜单之后、清空搜索之前） */
watch(
  () => store.selecting,
  (selecting) => {
    if (selecting) {
      escStack.push('multi-select', () => store.exitSelecting())
    } else {
      escStack.pop('multi-select')
    }
  }
)

/** A-02 编辑抽屉入 Esc 栈（brief §7'抽屉'层） */
watch(drawerOpen, (open) => {
  if (open) {
    escStack.push('drawer', () => {
      drawerOpen.value = false
    })
  } else {
    escStack.pop('drawer')
  }
})

/** F-02 右键菜单入 Esc 栈（层级在多选之前） */
watch(
  ctxMenu,
  (menu) => {
    if (menu) {
      escStack.push('context-menu', () => {
        closeCtxMenu()
        return true
      })
    } else {
      escStack.pop('context-menu')
    }
  }
)

/** 批量删除确认（brief §5.2：回显对象与后果） */
const confirmBatchRemove = ref(false)
async function batchRemoveYes() {
  await store.batchRemove()
  confirmBatchRemove.value = false
}

/** 分类下拉：选中即批量归类 */
const assignTarget = ref<string>('')
function onAssignChange() {
  const v = assignTarget.value
  assignTarget.value = ''
  if (!v) return
  void store.batchAssign(Number(v))
}
</script>

<template>
  <div class="app-page">
    <PageHeader
      title="应用"
      :count="`${store.items.length} 个`"
      back-label="工作台"
      @back="onBack"
    >
      <template #actions>
        <button
          class="btn ghost"
          type="button"
          :disabled="store.scanning"
          @click="doScan()"
        >
          {{ store.scanning ? '扫描中…' : '扫描本机' }}
        </button>
        <button
          class="btn ghost"
          type="button"
          @click="newCatName = ''; catMgr = true"
        >
          分类管理
        </button>
        <button class="btn ghost" type="button" @click="openEditor()">添加应用</button>
      </template>
    </PageHeader>

    <div class="app-body">
      <!-- 分类侧边栏：不同纯色圆点 + 分类名；拖图标到条目上直接归类 -->
      <aside class="cat-side" :style="{ width: catSideWidth + 'px' }" aria-label="应用分类">
        <button
          v-for="c in categoryPills"
          :key="c.key"
          class="cat-card"
          :class="{ active: activeCategory === c.key, 'drop-hover': dropPill === c.key }"
          :style="{ '--cat-color': c.color }"
          :data-cat-key="c.key"
          type="button"
          @click="activeCategory = c.key"
        >
          <span class="cat-dot" />
          <span class="cat-card-name">{{ c.label }}</span>
          <span class="cat-card-count">{{ c.count }}</span>
        </button>
        <div class="cat-side-resizer" title="拖动调整分类栏宽度" @pointerdown="startCatSideResize" />
      </aside>

      <div class="app-main">
    <!-- 筛选条 -->
    <FilterBar
      placeholder="搜索应用"
      @search="(v: string) => (query = v)"
    >
      <template #right>
        <button
          class="mini scope-toggle"
          :class="{ on: includeSystem }"
          type="button"
          :title="includeSystem ? '当前包含系统自带应用（点此改为仅用户应用）' : '当前仅用户应用（点此包含系统自带）'"
          @click="toggleIncludeSystem"
        >
          {{ includeSystem ? '含系统应用' : '仅用户应用' }}
        </button>
        <div class="seg">
          <button
            v-for="z in ICON_SIZES"
            :key="z.id"
            class="seg-item"
            :class="{ active: iconSize === z.id }"
            type="button"
            :title="`图标${z.label}（${z.px}px）`"
            @click="setIconSize(z.id)"
          >
            {{ z.label }}
          </button>
        </div>
      </template>
    </FilterBar>

    <!-- ===================== 图标视图 ===================== -->
    <div
      class="grid"
      :data-icon-size="iconSize"
      @pointerdown="onGridPointerDown"
      @click.self="onGridClick"
    >
      <!-- 组合瓦片：彩色圆角方块 + 白色文件夹图形 + 数量角标，和应用图标一眼能分开 -->
      <template v-for="(n, idx) in nodes" :key="n.key">
        <div
          v-if="n.kind === 'combo'"
          class="card combo-card"
          :class="{
            checked: store.selecting && n.members.every((m) => store.selected.includes(m.id)),
            wiggle: store.selecting,
            dragging: dragComboId === n.combo.id,
            'drop-into': dropComboId === n.combo.id,
          }"
          :style="{
            '--combo-color': n.combo.color,
            '--wiggle-delay': store.selecting ? `${-(idx % 6) * 0.06}s` : '0s',
          }"
          :data-combo-id="n.combo.id"
          :title="`${n.combo.name} · 组合 · ${comboTotal(n.combo.id)} 项（可拖动）`"
          @pointerdown="onComboPointerDown($event, n)"
          @pointermove="onCardPointerMove"
          @pointerup="onCardPointerUp"
          @pointercancel="onCardPointerUp"
          @click="onComboClick(n)"
          @dblclick.stop="comboOpen = n.combo.id"
          @contextmenu.prevent="!store.selecting && openComboCtxMenu($event, n.combo)"
        >
          <span class="icon-box combo-box">
            <span class="combo-stack" aria-hidden="true" />
            <span class="combo-face">
              <svg class="combo-folder" viewBox="0 0 24 24" aria-hidden="true">
                <path d="M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z" />
              </svg>
            </span>
            <span class="combo-count">{{ comboTotal(n.combo.id) }}</span>
          </span>
          <span class="card-name">{{ n.combo.name }}</span>
        </div>
        <div
          v-else
          class="card"
          :class="{
            'launch-fx': launchFxId === n.item.id,
            checked: store.selecting && store.selected.includes(n.item.id),
            wiggle: store.selecting,
            'drop-insert-before': dropCardId === n.item.id && !dropAfter && snapCardId !== n.item.id,
            'drop-insert-after': dropCardId === n.item.id && dropAfter && snapCardId !== n.item.id,
            'drop-merge': snapCardId === n.item.id,
            dragging: dragIds.includes(n.item.id),
          }"
          :style="store.selecting ? { '--wiggle-delay': `${-(idx % 6) * 0.06}s` } : null"
          :data-app-id="n.item.id"
          @pointerdown="onCardPointerDown($event, n.item)"
          @pointermove="onCardPointerMove"
          @pointerup="onCardPointerUp"
          @pointercancel="onCardPointerUp"
          @click="onCardClick(n.item)"
          @dblclick="onCardDblClick(n.item)"
          @contextmenu.prevent="!store.selecting && openCtxMenu($event, n.item)"
        >
          <span class="icon-box">
            <img
              v-if="store.icons[n.item.id]"
              class="icon icon-img"
              :src="store.icons[n.item.id]"
              alt=""
              draggable="false"
            />
            <span v-else class="icon" :style="{ background: letterColor(n.item.name) }">{{
              n.item.name.slice(0, 1)
            }}</span>
            <span v-if="extBadge(n.item)" class="ext-badge">{{ extBadge(n.item) }}</span>
          </span>
          <span class="card-name">{{ n.item.name }}</span>
          <span
            v-if="store.selecting && store.selected.includes(n.item.id)"
            class="check-badge"
            aria-hidden="true"
          >
            <svg viewBox="0 0 16 16"><path d="M3.5 8.2 6.6 11.3 12.5 5" /></svg>
          </span>
          <button
            v-if="!store.selecting"
            class="star"
            :class="{ on: n.item.favorite }"
            type="button"
            title="收藏"
            @pointerdown.stop
            @click.stop="store.setFavorite(n.item.id, !n.item.favorite)"
          >
            ★
          </button>
        </div>
      </template>
      <div class="card add" :class="{ 'drop-insert-before': dropAppend }" @click="openEditor()">
        <span class="plus">＋</span>
        <span class="card-name muted">添加应用</span>
      </div>
      <!-- F-04 加载骨架：首载且空时占位 -->
      <div v-if="store.loading && store.items.length === 0" class="skeletons">
        <div v-for="i in 8" :key="i" class="sk-card">
          <Skeleton width="44px" height="44px" radius="12px" />
          <Skeleton width="70%" height="12px" />
          <Skeleton width="45%" height="10px" />
        </div>
      </div>
      <div v-if="filtered.length === 0 && !store.loading" class="empty">
        <!-- O-01 首启引导：空库时引导扫描本机 -->
        <div class="onboard">
          <div class="ob-title">还没有应用</div>
          <div class="ob-sub">扫描本机自动收集开始菜单 / 桌面的应用，或手动添加。</div>
          <div class="ob-actions">
            <button class="btn primary" type="button" :disabled="store.scanning" @click="doScan()">
              {{ store.scanning ? '扫描中…' : '扫描本机' }}
            </button>
            <button class="btn ghost" type="button" @click="openEditor()">手动添加</button>
          </div>
        </div>
      </div>
    </div>
      </div>
    </div>

    <!-- A-03 底部操作条（brief：高 56，跟随内容区宽度，不写死偏移） -->
    <div v-if="store.selecting" class="app-batch-bar">
      <button class="mini" type="button" @click="store.selectAll(filtered.map(x => x.id))">
        {{ store.selected.length === filtered.length ? '取消全选' : '全选' }}
      </button>
      <span class="batch-count">已选 {{ store.selected.length }} 项</span>
      <!-- 组合：把选中项收成一个文件夹瓦片（少于 2 项没有意义，禁用） -->
      <button
        class="mini"
        type="button"
        :disabled="store.selected.length < 2"
        :title="store.selected.length < 2 ? '至少选择 2 个应用才能组合' : '把选中的应用收成一个组合'"
        @click="createComboFromSelection"
      >
        组合
      </button>
      <select class="assign" :value="assignTarget" @change="onAssignChange" :disabled="store.selected.length === 0">
        <option value="">归类…</option>
        <option v-for="g in store.groups" :key="g.id" :value="String(g.id)">{{ g.name }}</option>
      </select>
      <button
        class="mini"
        type="button"
        :disabled="store.selected.length === 0"
        @click="store.batchAssign(null)"
      >
        移出分类
      </button>
      <button
        class="mini"
        type="button"
        :disabled="store.selected.length === 0"
        @click="store.batchFavorite()"
      >
        收藏
      </button>
      <span class="spacer3" />
      <button
        class="mini danger"
        type="button"
        :disabled="store.selected.length === 0"
        @click="confirmBatchRemove = true"
      >
        删除
      </button>
      <button class="mini" type="button" @click="store.exitSelecting()">退出多选</button>
    </div>

    <!-- A-02 编辑抽屉 -->
    <Teleport to="body">
      <div v-if="drawerOpen" class="scrim" @click.self="drawerOpen = false">
        <aside class="drawer">
          <div class="drawer-head">
            <h2>{{ form.id ? '编辑应用' : '添加应用' }}</h2>
            <span class="spacer" />
            <CloseButton @close="drawerOpen = false" />
          </div>
          <label class="field">
            <span>名称</span>
            <input v-model="form.name" type="text" placeholder="Visual Studio Code" />
          </label>
          <label class="field">
            <span>路径</span>
            <div class="path-row">
              <input v-model="form.path" type="text" class="mono" placeholder="选择或填写程序路径（.exe / .lnk / .app）" />
              <button class="mini" type="button" @click="pickAppPath">选择…</button>
            </div>
          </label>
          <label class="field">
            <span>启动参数</span>
            <input v-model="form.args" type="text" class="mono" placeholder="--new-window" />
          </label>
          <label class="field">
            <span>工作目录</span>
            <input v-model="form.workdir" type="text" class="mono" placeholder="~/Projects" />
          </label>
          <label class="field">
            <span>分类</span>
            <select v-model="form.groupId">
              <option :value="undefined">未分类</option>
              <option v-for="g in store.groups" :key="g.id" :value="g.id">{{ g.name }}</option>
            </select>
          </label>
          <label class="fav-row">
            <input v-model="form.favorite" type="checkbox" /> 收藏（进首页快速启动区）
          </label>
          <div class="spacer" />
          <div class="drawer-foot">
            <button
              v-if="form.id"
              class="btn danger"
              type="button"
              @click="drawerOpen = false; confirmDelete = store.items.find(x => x.id === form.id) ?? null"
            >
              删除
            </button>
            <span class="spacer" />
            <button class="btn ghost" type="button" @click="drawerOpen = false">取消</button>
            <button class="btn primary" type="button" @click="saveDrawer">保存</button>
          </div>
        </aside>
      </div>
    </Teleport>

    <ConfirmDialog
      :open="confirmDelete !== null"
      :title="`删除「${confirmDelete?.name ?? ''}」？`"
      :description="`将从应用库移除「${confirmDelete?.name ?? ''}」（${confirmDelete?.path ?? ''}）。只移除记录，不删除磁盘上的文件。`"
      confirm-text="删除"
      danger
      @confirm="confirmDeleteYes"
      @cancel="confirmDelete = null"
    />

    <ConfirmDialog
      :open="confirmBatchRemove"
      :title="`删除 ${store.selected.length} 项？`"
      :description="`将从应用库移除选中的 ${store.selected.length} 项记录。只移除记录，不删除磁盘上的文件。`"
      :detail="store.selected
        .map((id) => store.items.find((x) => x.id === id))
        .filter((x): x is AppRow => !!x)
        .slice(0, 5)
        .map((x) => x.name)"
      confirm-text="删除"
      danger
      @confirm="batchRemoveYes"
      @cancel="confirmBatchRemove = false"
    />

    <!-- 组合右键菜单：打开 / 解散（重命名与换色在弹窗里做，入口不重复） -->
    <Teleport to="body">
      <div
        v-if="comboCtx"
        class="ctx-scrim"
        @click="comboCtx = null"
        @contextmenu.prevent="comboCtx = null"
      >
        <div class="ctx-menu" :style="{ left: `${comboCtx.x}px`, top: `${comboCtx.y}px` }">
          <button class="ctx-item" type="button" @click="comboCtxRun('open')">打开组合</button>
          <button class="ctx-item danger" type="button" @click="comboCtxRun('dissolve')">解散组合…</button>
        </div>
      </div>
    </Teleport>

    <!-- 组合弹窗：点文件夹瓦片浮起的小窗（改名 / 换色 / 移出成员 / 解散） -->
    <Teleport to="body">
      <div v-if="comboView" class="scrim" @click.self="comboOpen = null">
        <div class="combo-dialog" :style="{ '--combo-color': comboView.combo.color }">
          <div class="combo-head">
            <span class="combo-badge" aria-hidden="true">
              <svg viewBox="0 0 24 24">
                <path d="M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z" />
              </svg>
            </span>
            <input
              v-model="comboNameDraft"
              class="combo-name"
              type="text"
              maxlength="24"
              title="改名后回车"
              @keydown.enter.prevent="renameCombo(comboNameDraft)"
              @blur="renameCombo(comboNameDraft)"
            />
            <span class="combo-meta">{{ comboView.members.length }} 项</span>
            <CloseButton @close="comboOpen = null" />
          </div>

          <div class="combo-colors">
            <span class="combo-colors-label">颜色</span>
            <button
              v-for="c in COMBO_COLORS"
              :key="c"
              class="combo-dot"
              :class="{ on: comboView.combo.color === c }"
              :style="{ background: c }"
              type="button"
              :title="c"
              @click="setComboColor(c)"
            />
          </div>

          <!-- 成员用「图标模式」呈现，与网格里保持一致（不是列表） -->
          <div class="combo-grid" :class="{ dragging: !!comboDrag }">
            <div
              v-for="(m, i) in comboView.members"
              :key="m.id"
              class="combo-tile"
              :class="{
                'drag-source': comboDrag?.id === m.id,
                'drop-before': !!comboDrag && comboDrag.over === i,
                'drop-after':
                  !!comboDrag &&
                  comboDrag.over === comboView.members.length &&
                  i === comboView.members.length - 1,
                'launch-fx': launchFxId === m.id,
              }"
              :title="`${m.name}（双击启动，按住拖动可排序）`"
              @pointerdown="onTileDown($event, m)"
              @pointermove="onTileMove"
              @pointerup="onTileUp"
              @pointercancel="onTileUp"
              @dblclick="launchFromCombo(m)"
            >
              <span class="combo-tile-icon">
                <img
                  v-if="store.icons[m.id]"
                  class="combo-tile-img"
                  :src="store.icons[m.id]"
                  alt=""
                  draggable="false"
                />
                <span v-else class="combo-tile-letter" :style="{ background: letterColor(m.name) }">{{
                  m.name.slice(0, 1)
                }}</span>
                <span v-if="extBadge(m)" class="ext-badge small">{{ extBadge(m) }}</span>
              </span>
              <span class="combo-tile-name">{{ m.name }}</span>
              <button
                class="combo-tile-x"
                type="button"
                title="移出组合"
                aria-label="移出组合"
                @pointerdown.stop
                @click.stop="removeFromCombo(m.id)"
              >
                ×
              </button>
            </div>
          </div>

          <div class="combo-foot">
            <span class="combo-hint">双击启动 · 按住拖动排序 · 悬停 × 移出组合</span>
            <span class="spacer" />
            <button class="mini danger" type="button" @click="dissolveCombo">解散组合</button>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- 删除分类确认：成员应用回到未分类 -->
    <ConfirmDialog
      :open="confirmCat !== null"
      :title="`删除分类「${confirmCat?.name ?? ''}」？`"
      :description="`分类内的应用不会被删除，它们将回到「未分类」。`"
      confirm-text="删除分类"
      danger
      @confirm="confirmCatYes"
      @cancel="confirmCat = null"
    />

    <!-- 分类管理弹窗：新增 + 删除集中一处 -->
    <Teleport to="body">
      <div v-if="catMgr" class="scrim" @click.self="catMgr = false">
        <div class="cat-dialog">
          <div class="insp-head">
            <h2>分类管理</h2>
            <span class="spacer" />
            <CloseButton @close="catMgr = false" />
          </div>

          <!-- 新建行 -->
          <div class="cat-new">
            <input
              v-model="newCatName"
              class="cat-input"
              type="text"
              placeholder="新分类名称"
              @keydown.enter="createCategory"
            />
            <button class="btn primary" type="button" :disabled="!newCatName.trim()" @click="createCategory">
              添加
            </button>
          </div>

          <!-- 分类列表：名称 + 成员数 + ✕ -->
          <div class="cat-list">
            <div v-for="g in store.groups" :key="g.id" class="cat-mgr-row">
              <template v-if="renamingCat && renamingCat.id === g.id">
                <input
                  v-model="renamingCat.to"
                  class="mgr-input"
                  type="text"
                  @keydown.enter="doRenameCategory"
                />
                <button class="mini" type="button" @click="doRenameCategory">保存</button>
                <button class="mini" type="button" @click="renamingCat = null">取消</button>
              </template>
              <template v-else>
                <span class="cat-mgr-name">{{ g.name }}</span>
                <span class="cat-mgr-count">{{ catCount(g.id) }} 个应用</span>
                <button
                  class="mini"
                  type="button"
                  title="重命名分类"
                  @click="renamingCat = { id: g.id, from: g.name, to: g.name }"
                >
                  改名
                </button>
                <button
                  class="cat-del"
                  type="button"
                  title="删除分类"
                  @click="confirmCat = { id: g.id, name: g.name }"
                >
                  ✕
                </button>
              </template>
            </div>
            <div v-if="store.groups.length === 0" class="cat-empty">还没有分类，在上方输入名称添加。</div>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- F-02 右键菜单（边界收拢避免溢出屏幕） -->
    <Teleport to="body">
      <div v-if="ctxMenu" class="ctx-scrim" @click="closeCtxMenu" @contextmenu.prevent="closeCtxMenu">
        <div class="ctx-menu" :style="{ left: `${ctxMenu.x}px`, top: `${ctxMenu.y}px` }">
          <button class="ctx-item" type="button" @click="ctxRun('launch')">启动</button>
          <!-- 分类：级联二级面板（右侧弹出，brief F-02 多级菜单形态） -->
          <div class="ctx-row">
            <button
              class="ctx-item has-sub"
              :class="{ open: ctxSub === 'category' }"
              type="button"
              @click.stop="ctxSub = ctxSub === 'category' ? null : 'category'"
            >
              分类<span class="sub-arrow">▸</span>
            </button>
            <div v-if="ctxSub === 'category'" class="ctx-submenu">
              <button
                v-for="g in store.groups"
                :key="g.id"
                class="ctx-item"
                :class="{ on: ctxMenu.item.groupId === g.id }"
                type="button"
                @click.stop="ctxAssignTo(g.id)"
              >
                {{ g.name }}
              </button>
              <button
                v-if="ctxMenu.item.groupId !== null"
                class="ctx-item muted"
                type="button"
                @click.stop="ctxAssignTo(null)"
              >
                移出分类
              </button>
              <div v-if="store.groups.length === 0" class="ctx-empty">还没有分类，页面头「新建分类」创建。</div>
            </div>
          </div>
          <button class="ctx-item" type="button" @click="ctxRun('reveal')">
            {{ isMac ? '在访达中显示' : '在资源管理器中显示' }}
          </button>
          <button class="ctx-item" type="button" @click="ctxRun('edit')">编辑…</button>
          <button class="ctx-item danger" type="button" @click="ctxRun('remove')">删除…</button>
        </div>
      </div>
    </Teleport>

    <!-- F-05 拖入导入：四边跑马灯 + 底部胶囊（不加遮罩，不阻拦事件） -->
    <Teleport to="body">
      <div v-if="dropActive" class="dropzone">
        <span class="marquee top" />
        <span class="marquee bottom" />
        <span class="marquee left" />
        <span class="marquee right" />
        <div class="drop-pill">
          <span class="drop-plus">＋</span>
          <span>松开即可添加</span>
          <b>{{ dropCount }} 项</b>
        </div>
      </div>
    </Teleport>

    <!-- 底部统一栈：导入进度 + 完成 Toast（brief §5.3：进度与 Toast 同栈） -->
    <Teleport to="body">
      <ToastStack ref="toasts" />
    </Teleport>

    <!-- 拖拽归类浮层：跟随光标显示被拖应用（pointer-events:none 不挡命中检测） -->
    <Teleport to="body">
      <div
        v-if="dragGhost"
        class="drag-ghost"
        :style="{ left: dragGhost.x + 'px', top: dragGhost.y + 'px' }"
      >
        <span class="dg-icon" :style="{ background: dragGhost.color }">
          <svg v-if="dragGhost.kind === 'combo'" class="dg-folder" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z" />
          </svg>
          <template v-else>{{ dragGhost.name.slice(0, 1) }}</template>
        </span>
        <span class="dg-name">{{ dragGhost.name }}</span>
        <span class="dg-hint">
          {{ dragGhost.kind === 'combo' ? `${dragGhost.count} 项 · 拖动整组` : '停住可合并 · 拖到分类归类' }}
        </span>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
.app-page {
  display: flex;
  flex-direction: column;
  gap: 16px;
  height: 100%;
}

/* 视图切换（分段控件：白色胶囊抬升表单语义，brief G-01 规则） */
.sort {
  height: 26px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  outline: none;
}

/* 图标网格 */
.grid {
  /* A1 图标三档 —— 全部取 Windows 与 ICO 共同存在的原生尺寸，
     任何一档都不会出现「把源图放大 1.x 倍」这种二次采样：
       24 = 任务栏图标 / ICO 常见档   ← 小
       32 = 平铺、开始菜单磁贴（默认） ← 中
       48 = 中图标 / 桌面默认          ← 大
     所有派生量必须挂在同一个元素上（AppMgr 的教训，写 :root 会取不到覆盖值）。 */
  --icon-size: 32px;
  --card-row: calc(var(--icon-size) + 64px);
  --card-col: calc(var(--icon-size) + 64px);
  display: grid;
  /* 等宽图标格：minmax(0,1fr) 压掉 auto 下限，长应用名不再把某列撑宽 */
  grid-template-columns: repeat(auto-fill, minmax(var(--card-col), 1fr));
  grid-auto-rows: var(--card-row);
  gap: 8px;
  overflow-x: hidden;
  overflow-y: auto;
  align-content: start;
  flex: 1;
}
.grid[data-icon-size='sm'] {
  --icon-size: 24px;
}
.grid[data-icon-size='lg'] {
  --icon-size: 48px;
}
/* Windows 效果：无卡片底，只有图标 + 名称；悬浮出现淡圆角高亮 */
.card {
  position: relative;
  min-width: 0;
  height: var(--card-row);
  border: 1px solid transparent;
  border-radius: var(--ck-radius-m);
  background: transparent;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 10px 8px;
  cursor: default;
  /* 选中描边预留透明 outline：不占位、不引起卡片尺寸跳动（对齐 AppMgr .card） */
  outline: 2px solid transparent;
  outline-offset: -2px;
  transition: transform 0.14s var(--ck-ease), background 0.15s var(--ck-ease),
    box-shadow 0.2s var(--ck-ease), outline-color 0.15s var(--ck-ease);
}
.card:hover {
  background: var(--ck-line);
  transform: translateY(-2px);
}
.card:active {
  transform: translateY(-1px) scale(0.98);
}
.card.selected,
.card.checked {
  background: var(--ck-accent-soft);
}
/* 双击启动回应：图标本体弹跳 + 中心光环，卡片外壳不动（对齐 AppMgr icon-pop / icon-ring）
 *
 * macOS 的 WKWebView 和 Windows 的 WebView2 在合成上的默认行为不一样：
 * 缩放 + 旋转的 <img> 如果不提升成合成层，WebKit 会逐帧重新栅格化这张位图
 * （Windows 那边多数情况会自动提升，所以只有 mac 看着顿）。
 * will-change 只挂在动画期间（680ms 后类被撤掉），不会给几百张卡片留下常驻图层。
 */
.card.launch-fx .icon-box,
.card.launch-fx .icon-box > .icon {
  will-change: transform;
}
.card.launch-fx .icon-box::after {
  will-change: transform, opacity;
  animation: ck-ring 0.6s ease-out forwards;
}
.card.launch-fx .icon-box > .icon {
  transform-origin: center center;
  backface-visibility: hidden;
  animation: ck-pop 0.42s cubic-bezier(0.22, 1, 0.36, 1) both;
}
/* 双击 = 两下 pointer 按下，`:active` 会把卡片压两次（0.98 → 1 → 0.98 → 1），
   和图标弹跳叠起来就是"先抖一下再弹"。动画期间沿用 hover 的位移，不再缩。 */
.card.launch-fx:active {
  transform: translateY(-2px);
}
@media (prefers-reduced-motion: reduce) {
  .card.launch-fx .icon-box > .icon {
    animation: ck-fade 0.3s ease-out forwards;
  }
}
.icon-box {
  position: relative;
  display: inline-flex;
  width: var(--icon-size);
  height: var(--icon-size);
  overflow: visible;
  flex: none;
  transition: transform 0.16s var(--ck-ease-emph);
}
.card:hover .icon-box {
  transform: scale(1.06);
}
/* 光环：默认隐藏，launch-fx 期间由 ck-ring 接管显隐与扩散 */
.icon-box::after {
  content: '';
  position: absolute;
  left: 50%;
  top: 50%;
  width: var(--icon-size);
  height: var(--icon-size);
  border: 2px solid var(--ck-accent);
  border-radius: 50%;
  transform: translate(-50%, -50%) scale(0.85);
  opacity: 0;
  pointer-events: none;
}
.icon {
  width: var(--icon-size);
  height: var(--icon-size);
  font-size: calc(var(--icon-size) * 0.42);
  border-radius: calc(var(--icon-size) * 0.27);
  display: grid;
  place-items: center;
  color: #fff;
  font-weight: 500;
  flex: none;
}
/* 首字母色块保持圆角（无 PE 图标时的兜底） */
.icon-img {
  border-radius: 0;
}
.icon-img {
  object-fit: contain;
  background: transparent;
}
.card-name {
  font-size: 12px;
  line-height: 17px;
  text-align: center;
  color: var(--ck-on-surface);
  max-width: 100%;
  padding: 0 2px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.card-name.muted {
  color: var(--ck-on-surface-3);
}
.card-sub {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}

/* ===== 组合瓦片（文件夹）：与应用图标一眼分开 ===== */
.combo-card {
  cursor: pointer;
}
.combo-box {
  /* 与普通图标同尺寸，网格节奏不变 */
  border-radius: calc(var(--icon-size) * 0.27);
}
/* 后面那一层「纸」：暗示这里是一叠东西，而不是单个应用 */
.combo-stack {
  position: absolute;
  inset: 0;
  border-radius: inherit;
  background: color-mix(in srgb, var(--combo-color) 46%, var(--ck-panel));
  transform: translate(10%, 10%) scale(0.9);
  opacity: 0.72;
}
.combo-face {
  position: absolute;
  inset: 0;
  border-radius: inherit;
  display: grid;
  place-items: center;
  color: #fff;
  background: linear-gradient(
    160deg,
    color-mix(in srgb, var(--combo-color) 78%, #fff) 0%,
    var(--combo-color) 64%
  );
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.34), 0 2px 6px rgba(20, 24, 60, 0.22);
  transition: filter 0.15s var(--ck-ease);
}
.combo-folder {
  width: 52%;
  height: 52%;
  fill: currentColor;
  filter: drop-shadow(0 1px 1px rgba(0, 0, 0, 0.2));
}
/* 数量角标：底色跟面板走、字跟正文走 —— 亮暗主题下都压得住彩色方块 */
.combo-count {
  position: absolute;
  top: -5px;
  right: -7px;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  border: 1px solid var(--ck-line-strong);
  font-size: 10px;
  font-weight: 600;
  line-height: 16px;
  text-align: center;
  font-variant-numeric: tabular-nums;
  box-shadow: var(--ck-shadow-e1);
}
.combo-card:hover .combo-face {
  filter: brightness(1.05);
}
.combo-card.drop-into .combo-face {
  outline: 2px dashed #fff;
  outline-offset: -4px;
}
/* 拖动中的淡出统一由 .card.dragging 处理（组合瓦片也是 .card） */

/* ===== 组合弹窗 ===== */
.combo-dialog {
  width: 460px;
  max-height: min(72vh, 560px);
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 18px 20px 16px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.combo-head {
  display: flex;
  align-items: center;
  gap: 10px;
}
.combo-badge {
  width: 34px;
  height: 34px;
  flex: none;
  border-radius: 10px;
  display: grid;
  place-items: center;
  color: #fff;
  background: linear-gradient(
    160deg,
    color-mix(in srgb, var(--combo-color) 78%, #fff) 0%,
    var(--combo-color) 64%
  );
  box-shadow: var(--ck-shadow-e1);
}
.combo-badge svg {
  width: 18px;
  height: 18px;
  fill: currentColor;
}
.combo-name {
  flex: 1;
  min-width: 0;
  height: 32px;
  border: 1px solid transparent;
  border-radius: var(--ck-radius-m);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 15px;
  font-weight: 600;
  font-family: var(--ck-font);
  padding: 0 8px;
  outline: none;
}
.combo-name:hover {
  border-color: var(--ck-line);
}
.combo-name:focus {
  border-color: var(--ck-accent);
  background: var(--ck-panel-sunken);
}
.combo-meta {
  flex: none;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.combo-colors {
  display: flex;
  align-items: center;
  gap: 8px;
}
.combo-colors-label {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.combo-dot {
  width: 16px;
  height: 16px;
  padding: 0;
  border: 2px solid transparent;
  border-radius: 50%;
  background-clip: padding-box;
  cursor: pointer;
  outline: none;
}
.combo-dot.on {
  border-color: var(--ck-on-surface);
}
.combo-dot:focus-visible {
  box-shadow: var(--ck-focus-ring);
}
/* 成员图标网格：与外部图标视图同一套语言（图标 + 名称），不是列表 */
.combo-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(92px, 1fr));
  gap: 4px;
  min-height: 0;
  max-height: min(46vh, 320px);
  overflow: auto;
  padding: 2px;
}
.combo-tile {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  min-width: 0;
  padding: 10px 6px;
  border-radius: var(--ck-radius-m);
  cursor: default;
}
.combo-grid.dragging {
  user-select: none;
}
.combo-tile.drag-source {
  opacity: 0.4;
}
/* 插入位置：竖线贴在目标瓦片左侧；拖到末尾时贴最后一个瓦片右侧 */
.combo-tile.drop-before::before,
.combo-tile.drop-after::after {
  content: '';
  position: absolute;
  top: 8px;
  bottom: 8px;
  width: 2px;
  border-radius: 2px;
  background: var(--ck-accent);
}
.combo-tile.drop-before::before {
  left: -4px;
}
.combo-tile.drop-after::after {
  right: -4px;
}
/* 文件类条目的扩展名角标：贴在图标右下角，小到不抢戏但一眼能分辨 */
.ext-badge {
  position: absolute;
  /* 往图标外挪，尽量不压住图形本身（32px 档也要留出可辨认的主体） */
  right: -5px;
  bottom: -5px;
  padding: 0 2.5px;
  height: 12px;
  line-height: 11px;
  border-radius: 3px;
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  font-size: 7px;
  font-weight: 600;
  font-family: var(--ck-mono);
  letter-spacing: 0.01em;
  pointer-events: none;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.14);
}
.ext-badge.small {
  right: -4px;
  bottom: -4px;
  height: 11px;
  line-height: 10px;
  font-size: 6.5px;
}
.combo-tile:hover {
  background: var(--ck-panel-sunken);
}
.combo-tile-icon {
  position: relative;
  display: inline-flex;
  width: 44px;
  height: 44px;
  flex: none;
}
/* 组合瓦片里双击启动的回应（与网格卡片同一套 ck-pop / ck-ring）。
   之前 launchFromCombo 也调了 playLaunchFx，但模板只有网格卡片读 launchFxId，
   组合里双击什么都没发生 —— 换成组合瓦片自己认这个状态。 */
.combo-tile.launch-fx .combo-tile-icon {
  position: relative;
  will-change: transform;
}
.combo-tile.launch-fx .combo-tile-icon::after {
  content: '';
  position: absolute;
  left: 50%;
  top: 50%;
  width: 44px;
  height: 44px;
  border: 2px solid var(--ck-accent);
  border-radius: 50%;
  transform: translate(-50%, -50%) scale(0.85);
  opacity: 0;
  pointer-events: none;
  will-change: transform, opacity;
  animation: ck-ring 0.6s ease-out forwards;
}
.combo-tile.launch-fx .combo-tile-img,
.combo-tile.launch-fx .combo-tile-letter {
  transform-origin: center center;
  backface-visibility: hidden;
  animation: ck-pop 0.42s cubic-bezier(0.22, 1, 0.36, 1) both;
}
.combo-tile-img {
  width: 44px;
  height: 44px;
  object-fit: contain;
  background: transparent;
}
.combo-tile-letter {
  width: 44px;
  height: 44px;
  border-radius: 12px;
  display: grid;
  place-items: center;
  color: #fff;
  font-size: 18px;
  font-weight: 500;
}
.combo-tile-name {
  max-width: 100%;
  font-size: 12px;
  line-height: 16px;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
/* 移出组合：悬停出现在瓦片右上角（不常驻，避免一堆 × 抢视线） */
.combo-tile-x {
  position: absolute;
  top: 2px;
  right: 2px;
  width: 18px;
  height: 18px;
  padding: 0;
  display: grid;
  place-items: center;
  border: none;
  border-radius: 50%;
  background: var(--ck-line);
  color: var(--ck-on-surface-2);
  font-size: 13px;
  line-height: 1;
  cursor: pointer;
  opacity: 0;
  transition: opacity 0.12s var(--ck-ease), background 0.12s var(--ck-ease);
}
.combo-tile:hover .combo-tile-x,
.combo-tile-x:focus-visible {
  opacity: 1;
}
.combo-tile-x:hover {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.combo-foot {
  display: flex;
  align-items: center;
  gap: 8px;
}
.combo-hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.star {
  position: absolute;
  top: 4px;
  right: 4px;
  opacity: 0;
  transform: scale(0.8);
  transition: opacity var(--ck-dur) var(--ck-ease), transform 0.18s var(--ck-ease-emph), color var(--ck-dur) var(--ck-ease);
  width: 20px;
  height: 20px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 12px;
  cursor: pointer;
  opacity: 0;
}
.card:hover .star,
.star.on {
  opacity: 1;
  transform: scale(1);
}
.star:hover {
  transform: scale(1.15);
}
.star.on {
  color: #de8b2e;
}
.mini.danger {
  color: var(--ck-danger);
}
.card.add {
  border: 1px dashed var(--ck-line-strong);
  border-radius: var(--ck-radius-m);
}
.card.add:hover {
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
/* 拖拽视觉 */
.gcard.drop-hover {
  outline: 2px dashed var(--ck-accent);
  outline-offset: 2px;
  color: var(--ck-accent);
}
/* A-03 多选：编辑态抖动 + 选中态（对齐 AppMgr ql-wiggle / .card.selected） */
/* 用 rotate 而非平移：CSS 动画的 transform 会盖住 :hover 抬升，编辑态就只抖不抬 */
@keyframes ck-wiggle {
  0%, 100% { transform: rotate(-1.6deg); }
  50% { transform: rotate(1.6deg); }
}
.card.wiggle {
  /* 负相位错开：避免所有卡同步抖像一整块在动（原版 -(idx % 6) * 0.06s） */
  animation: ck-wiggle 0.34s ease-in-out infinite;
  animation-delay: var(--wiggle-delay, 0s);
  transform-origin: 50% 42%;
  will-change: transform;
}
/* 选中：不要实线描边（描边像调试框），用底色 + 右上角勾选角标表达 */
.card.checked {
  background: var(--ck-accent-soft);
}
.check-badge {
  position: absolute;
  top: 5px;
  right: 5px;
  width: 15px;
  height: 15px;
  display: grid;
  place-items: center;
  border-radius: 999px;
  background: var(--ck-accent);
  color: var(--ck-accent-contrast);
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.22);
}
.check-badge svg {
  width: 9px;
  height: 9px;
  fill: none;
  stroke: currentColor;
  stroke-width: 2.4;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.card.checked .card-name {
  color: var(--ck-on-surface);
}
/* 与原版一致：减少动效偏好下不抖，选中态仍靠描边/底色表达 */
@media (prefers-reduced-motion: reduce) {
  .card.wiggle {
    animation: none;
  }
}
/* 操作条（高 56，跟随内容区宽度） */
.app-batch-bar {
  position: sticky;
  bottom: 0;
  display: flex;
  align-items: center;
  gap: 10px;
  height: 56px;
  flex: none;
  padding: 0 14px;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e2);
  z-index: 5;
}
.batch-count {
  font-size: 12px;
  font-weight: 500;
  color: var(--ck-on-surface);
}
.assign {
  height: 28px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  outline: none;
}
.spacer3 {
  flex: 1;
}
/* F-02 右键菜单 */
.ctx-scrim {
  position: fixed;
  inset: 0;
  z-index: 90;
}
.ctx-menu {
  animation: ck-rise 0.16s var(--ck-ease-emph) both;
  transform-origin: top left;
  position: fixed;
  min-width: 160px;
  padding: 4px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
}
.ctx-item {
  height: 30px;
  padding: 0 12px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12px;
  text-align: left;
  cursor: pointer;
  font-family: var(--ck-font);
}
.ctx-item:hover {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.ctx-item.has-sub {
  display: flex;
  justify-content: space-between;
  align-items: center;
  min-width: 150px;
}
.ctx-item.has-sub.open {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.sub-arrow {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.ctx-row {
  position: relative;
}
/* 级联二级面板：父项右侧弹出（brief F-02 多级菜单） */
.ctx-submenu {
  position: absolute;
  left: calc(100% + 4px);
  top: -4px;
  min-width: 140px;
  padding: 4px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
  z-index: 1;
}
.cat-del {
  width: 20px;
  height: 24px;
  flex: none;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: var(--ck-icon-s);
  cursor: pointer;
}
.cat-del:hover {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.ctx-empty {
  padding: 8px 10px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}
.ctx-item.on {
  color: var(--ck-accent);
}
.ctx-item.muted {
  color: var(--ck-on-surface-3);
}
.seg {
  display: flex;
  gap: 2px;
  padding: 2px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  flex: none;
}
.seg-item {
  height: 24px;
  padding: 0 10px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 11px;
  cursor: pointer;
}
.seg-item.active {
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  box-shadow: var(--ck-shadow-e1);
}
.scope-toggle.on {
  color: var(--ck-accent);
  border-color: var(--ck-accent);
}
.path-row {
  display: flex;
  gap: 8px;
}
.path-row input {
  flex: 1;
  min-width: 0;
}
/* 弹窗头部：标题 + 右侧 ×。历史上这里没有 flex 规则，标题与「关闭」会各占一行、按钮掉到左边 */
.insp-head {
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 28px;
}
.insp-head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 500;
}
.cat-dialog {
  width: 360px;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 20px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.cat-input {
  height: 34px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  padding: 0 12px;
  font-size: 13px;
  outline: none;
}
.cat-new {
  display: flex;
  gap: 8px;
}
.cat-new .cat-input {
  flex: 1;
}
.cat-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  max-height: 260px;
  overflow: auto;
}
.cat-mgr-row {
  display: flex;
  align-items: center;
  gap: 10px;
  height: 36px;
  padding: 0 10px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
}
.cat-mgr-name {
  flex: 1;
  min-width: 0;
  font-size: 12px;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mgr-input {
  flex: 1;
  min-width: 0;
  height: 26px;
  border: 1px solid var(--ck-line-strong);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  padding: 0 8px;
  font-size: 12px;
  font-family: var(--ck-font);
  outline: none;
}
.cat-mgr-count {
  font-size: 11px;
  color: var(--ck-on-surface-3);
  flex: none;
}
.cat-empty {
  padding: 16px 0;
  text-align: center;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.spacer {
  flex: 1;
}
.cat-hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.ctx-item.danger {
  color: var(--ck-danger);
}
/* F-05 跑马灯 + 胶囊（不遮罩、不拦截事件） */
.dropzone {
  position: fixed;
  inset: 0;
  z-index: 300;
  pointer-events: none;
}
.marquee {
  position: fixed;
  background: var(--ck-accent);
}
.marquee.top {
  top: 0;
  left: 0;
  right: 0;
  height: 3px;
}
.marquee.bottom {
  bottom: 0;
  left: 0;
  right: 0;
  height: 3px;
}
.marquee.left {
  left: 0;
  top: 0;
  bottom: 0;
  width: 3px;
}
.marquee.right {
  right: 0;
  top: 0;
  bottom: 0;
  width: 3px;
}
.drop-pill {
  position: fixed;
  bottom: 60px;
  left: 50%;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 10px;
  height: 44px;
  padding: 0 18px;
  border-radius: 22px;
  background: var(--ck-panel);
  border: 1.5px solid var(--ck-accent);
  box-shadow: var(--ck-shadow-e3);
  font-size: 12px;
  font-weight: 500;
  color: var(--ck-on-surface);
}
.drop-plus {
  width: 18px;
  height: 18px;
  border-radius: 9px;
  background: var(--ck-accent);
  color: #fff;
  display: grid;
  place-items: center;
  font-size: 12px;
}
.drop-pill b {
  color: var(--ck-accent);
}
.plus {
  font-size: 24px;
  color: var(--ck-on-surface-3);
}

/* 分组视图样式已随分组功能移除 */
/* 钻入组内容 */
.crumb {
  display: flex;
  align-items: center;
  gap: 10px;
  height: 30px;
}
.link {
  border: none;
  background: none;
  color: var(--ck-accent);
  font-size: 12px;
  cursor: pointer;
}
.crumb-name {
  font-size: 13px;
  font-weight: 500;
}
.badge {
  height: 20px;
  padding: 0 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  font-size: 11px;
  color: var(--ck-on-surface-2);
  line-height: 20px;
}
.group-detail {
  display: flex;
  flex-direction: column;
  gap: 12px;
  flex: 1;
  min-height: 0;
}

.empty {
  grid-column: 1 / -1;
  padding: 40px 0;
  text-align: center;
  color: var(--ck-on-surface-3);
  font-size: 12px;
}
/* F-04 加载骨架 */
.skeletons {
  grid-column: 1 / -1;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(112px, 1fr));
  gap: 8px;
}
.sk-card {
  height: var(--card-row);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  border: none;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
/* O-01 首启引导 */
.onboard {
  max-width: 360px;
  margin: 48px auto 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
  align-items: center;
}
.ob-title {
  font-size: 14px;
  font-weight: 500;
  color: var(--ck-on-surface);
}
.ob-sub {
  font-size: 12px;
  line-height: 19px;
  color: var(--ck-on-surface-3);
}
.ob-actions {
  display: flex;
  gap: 8px;
  margin-top: 8px;
}
.app-body {
  display: flex;
  gap: 16px;
  flex: 1;
  min-height: 0;
}
.cat-side {
  width: 188px;
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 4px;
  overflow-y: auto;
  padding: 4px 8px 4px 0;
  border-right: 1px solid var(--ck-line);
  position: relative;
}
.cat-side-resizer {
  position: absolute;
  top: 0;
  right: 0;
  bottom: 0;
  width: 6px;
  cursor: col-resize;
  z-index: 5;
}
.cat-side-resizer:hover {
  background: color-mix(in srgb, var(--ck-accent) 45%, transparent);
}
.app-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-height: 0;
}
.cat-card {
  --cat-color: #5B7CFA;
  min-width: 0;
  width: 100%;
  height: 38px;
  padding: 0 10px;
  border: 1px solid transparent;
  border-radius: var(--ck-radius-m);
  background: transparent;
  color: var(--ck-on-surface-2);
  display: flex;
  align-items: center;
  gap: 8px;
  cursor: pointer;
  transition: background var(--ck-dur) var(--ck-ease), color var(--ck-dur) var(--ck-ease),
    border-color var(--ck-dur) var(--ck-ease);
}
.cat-dot {
  width: 8px;
  height: 8px;
  border-radius: 3px;
  flex: none;
  background: var(--cat-color);
}
.cat-card:hover {
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
}
.cat-card.active {
  background: var(--ck-accent-soft);
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.cat-card.drop-hover {
  background: color-mix(in srgb, var(--cat-color) 18%, transparent);
  border-color: var(--cat-color);
}
/* 拖拽归类浮层（Teleport 到 body，固定定位跟随光标） */
.drag-ghost {
  position: fixed;
  z-index: 9999;
  pointer-events: none;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 12px 6px 6px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-accent);
  box-shadow: var(--ck-shadow-e3);
  color: var(--ck-on-surface);
  font-size: 12px;
  transform: translate(12px, 12px);
  white-space: nowrap;
}
.dg-icon {
  width: 26px;
  height: 26px;
  border-radius: 6px;
  display: grid;
  place-items: center;
  color: #fff;
  font-weight: 600;
  flex: 0 0 auto;
}
/* 拖组合时浮层里画文件夹，和网格里的组合瓦片同语言 */
.dg-folder {
  width: 16px;
  height: 16px;
  fill: currentColor;
}
.dg-name {
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  font-weight: 600;
}
.dg-hint {
  color: var(--ck-on-surface-3);
  font-size: 11px;
}
/* 拖拽排序的插入位置：卡片内侧一条圆角高亮游标（原先的「目标卡左边框」已移除）
   指针在卡片左半区 → 游标在左缘（插到它前面）；右半区 → 右缘（插到它后面），落点与游标一致 */
.card.drop-insert-before::before,
.card.drop-insert-after::after {
  content: '';
  position: absolute;
  top: 50%;
  width: 3px;
  height: 58%;
  transform: translateY(-50%);
  border-radius: 999px;
  background: var(--ck-accent);
  /* 一圈底色描边把游标从卡片背景里「抠」出来，避免看着像卡片边框 */
  box-shadow:
    0 0 0 1px var(--ck-panel),
    0 0 8px color-mix(in srgb, var(--ck-accent) 55%, transparent);
  pointer-events: none;
  z-index: 2;
}
.card.drop-insert-before::before {
  left: 1px;
}
.card.drop-insert-after::after {
  right: 1px;
}
/* 正在被拖动的卡：淡出，表示它已经「拿在手上」，网格里留出空位 */
.card.dragging {
  opacity: 0.45;
}
/* 停住吸附成组：虚线框 + 轻微放大，明确「松手就合并」 */
.card.drop-merge {
  outline: 2px dashed var(--ck-accent);
  outline-offset: -3px;
  transform: scale(1.04);
}
.cat-card-name {
  min-width: 0;
  flex: 1;
  text-align: left;
  font-size: 12.5px;
  line-height: 18px;
  font-weight: 500;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cat-card-count {
  flex: none;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  font-variant-numeric: tabular-nums;
}
.cat-card.active .cat-card-count {
  color: var(--ck-accent);
}

/* 弹窗与抽屉 */
.scrim {
  animation: ck-fade 0.16s var(--ck-ease) both;
  position: fixed;
  inset: 0;
  background: var(--ck-scrim);
  z-index: 80;
  display: grid;
  place-items: center;
}
.mini-dialog {
  animation: ck-rise 0.22s var(--ck-ease-emph) both;
  width: 360px;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 20px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.mini-foot {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
.drawer {
  animation: ck-drawer-in 0.26s var(--ck-ease-emph) both;
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  width: 420px;
  background: var(--ck-panel);
  border-left: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 24px;
  display: flex;
  flex-direction: column;
  gap: 14px;
  z-index: 81;
}
.drawer-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.drawer-head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 500;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.field input,
.field select {
  height: 28px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  padding: 0 8px;
  font-size: 12px;
  outline: none;
}
.fav-row {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.spacer,
.spacer2 {
  flex: 1;
}
.drawer-foot {
  display: flex;
  gap: 8px;
}
@keyframes ck-drawer-in {
  from { opacity: 0; transform: translateX(24px); }
  to { opacity: 1; transform: translateX(0); }
}
@media (prefers-reduced-motion: reduce) {
  .drawer { animation-duration: 0.01ms !important; }
}
</style>
