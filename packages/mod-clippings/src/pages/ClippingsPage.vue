<script setup lang="ts">
/**
 * C-01 剪藏库：读 Gitee / GitHub 上的剪藏镜像（数据由 ClippingsAPP 单向推送）。
 *
 * 左栏：搜索 + 类型 + 标签 + 列表；右栏：详情。
 *
 * 写路径：标签可以本地改（含固定标签「已完成」），改完必须「回写云端」才会到远端——
 * Contents API 没有合并语义，远端是整份快照，所以回写前要让用户确认覆盖。
 */
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { ConfirmDialog, PageHeader, Skeleton } from '@ck/ui'
import { escStack, openUrl } from '@ck/kernel'
import { useClippingsStore, type ClipRow, type RemoteDiff } from '../store'

const router = useRouter()
const store = useClippingsStore()

const query = ref('')
const activeKind = ref<'all' | 'link' | 'text' | 'image'>('all')
const activeTag = ref('')
/** 处理状态：pending=待处理（既没完成也没废弃），processed=已完成或已废弃 */
const activeStatus = ref<'' | 'pending' | 'processed'>('')
/** 收藏日期（YYYY-MM-DD，与远端按日期拆分的文件对应） */
const activeDate = ref('')
const selectedId = ref('')
/** 审阅备注草稿（只保存到本地库，不随远端刷新/合并覆盖） */
const noteDraft = ref('')
const noteSaved = ref(false)
const confirmDelete = ref(false)
const deleting = ref(false)

const KIND_LABEL: Record<string, string> = { link: '链接', text: '文本', image: '图片' }

/** 固定标签：详情里「标记完成」/「标记废弃」一键打上它 */
const TAG_DONE = '已完成'
const TAG_DISCARD = '已废弃'

/** 处理状态：已完成、已废弃都算「已处理」；其余为「待处理」 */
function isHandled(tags: string[]): boolean {
  return tags.includes(TAG_DONE) || tags.includes(TAG_DISCARD)
}

/** 收藏日期：createdAt 的日期部分（远端就是按这个日期拆成 YYYY-MM-DD.json） */
function dayOf(iso: string): string {
  return /^\d{4}-\d{2}-\d{2}/.test(iso) ? iso.slice(0, 10) : 'unknown'
}

const tagEditing = ref(false)
const tagInput = ref('')
const tagInputEl = ref<HTMLInputElement | null>(null)
const confirmPush = ref(false)
const confirmRefresh = ref(false)
const pushing = ref(false)
/** 对比远端：null = 还没比过 */
const diff = ref<RemoteDiff | null>(null)
const diffOpen = ref(false)
const diffing = ref(false)
/** 对比失败的原因：显示在弹窗里（之前只 flash 到状态条再关弹窗，用户什么都看不到） */
const diffError = ref('')
const merging = ref(false)

const FIELD_LABEL: Record<string, string> = {
  title: '标题',
  summary: '摘要',
  source: '来源',
  url: '链接',
  domain: '域名',
  createdAt: '采集时间',
  readCount: '阅读次数',
  imageFileName: '图片',
  type: '类型',
}

function diffErrText(e: unknown): string {
  if (typeof e === 'string') return e
  if (e && typeof e === 'object' && 'message' in e) return String((e as { message: unknown }).message)
  return String(e)
}

async function openDiff() {
  diffOpen.value = true
  diffing.value = true
  diff.value = null
  diffError.value = ''
  try {
    diff.value = await store.diffRemote()
  } catch (e) {
    // 不关弹窗：把原因留在弹窗里，给「重试」入口；只 flash 状态条会被忽略
    diffError.value = diffErrText(e)
    store.flash('error', diffErrText(e))
  } finally {
    diffing.value = false
  }
}

async function doMerge() {
  merging.value = true
  try {
    const r = await store.mergeRemote()
    diffOpen.value = false
    store.flash(
      'info',
      `已合并 · 新增 ${r.added} · 远端更新 ${r.updated} · 删 ${r.removed} · 保留本地标签 ${r.keptLocalTags} 条`
    )
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    merging.value = false
  }
}

/** 以远端为准 = 丢弃本地改动，直接走刷新 */
async function takeRemote() {
  diffOpen.value = false
  await refresh()
}

/** 本地改过 / 删掉、还没回写的条数（页头的提示用） */
const dirtyCount = computed(
  () => store.items.filter((it) => it.editedAt > 0).length + store.pendingDeletes
)

const isDone = computed(() => selected.value?.tags.includes(TAG_DONE) ?? false)

/** 标签建议：字典里有、这条还没打上的 */
const tagSuggestions = computed(() => {
  const cur = new Set(selected.value?.tags ?? [])
  return store.tags
    .map((t) => t.name)
    .filter((n) => !cur.has(n) && n !== TAG_DONE && n !== TAG_DISCARD)
    .slice(0, 6)
})

async function applyTags(next: string[]) {
  const it = selected.value
  if (!it) return
  try {
    await store.setTags(it.id, next)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function addTag(name: string) {
  const it = selected.value
  const n = name.trim()
  if (!it || !n) return
  tagInput.value = ''
  tagEditing.value = false
  if (it.tags.includes(n)) return
  await applyTags([...it.tags, n])
}

async function removeTag(name: string) {
  const it = selected.value
  if (!it) return
  await applyTags(it.tags.filter((t) => t !== name))
}

async function startTagEdit() {
  tagEditing.value = true
  await nextTick()
  tagInputEl.value?.focus()
}

/**
 * 标记完成 / 标记废弃 二选一：打上一个会同时去掉另一个
 * （都只是固定标签，不新增字段，回写后手机端也能按标签筛）
 */
async function markDone() {
  const it = selected.value
  if (!it || isDone.value) return
  const switched = it.tags.includes(TAG_DISCARD)
  await applyTags([...it.tags.filter((t) => t !== TAG_DISCARD), TAG_DONE])
  store.flash(
    'info',
    switched
      ? '已改为完成（取消废弃）· 记得「回写云端」同步到手机端'
      : '已标记完成 · 记得「回写云端」同步到手机端'
  )
}

const isDiscarded = computed(() => selected.value?.tags.includes(TAG_DISCARD) ?? false)

/** 标记废弃：打上「已废弃」并去掉「已完成」（与完成互斥） */
async function markDiscard() {
  const it = selected.value
  if (!it || isDiscarded.value) return
  const switched = it.tags.includes(TAG_DONE)
  await applyTags([...it.tags.filter((t) => t !== TAG_DONE), TAG_DISCARD])
  store.flash(
    'info',
    switched
      ? '已改为废弃（取消完成）· 记得「回写云端」同步到手机端'
      : '已标记废弃 · 记得「回写云端」同步到手机端'
  )
}

/** 删除：本地移除并记墓碑；回写云端时对应日期文件去掉它（手机端同步后也删掉） */
async function doDelete() {
  const it = selected.value
  confirmDelete.value = false
  if (!it || deleting.value) return
  deleting.value = true
  try {
    await store.deleteClip(it.id)
    store.flash('info', '已删除 · 记得「回写云端」同步到手机端')
  } catch (e) {
    store.flash('error', String(e))
  } finally {
    deleting.value = false
  }
}

/**
 * 复制：先走 navigator.clipboard，失败退回 textarea + execCommand
 * （部分 webview 里 clipboard API 需要焦点/权限，直接调用会静默失败）。
 */
async function copyText(text: string, okText: string) {
  if (!text.trim()) {
    store.flash('error', '没有可复制的内容')
    return
  }
  try {
    await navigator.clipboard.writeText(text)
    store.flash('info', okText)
    return
  } catch {
    /* 落到兜底 */
  }
  try {
    const ta = document.createElement('textarea')
    ta.value = text
    ta.style.position = 'fixed'
    ta.style.opacity = '0'
    document.body.appendChild(ta)
    ta.select()
    const ok = document.execCommand('copy')
    ta.remove()
    if (ok) {
      store.flash('info', okText)
      return
    }
  } catch {
    /* 兜底也失败 */
  }
  store.flash('error', '复制失败：可以手动选中正文复制')
}

function copyUrl() {
  void copyText(selected.value?.url ?? '', '已复制原文链接')
}

function copyBody() {
  const it = selected.value
  if (!it) return
  if (it.summary.trim()) void copyText(it.summary, '已复制正文文本')
  else void copyText(it.title, '这条没有摘要，已复制标题')
}

/** 有未回写的本地改动时，刷新会把它冲掉——先确认 */
async function onRefreshClick() {
  if (dirtyCount.value > 0) {
    confirmRefresh.value = true
    return
  }
  await refresh()
}

async function refreshAnyway() {
  confirmRefresh.value = false
  await refresh()
}

/** 远端有新版本时（手机端推过），回写会覆盖它——拦住先提醒 */
const pushRemoteChanged = ref(false)
const checkingRemote = ref(false)
/** 回写失败原因：显示在确认框里（之前失败只写到被遮罩挡住的顶部条，看起来像点了没反应） */
const pushError = ref('')

async function openPush() {
  confirmPush.value = true
  pushError.value = ''
  pushRemoteChanged.value = false
  checkingRemote.value = true
  try {
    const d = await store.diffRemote()
    pushRemoteChanged.value = d.remoteChanged
  } catch {
    /* 比不出来就不拦：回写本身有确认 */
  } finally {
    checkingRemote.value = false
  }
}

/** 后端存的可能是旧格式路径 clippings/backup.json；新存储按目录（clippings/）放日期文件 */
function syncDirOf(path: string): string {
  let dir = (path || '').trim()
  if (dir.toLowerCase().endsWith('.json')) {
    const i = dir.lastIndexOf('/')
    dir = i > 0 ? dir.slice(0, i) : ''
  }
  return dir || 'clippings'
}

const pushDetail = computed(() => {
  const lines = [
    `仓库：${store.repoLabel || '未配置'}`,
    `目录：${syncDirOf(store.config?.path ?? '')}/YYYY-MM-DD.json（只写内容有变化的日期）`,
  ]
  if (pushError.value) {
    lines.unshift(`回写失败：${pushError.value}`)
  }
  if (pushRemoteChanged.value) {
    lines.push('⚠ 远端有手机端新推的版本：直接回写会覆盖它们，建议先「对比远端」')
  }
  if (store.pendingDeletes) {
    lines.push(`本地有 ${store.pendingDeletes} 条已删除：回写会把对应日期文件改成不含它们（删空的日期写成空）`)
  }
  lines.push('注意：手机端若还有未推送的新剪藏，会在这之后被覆盖')
  return lines
})

async function doPush() {
  pushing.value = true
  pushError.value = ''
  try {
    const r = await store.pushRemote()
    confirmPush.value = false
    const cfgText =
      r.config === 'created' ? '新建' : r.config === 'updated' ? '已更新' : r.config === 'skipped' ? '未变' : ''
    store.flash(
      'info',
      `已回写 ${r.clips} 条（${r.days} 天）到 ${r.repo} · 新 ${r.created} / 改 ${r.updated} / 未变 ${r.skipped} 天` +
        (r.deleted ? ` · 删除 ${r.deleted} 条` : '') +
        (cfgText ? ` · 配置${cfgText}` : '')
    )
  } catch (e) {
    const msg = diffErrText(e)
    pushError.value = msg
    store.flash('error', `回写失败：${msg}`)
  } finally {
    pushing.value = false
  }
}

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase()
  return store.items.filter((it) => {
    if (activeKind.value !== 'all' && it.kind !== activeKind.value) return false
    if (activeStatus.value === 'pending' && isHandled(it.tags)) return false
    if (activeStatus.value === 'processed' && !isHandled(it.tags)) return false
    if (activeDate.value && dayOf(it.createdAt) !== activeDate.value) return false
    if (activeTag.value && !it.tags.includes(activeTag.value)) return false
    if (!q) return true
    return (
      it.title.toLowerCase().includes(q) ||
      it.summary.toLowerCase().includes(q) ||
      it.domain.toLowerCase().includes(q) ||
      it.tags.some((t) => t.toLowerCase().includes(q))
    )
  })
})

const selected = computed<ClipRow | null>(
  () => store.items.find((it) => it.id === selectedId.value) ?? null
)

watch(
  () => selected.value?.id,
  () => {
    noteDraft.value = selected.value?.note ?? ''
    noteSaved.value = false
  },
  { immediate: true }
)

async function saveNote() {
  const it = selected.value
  if (!it) return
  const next = noteDraft.value.trim()
  if ((it.note ?? '') === next) {
    noteDraft.value = next
    return
  }
  try {
    await store.setNote(it.id, next)
    noteDraft.value = next
    noteSaved.value = true
    window.setTimeout(() => (noteSaved.value = false), 1600)
  } catch (e) {
    store.flash('error', `备注保存失败：${String(e)}`)
  }
}

/** 类型 chips 只显示有数据的那些（没有图片剪藏就别放个 0） */
const kindChips = computed(() =>
  (['link', 'text', 'image'] as const).filter((k) => (store.byKind[k] ?? 0) > 0)
)

/** 点标签：已完成/已废弃 是状态标签，选中它们时让位给状态筛选（避免两个筛选打架变空） */
function pickTag(name: string) {
  if (name === TAG_DONE || name === TAG_DISCARD) activeStatus.value = ''
  activeTag.value = activeTag.value === name ? '' : name
}

/** 点状态：若当前选着 已完成/已废弃 标签，清掉那个标签筛选 */
function pickStatus(v: 'pending' | 'processed') {
  activeStatus.value = activeStatus.value === v ? '' : v
  if (activeStatus.value && (activeTag.value === TAG_DONE || activeTag.value === TAG_DISCARD)) {
    activeTag.value = ''
  }
}

/** 状态计数：待处理 = 既没完成也没废弃；已处理 = 完成或废弃都算 */
const pendingCount = computed(() => store.items.filter((it) => !isHandled(it.tags)).length)
const processedCount = computed(() => store.items.length - pendingCount.value)

const dateChips = computed(() => {
  const map = new Map<string, number>()
  for (const it of store.items) {
    const d = dayOf(it.createdAt)
    map.set(d, (map.get(d) ?? 0) + 1)
  }
  return [...map.entries()]
    .map(([day, count]) => ({ day, count, label: day === 'unknown' ? '未知日期' : day }))
    .sort((a, b) => {
      if (a.day === 'unknown') return 1
      if (b.day === 'unknown') return -1
      return b.day.localeCompare(a.day)
    })
})

const tagChips = computed(() =>
  Object.entries(store.tagCounts)
    .filter(([, n]) => n > 0)
    .sort((a, b) => b[1] - a[1])
    .map(([name, count]) => ({ name, count }))
)

const isEmpty = computed(() => !store.loading && store.items.length === 0)

// 选中项被筛掉时自动跳到第一条可见项
watch(
  filtered,
  (list) => {
    if (!list.length) {
      selectedId.value = ''
      return
    }
    if (!list.some((it) => it.id === selectedId.value)) selectedId.value = list[0].id
  },
  { immediate: true }
)

onMounted(async () => {
  await store.load()
  // 首次进来若本地是空的、但仓库配好了，自动拉一次（用户不用先点刷新）
  if (store.items.length === 0 && store.config?.hasToken) void store.refresh()
})

// ---------------- 仓库信息（只读，配置在设置页） ----------------
const cfgOpen = ref(false)

function openConfig() {
  void store.load()
  cfgOpen.value = true
  escStack.push('drawer', () => (cfgOpen.value = false))
}

function closeConfig() {
  cfgOpen.value = false
  escStack.pop('drawer')
}

/** 仓库配置统一在「设置 → 云端仓库」维护，这里只跳过去 */
function gotoSettings() {
  closeConfig()
  void router.push('/settings')
}

async function refresh() {
  if (!store.config?.hasToken) {
    openConfig()
    return
  }
  await store.refresh()
}

function openSource(it: ClipRow) {
  if (it.url) void openUrl(it.url)
}

/** 远端 config.json 里的设置：键 → 界面标签，布尔显示 开/关 */
const SETTING_LABELS: Record<string, string> = {
  themeMode: '主题',
  exportFormat: '导出格式',
  exportGroup: '按日期分组导出',
  exportImages: '导出含图片',
  fetchMetadata: '抓取元数据',
}
function settingText(v: unknown): string {
  if (typeof v === 'boolean') return v ? '开' : '关'
  if (typeof v === 'string') return v
  try {
    return JSON.stringify(v)
  } catch {
    return String(v)
  }
}
const remoteSettingRows = computed(() =>
  Object.entries(store.remoteConfig?.settings ?? {})
    .filter(([, v]) => v !== undefined && v !== null)
    .map(([key, value]) => ({
      key,
      label: SETTING_LABELS[key] ?? key,
      value: settingText(value),
    }))
)

/** 相对时间：刚刚 / 3 分钟前 / 昨天 / 12-05 */
function timeAgo(iso: string): string {
  const t = Date.parse(iso)
  if (!Number.isFinite(t)) return ''
  const diff = Date.now() - t
  if (diff < 60_000) return '刚刚'
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`
  if (diff < 172_800_000) return '昨天'
  const d = new Date(t)
  return `${d.getMonth() + 1}-${String(d.getDate()).padStart(2, '0')}`
}

const syncLabel = computed(() => {
  const s = store.lastSync
  if (!s) return '还没同步过'
  return `上次同步 ${timeAgo(new Date(s.at).toISOString())} · ${s.total} 条`
})
</script>

<template>
  <div class="clip-page">
    <PageHeader
      title="剪藏"
      :count="`${store.total} 条 · ${store.repoLabel || '未配置仓库'}`"
      back-label="工作台"
      @back="router.push('/')"
    >
      <template #actions>
        <button class="btn ghost" type="button" @click="openConfig">仓库</button>
        <button class="btn ghost" type="button" :disabled="diffing" @click="openDiff">
          {{ diffing ? '对比中…' : '对比远端' }}
        </button>
        <button
          class="btn ghost"
          type="button"
          :disabled="pushing || store.items.length === 0"
          :title="dirtyCount ? `有 ${dirtyCount} 条本地改动未回写` : '把本地标签与内容整份写回远端仓库'"
          @click="openPush"
        >
          {{ pushing ? '回写中…' : '回写云端' }}
          <span v-if="dirtyCount" class="badge-dot">{{ dirtyCount }}</span>
        </button>
        <button class="btn primary" type="button" :disabled="store.refreshing" @click="onRefreshClick">
          {{ store.refreshing ? '拉取中…' : '刷新' }}
        </button>
      </template>
    </PageHeader>

    <!-- 状态条：仓库 / 上次同步 / 结果 -->
    <div class="clip-bar" :class="{ err: store.noticeTone === 'error' && store.notice }">
      <span class="dot" />
      <span class="bar-main">
        <b>{{ store.repoLabel || '未配置仓库' }}</b>
        <span class="sep">·</span>
        <span>{{ syncLabel }}</span>
        <template v-if="store.notice">
          <span class="sep">·</span>
          <span class="note">{{ store.notice }}</span>
        </template>
      </span>
      <button v-if="store.notice" class="bar-x" type="button" @click="store.clearNotice()">✕</button>
    </div>

    <div class="clip-split">
      <!-- 左：筛选 + 列表 -->
      <div class="clip-left">
        <div class="clip-filter">
          <input
            v-model="query"
            class="clip-search"
            type="search"
            placeholder="搜索标题 / 摘要 / 域名 / 标签"
            spellcheck="false"
          />

          <div class="filter-group">
            <span class="fg-label">日期</span>
            <div class="fg-body">
              <select v-model="activeDate" class="date-select" aria-label="按收藏日期筛选">
                <option value="">全部日期（{{ store.items.length }}）</option>
                <option v-for="d in dateChips" :key="d.day" :value="d.day">
                  {{ d.label }}（{{ d.count }}）
                </option>
              </select>
            </div>
          </div>

          <div class="filter-group">
            <span class="fg-label">类型</span>
            <div class="fg-body chips">
              <button
                class="chip"
                :class="{ on: activeKind === 'all' }"
                type="button"
                @click="activeKind = 'all'"
              >
                全部 {{ store.items.length }}
              </button>
              <button
                v-for="k in kindChips"
                :key="k"
                class="chip"
                :class="{ on: activeKind === k }"
                type="button"
                @click="activeKind = k"
              >
                {{ KIND_LABEL[k] ?? k }} {{ store.byKind[k] }}
              </button>
            </div>
          </div>

          <div class="filter-group">
            <span class="fg-label">状态</span>
            <div class="fg-body chips status" role="group" aria-label="处理状态">
              <button
                class="chip"
                :class="{ on: activeStatus === 'pending' }"
                type="button"
                title="未标记「已完成」也未标记「已废弃」的剪藏"
                @click="pickStatus('pending')"
              >
                待处理 <span class="cnt">{{ pendingCount }}</span>
              </button>
              <button
                class="chip"
                :class="{ on: activeStatus === 'processed' }"
                type="button"
                title="「已完成」和「已废弃」都算已处理"
                @click="pickStatus('processed')"
              >
                已处理 <span class="cnt">{{ processedCount }}</span>
              </button>
              <span class="fg-hint">「已完成」和「已废弃」都算已处理</span>
            </div>
          </div>

          <div v-if="tagChips.length" class="filter-group">
            <span class="fg-label">标签</span>
            <div class="fg-body chips tags">
              <button
                class="chip tag"
                :class="{ on: !activeTag }"
                type="button"
                @click="activeTag = ''"
              >
                所有标签
              </button>
              <button
                v-for="t in tagChips"
                :key="t.name"
                class="chip tag"
                :class="{ on: activeTag === t.name }"
                type="button"
                @click="pickTag(t.name)"
              >
                #{{ t.name }} <span class="cnt">{{ t.count }}</span>
              </button>
            </div>
          </div>
        </div>

        <div class="clip-list">
          <Skeleton v-if="store.loading" :rows="6" />
          <template v-else>
            <button
              v-for="it in filtered"
              :key="it.id"
              class="row"
              :class="{ on: it.id === selectedId }"
              type="button"
              @click="selectedId = it.id"
            >
              <span class="row-title">{{ it.title || '(无标题)' }}</span>
              <span class="row-meta">
                <span class="row-domain">{{ it.domain || it.source || KIND_LABEL[it.kind] }}</span>
                <span class="sep">·</span>
                <span>{{ timeAgo(it.createdAt) }}</span>
              </span>
              <span v-if="it.tags.length || it.note" class="row-tags">
                <span v-if="it.note" class="note-flag" title="有审阅备注">备注</span>
                <span v-for="t in it.tags" :key="t" class="tag-dot">#{{ t }}</span>
              </span>
            </button>
            <div v-if="!filtered.length && !isEmpty" class="empty-mini">没有匹配的剪藏</div>
          </template>
        </div>
      </div>

      <!-- 右：详情 -->
      <div class="clip-right">
        <template v-if="selected">
          <div class="detail-head">
            <div class="detail-title">{{ selected.title || '(无标题)' }}</div>
            <div class="detail-meta">
              <span class="badge">{{ KIND_LABEL[selected.kind] ?? selected.kind }}</span>
              <span v-if="selected.domain" class="mono">{{ selected.domain }}</span>
              <span class="sep">·</span>
              <span>{{ timeAgo(selected.createdAt) }}</span>
              <template v-if="selected.readCount">
                <span class="sep">·</span>
                <span>读过 {{ selected.readCount }} 次</span>
              </template>
            </div>
            <div class="detail-tags">
              <span
                v-for="t in selected.tags"
                :key="t"
                class="tag-dot"
                :class="{ done: t === TAG_DONE, discarded: t === TAG_DISCARD }"
              >
                #{{ t }}
                <button class="tag-x" type="button" :title="`移除 ${t}`" @click.stop="removeTag(t)">×</button>
              </span>
              <input
                v-if="tagEditing"
                ref="tagInputEl"
                v-model="tagInput"
                class="tag-input"
                type="text"
                placeholder="标签名，回车添加"
                spellcheck="false"
                @keydown.enter.prevent="addTag(tagInput)"
                @keydown.esc.stop="tagEditing = false"
                @blur="tagEditing = false"
              />
              <button v-else class="tag-add" type="button" @click="startTagEdit">+ 标签</button>
              <button
                v-for="s in tagSuggestions"
                :key="s"
                class="tag-sug"
                type="button"
                :title="`添加 ${s}`"
                @click="addTag(s)"
              >
                +{{ s }}
              </button>
            </div>
          </div>

          <!-- 正文操作：复制链接 / 复制文本 / 标记完成 -->
          <div class="detail-actions">
            <button class="btn ghost sm" type="button" :disabled="!selected.url" @click="copyUrl">
              复制链接
            </button>
            <button class="btn ghost sm" type="button" @click="copyBody">复制文本</button>
            <button
              class="btn sm"
              :class="isDone ? 'ghost done' : 'primary'"
              type="button"
              :disabled="isDone"
              @click="markDone"
            >
              {{ isDone ? '已完成' : '标记完成' }}
            </button>
            <button
              class="btn sm"
              :class="isDiscarded ? 'ghost discarded' : 'primary'"
              type="button"
              :disabled="isDiscarded"
              @click="markDiscard"
            >
              {{ isDiscarded ? '已废弃' : '标记废弃' }}
            </button>
            <span v-if="selected.editedAt" class="edit-flag">本地已改 · 未回写</span>
            <button
              class="btn ghost sm act-del"
              type="button"
              :disabled="deleting"
              title="删除这条剪藏（回写云端后手机端也会删掉）"
              @click="confirmDelete = true"
            >
              {{ deleting ? '删除中…' : '删除' }}
            </button>
          </div>

          <div class="detail-body">{{ selected.summary || '（这条剪藏没有摘要）' }}</div>

          <!-- 审阅备注：本地保存的阅读说明/处理记录 -->
          <div class="note-block">
            <div class="note-head">
              <span>审阅备注</span>
              <em>仅保存到本地，不随云端刷新覆盖</em>
            </div>
            <textarea
              v-model="noteDraft"
              class="note-input"
              rows="3"
              placeholder="给这条剪藏写点说明、处理思路或待跟进事项…"
              @blur="saveNote"
              @keydown.ctrl.enter.prevent="saveNote"
              @keydown.meta.enter.prevent="saveNote"
            />
            <div class="note-foot">
              <button class="btn ghost sm" type="button" @click="saveNote">保存备注</button>
              <span v-if="noteSaved" class="note-saved">已保存</span>
            </div>
          </div>

          <div class="detail-foot">
            <button
              v-if="selected.url"
              class="btn ghost"
              type="button"
              @click="openSource(selected)"
            >
              打开原文
            </button>
            <span v-if="selected.url" class="url mono">{{ selected.url }}</span>
            <span v-if="selected.imageFileName" class="hint">
              含图片 {{ selected.imageFileName }}（图片二进制不在云端，暂不显示）
            </span>
          </div>
        </template>
        <div v-else-if="isEmpty" class="empty">
          <div class="empty-title">这里还没有剪藏</div>
          <p class="empty-body">
            数据来自 ClippingsAPP 推到仓库的
            <code>{{ syncDirOf(store.config?.path ?? '') }}/YYYY-MM-DD.json</code>。
            在手机 App 里点一次「同步到云端」，回到这里按「刷新」即可。
          </p>
          <button class="btn primary" type="button" :disabled="store.refreshing" @click="refresh">
            刷新试试
          </button>
        </div>
        <div v-else class="empty">
          <div class="empty-title">选一条剪藏看详情</div>
        </div>
      </div>
    </div>

    <!-- 仓库信息（只读；配置在设置页） -->
    <Teleport to="body">
      <div v-if="cfgOpen" class="scrim" @click.self="closeConfig">
        <div class="cfg-dialog">
          <div class="cfg-head">
            <h2>剪藏仓库</h2>
            <span class="spacer" />
            <button class="x" type="button" @click="closeConfig">✕</button>
          </div>

          <template v-if="store.config?.configured">
            <div class="cfg-kv">
              <span>仓库</span><b class="mono">{{ store.config.repoLabel }}</b>
            </div>
            <div class="cfg-kv">
              <span>目录</span><b class="mono">{{ syncDirOf(store.config.path) }}/</b>
            </div>
            <div class="cfg-kv">
              <span>令牌</span>
              <b>
                {{ store.config.hasToken ? `已配置（尾号 ${store.config.tokenTail}）` : '未配置' }}
              </b>
            </div>
            <div class="cfg-section">远端配置（config.json）</div>
            <template v-if="store.remoteConfig?.hasConfig">
              <div class="cfg-kv setting">
                <span>标签字典</span>
                <b>{{ store.tags.length }} 个</b>
              </div>
              <div v-for="row in remoteSettingRows" :key="row.key" class="cfg-kv setting">
                <span>{{ row.label }}</span>
                <b class="mono">{{ row.value }}</b>
              </div>
              <p v-if="!remoteSettingRows.length" class="cfg-hint">config.json 里没有设置项。</p>
            </template>
            <p v-else class="cfg-hint">
              远端还没有 config.json（旧日期文件照常可读；回写云端会自动写入 config.json）。
            </p>
            <p class="cfg-hint">
              仓库与令牌在「设置 → 云端仓库」统一维护，书签备份用的是同一份配置。
              <template v-if="store.config.source === 'legacy'">
                当前这组配置还停在剪藏模块的旧设置里，建议去设置页重填一次，之后书签也能共用。
              </template>
            </p>
          </template>

          <template v-else>
            <p class="cfg-hint">
              还没有配置云端仓库。去「设置 → 云端仓库」填 Gitee 或 GitHub 的用户名 / 仓库 / 令牌，
              剪藏会读那个仓库里的 <code>clippings/backup.json</code>（路径同样可在设置里改）。
            </p>
          </template>

          <div class="cfg-actions">
            <button class="mini" type="button" @click="closeConfig">关闭</button>
            <button class="btn primary" type="button" @click="gotoSettings">去设置</button>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- 对比远端：先看清差在哪，再决定合并还是以远端为准 -->
    <Teleport to="body">
      <div v-if="diffOpen" class="scrim" @click.self="diffOpen = false">
        <div class="diff-dialog">
          <div class="diff-head">
            <h2>对比远端</h2>
            <span class="spacer" />
            <button class="x" type="button" @click="diffOpen = false">✕</button>
          </div>

          <div v-if="diffing" class="diff-loading">正在读取远端文件…</div>

          <div v-else-if="diffError" class="diff-error" role="alert">
            <div class="de-title">读取远端失败</div>
            <p class="de-msg">{{ diffError }}</p>
            <div class="de-actions">
              <button class="btn ghost" type="button" @click="diffOpen = false">关闭</button>
              <button class="btn primary" type="button" :disabled="diffing" @click="openDiff">重试</button>
            </div>
          </div>

          <template v-else-if="diff">
            <div class="diff-ver">
              <span>
                远端版本 <code class="mono">{{ diff.remoteExportedAt || '未知' }}</code>
              </span>
              <span v-if="diff.remoteChanged" class="diff-badge new">手机端推过新版本</span>
              <span v-else class="diff-badge">与上次拉取一致</span>
            </div>
            <p v-if="diff.remoteLayout === 'daily'" class="diff-layout">
              按日期拆分存储：{{ diff.remoteDayFiles }} 个 YYYY-MM-DD.json（旧 backup.json 已忽略）
            </p>

            <div class="diff-groups">
              <div class="diff-group">
                <div class="dg-head"><i class="dg-dot add" />远端新增 <b>{{ diff.counts.remoteOnly }}</b></div>
                <div v-if="diff.counts.remoteOnly" class="dg-items">
                  <div v-for="it in diff.remoteOnly.slice(0, 5)" :key="it.id" class="dg-item">
                    <span class="dg-title">{{ it.title || it.id }}</span>
                    <span class="dg-note">{{ it.createdAt.slice(0, 10) }}</span>
                  </div>
                  <div v-if="diff.counts.remoteOnly > 5" class="dg-more">
                    还有 {{ diff.counts.remoteOnly - 5 }} 条…
                  </div>
                </div>
                <div v-else class="dg-empty">无</div>
              </div>

              <div class="diff-group">
                <div class="dg-head"><i class="dg-dot del" />远端已删 <b>{{ diff.counts.localOnly }}</b></div>
                <div v-if="diff.counts.localOnly" class="dg-items">
                  <div v-for="it in diff.localOnly.slice(0, 5)" :key="it.id" class="dg-item">
                    <span class="dg-title">{{ it.title || it.id }}</span>
                    <span class="dg-note">本地还在</span>
                  </div>
                  <div v-if="diff.counts.localOnly > 5" class="dg-more">
                    还有 {{ diff.counts.localOnly - 5 }} 条…
                  </div>
                </div>
                <div v-else class="dg-empty">无</div>
              </div>

              <div class="diff-group">
                <div class="dg-head"><i class="dg-dot mod" />内容被远端改过 <b>{{ diff.counts.contentChanged }}</b></div>
                <div v-if="diff.counts.contentChanged" class="dg-items">
                  <div v-for="it in diff.contentChanged.slice(0, 5)" :key="it.id" class="dg-item">
                    <span class="dg-title">{{ it.title || it.id }}</span>
                    <span class="dg-note">
                      {{ it.fields.map((f) => FIELD_LABEL[f] ?? f).join(' / ') }}
                    </span>
                  </div>
                  <div v-if="diff.counts.contentChanged > 5" class="dg-more">
                    还有 {{ diff.counts.contentChanged - 5 }} 条…
                  </div>
                </div>
                <div v-else class="dg-empty">无</div>
              </div>

              <div class="diff-group">
                <div class="dg-head">
                  <i class="dg-dot conflict" />标签冲突（本地改过，远端也不同）
                  <b>{{ diff.counts.tagConflict }}</b>
                </div>
                <div v-if="diff.counts.tagConflict" class="dg-items">
                  <div v-for="it in diff.tagConflict.slice(0, 5)" :key="it.id" class="dg-item col">
                    <span class="dg-title">{{ it.title || it.id }}</span>
                    <span class="dg-tags">
                      本地 <code class="mono">{{ it.localTags.join(' / ') || '（空）' }}</code>
                      · 远端 <code class="mono">{{ it.remoteTags.join(' / ') || '（空）' }}</code>
                    </span>
                  </div>
                  <div v-if="diff.counts.tagConflict > 5" class="dg-more">
                    还有 {{ diff.counts.tagConflict - 5 }} 条…
                  </div>
                </div>
                <div v-else class="dg-empty">无</div>
              </div>

              <div class="diff-group">
                <div class="dg-head">
                  <i class="dg-dot remote" />远端改了标签（本地未动，会采用远端）
                  <b>{{ diff.counts.remoteTagChanged }}</b>
                </div>
                <div v-if="diff.counts.remoteTagChanged" class="dg-items">
                  <div v-for="it in diff.remoteTagChanged.slice(0, 5)" :key="it.id" class="dg-item col">
                    <span class="dg-title">{{ it.title || it.id }}</span>
                    <span class="dg-tags">
                      本地 <code class="mono">{{ it.localTags.join(' / ') || '（空）' }}</code>
                      → 远端 <code class="mono">{{ it.remoteTags.join(' / ') || '（空）' }}</code>
                    </span>
                  </div>
                  <div v-if="diff.counts.remoteTagChanged > 5" class="dg-more">
                    还有 {{ diff.counts.remoteTagChanged - 5 }} 条…
                  </div>
                </div>
                <div v-else class="dg-empty">无</div>
              </div>
            </div>

            <p class="diff-hint">
              「智能合并」= 内容以远端为准 + 本地改过的标签保留（这些条会继续标成「未回写」，
              确认无误后点「回写云端」推给手机端）。
            </p>
          </template>

          <div v-if="!diffError" class="diff-actions">
            <button class="btn ghost" type="button" :disabled="!diff" @click="takeRemote">
              以远端为准（丢弃本地改动）
            </button>
            <button class="btn primary" type="button" :disabled="!diff || merging" @click="doMerge">
              {{ merging ? '合并中…' : '智能合并（推荐）' }}
            </button>
            <button class="btn ghost" type="button" @click="diffOpen = false">取消</button>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- 刷新确认：没回写的改动会被远端整份覆盖掉 -->
    <ConfirmDialog
      :open="confirmRefresh"
      title="刷新会丢弃本地改动"
      :description="`有 ${dirtyCount} 条标签改动还没回写，刷新会用远端文件整份覆盖本地。`"
      :detail="['想保留改动：先取消，点「回写云端」', '确定丢弃：继续刷新']"
      confirm-text="丢弃并刷新"
      danger
      @confirm="refreshAnyway"
      @cancel="confirmRefresh = false"
    />

    <!-- 删除确认 -->
    <ConfirmDialog
      :open="confirmDelete"
      title="删除这条剪藏？"
      :description="`「${selected?.title || selected?.id || '未命名'}」会从本地库移除；回写云端后对应日期文件会去掉它，手机端同步后也会删除。`"
      :detail="['删除会记入待同步，刷新不会把它拉回来', '未回写前可先取消']"
      confirm-text="删除"
      danger
      @confirm="doDelete"
      @cancel="confirmDelete = false"
    />

    <!-- 回写确认：远端是整份快照，写下去会覆盖手机端此前的推送 -->
    <ConfirmDialog
      :open="confirmPush"
      title="回写云端？"
      :description="`会把本地 ${store.items.length} 条剪藏（含标签改动）按日期拆成 YYYY-MM-DD.json 写入远端目录；只写内容有变化的日期，同一天会覆盖手机端此前的推送。`"
      :detail="pushDetail"
      confirm-text="确认回写"
      danger
      :busy="pushing"
      @confirm="doPush"
      @cancel="confirmPush = false"
    />
  </div>
</template>


.diff-layout {
  margin: -4px 0 8px;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
<style scoped>
.cfg-kv.setting > span {
  width: 96px;
}
.cfg-kv > b {
  overflow-wrap: anywhere;
}

.cfg-section {
  margin-top: 10px;
  padding-top: 9px;
  border-top: 1px solid var(--ck-line);
  font-size: 11px;
  color: var(--ck-on-surface-3);
}

.filter-group {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding-top: 7px;
  border-top: 1px dashed var(--ck-line);
}
.fg-label {
  flex: none;
  width: 26px;
  padding-top: 4px;
  font-size: 11px;
  line-height: 1;
  color: var(--ck-on-surface-3);
}
.fg-body {
  flex: 1;
  min-width: 0;
}
.fg-hint {
  flex-basis: 100%;
  font-size: 10px;
  line-height: 1.4;
  color: var(--ck-on-surface-3);
}
.date-select {
  width: 100%;
  min-width: 0;
  height: 26px;
  padding: 0 8px;
  font-size: 11px;
  border-radius: var(--ck-radius-s);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  outline: none;
}
.date-select:focus {
  border-color: var(--ck-accent);
}
.tag-dot.discarded {
  color: var(--ck-danger, #d9534f);
  font-weight: 600;
}
.detail-actions .btn.discarded {
  color: var(--ck-danger, #d9534f);
  border-color: color-mix(in srgb, var(--ck-danger, #d9534f) 40%, transparent);
}
.detail-actions .act-del {
  margin-left: auto;
  color: var(--ck-danger, #d9534f);
}
.detail-actions .act-del:hover {
  border-color: color-mix(in srgb, var(--ck-danger, #d9534f) 45%, transparent);
}

.diff-layout {
  margin: -4px 0 8px;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}

.diff-error {
  padding: 16px 4px 8px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.de-title {
  font-size: 13px;
  color: var(--ck-danger);
}
.de-msg {
  margin: 0;
  padding: 8px 10px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  font-size: 11px;
  line-height: 1.7;
  color: var(--ck-on-surface-2);
  word-break: break-word;
  white-space: pre-wrap;
}
.de-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

/* 对比远端面板 */
.diff-dialog {
  width: 640px;
  max-width: calc(100vw - 80px);
  max-height: calc(100vh - 120px);
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 18px 20px 16px;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: 0 24px 60px rgba(16, 24, 40, 0.28);
}
.diff-head {
  display: flex;
  align-items: center;
  gap: 10px;
}
.diff-head h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.diff-head .x {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
  font-size: 12px;
}
.diff-loading {
  padding: 24px 0;
  text-align: center;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.diff-ver {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.diff-badge {
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-3);
  font-size: 10px;
}
.diff-badge.new {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.diff-groups {
  display: flex;
  flex-direction: column;
  gap: 10px;
  overflow-y: auto;
  padding-right: 4px;
}
.diff-group {
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  padding: 8px 10px;
}
.dg-head {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--ck-on-surface-2);
}
.dg-head b {
  margin-left: auto;
  color: var(--ck-on-surface);
  font-size: 11px;
}
.dg-dot {
  width: 6px;
  height: 6px;
  border-radius: 3px;
  display: inline-block;
}
.dg-dot.add {
  background: var(--ck-success, #2f9e6b);
}
.dg-dot.del {
  background: var(--ck-danger, #d9534f);
}
.dg-dot.mod {
  background: var(--ck-warning, #b6861f);
}
.dg-dot.conflict {
  background: var(--ck-accent);
}
.dg-dot.remote {
  background: var(--ck-on-surface-3);
}
.dg-items {
  margin-top: 6px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.dg-item {
  display: flex;
  align-items: baseline;
  gap: 8px;
  font-size: 11px;
}
.dg-item.col {
  flex-direction: column;
  gap: 2px;
}
.dg-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ck-on-surface);
}
.dg-note,
.dg-tags {
  flex: none;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.dg-more,
.dg-empty {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.diff-hint {
  margin: 0;
  font-size: 10px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}
.diff-actions {
  display: flex;
  gap: 8px;
  justify-content: flex-end;
  padding-top: 4px;
}
.clip-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  height: 100%;
  min-height: 0;
}

/* 状态条 */
.clip-bar {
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
.clip-bar .dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--ck-accent);
  flex: none;
}
.clip-bar.err .dot {
  background: var(--ck-danger, #d9534f);
}
.clip-bar .bar-main {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.clip-bar .note {
  color: var(--ck-on-surface-3);
}
.clip-bar .bar-x {
  flex: none;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
  font-size: 11px;
}
.sep {
  color: var(--ck-on-surface-3);
  margin: 0 2px;
}

/* 两栏 */
.clip-split {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: minmax(280px, 360px) 1fr;
  gap: 12px;
}
.clip-left,
.clip-right {
  display: flex;
  flex-direction: column;
  min-height: 0;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  overflow: hidden;
}
.clip-filter {
  padding: 10px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  border-bottom: 1px solid var(--ck-line);
  flex: none;
}
.clip-search {
  height: 30px;
  padding: 0 10px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  outline: none;
}
.clip-search:focus {
  border-color: var(--ck-accent);
}
.chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.chip {
  height: 22px;
  padding: 0 9px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11px;
  cursor: pointer;
}
.chip.on {
  background: var(--ck-accent-soft);
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.chip .cnt {
  color: var(--ck-on-surface-3);
  font-size: 10px;
}

/* 列表 */
.clip-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 6px;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.row {
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 8px 10px;
  border: none;
  border-radius: var(--ck-radius-m);
  background: transparent;
  text-align: left;
  cursor: pointer;
}
.row:hover {
  background: var(--ck-line);
}
.row.on {
  background: var(--ck-accent-soft);
}
.row-title {
  font-size: 12.5px;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.row-meta {
  font-size: 11px;
  color: var(--ck-on-surface-3);
  display: flex;
  gap: 2px;
  overflow: hidden;
  white-space: nowrap;
}
.row-domain {
  overflow: hidden;
  text-overflow: ellipsis;
}
.row-tags {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
  align-items: center;
}
.tag-dot {
  font-size: 12px;
  line-height: 1.5;
  color: var(--ck-accent);
}
.note-flag {
  font-size: 11px;
  line-height: 1.4;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.empty-mini {
  padding: 18px 10px;
  text-align: center;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}

/* 详情 */
.clip-right {
  padding: 18px 20px;
  overflow-y: auto;
}
.detail-head {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--ck-line);
}
.detail-title {
  font-size: 17px;
  line-height: 1.45;
  color: var(--ck-on-surface);
}
.detail-meta {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  flex-wrap: wrap;
}
.badge {
  padding: 1px 7px;
  border-radius: 999px;
  border: 1px solid var(--ck-line-strong);
  font-size: 10px;
  color: var(--ck-on-surface-2);
}
.detail-tags {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  align-items: center;
}
.detail-tags .tag-dot {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--ck-accent-soft);
  font-size: 12.5px;
  line-height: 1.5;
}
/* 标签可编辑：chip 上的 × 与「+ 标签」输入 */
.tag-dot.done {
  color: var(--ck-success, #2f9e6b);
  font-weight: 600;
}
.tag-x {
  margin-left: 3px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 11px;
  line-height: 1;
  cursor: pointer;
  padding: 0 1px;
}
.tag-x:hover {
  color: var(--ck-danger);
}
.tag-add,
.tag-sug {
  border: 1px dashed var(--ck-line-strong);
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 12px;
  height: 24px;
  padding: 0 9px;
  border-radius: 999px;
  cursor: pointer;
  line-height: 1;
}
.tag-add:hover,
.tag-sug:hover {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.tag-input {
  height: 24px;
  width: 148px;
  padding: 0 9px;
  font-size: 12px;
  border-radius: 999px;
  border: 1px solid var(--ck-accent);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  outline: none;
}
/* 审阅备注 */
.note-block {
  margin-top: 14px;
  padding: 10px 12px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.note-head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface-2);
}
.note-head em {
  font-style: normal;
  font-weight: 400;
  font-size: 10.5px;
  color: var(--ck-on-surface-3);
}
.note-input {
  width: 100%;
  resize: vertical;
  min-height: 70px;
  padding: 8px 10px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  font-family: var(--ck-font);
  font-size: 12.5px;
  line-height: 1.6;
  outline: none;
}
.note-input:focus {
  border-color: var(--ck-accent);
}
.note-foot {
  display: flex;
  align-items: center;
  gap: 8px;
}
.note-saved {
  font-size: 11px;
  color: var(--ck-success, #2f9e6b);
}
/* 正文操作行 */
.detail-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  padding-top: 12px;
}
.detail-actions .btn.sm {
  height: 26px;
  padding: 0 10px;
  font-size: 11px;
}
.detail-actions .btn.done {
  color: var(--ck-success, #2f9e6b);
  border-color: color-mix(in srgb, var(--ck-success, #2f9e6b) 40%, transparent);
}
.edit-flag {
  font-size: 10px;
  color: var(--ck-warning, #b6861f);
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
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-size: 9px;
  font-weight: 600;
  line-height: 1;
}
/* 正文与标题允许选中复制（壳里 body 是 user-select:none） */
.detail-title,
.detail-body,
.detail-meta,
.detail-foot .url {
  user-select: text;
  cursor: text;
}

.detail-body {
  padding: 16px 0;
  font-size: 13px;
  line-height: 1.85;
  color: var(--ck-on-surface);
  white-space: pre-wrap;
}
.detail-foot {
  display: flex;
  align-items: center;
  gap: 10px;
  padding-top: 12px;
  border-top: 1px dashed var(--ck-line);
  flex-wrap: wrap;
}
.detail-foot .url {
  font-size: 11px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 60%;
}
.detail-foot .hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}

/* 空态 */
.empty {
  margin: auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
  max-width: 420px;
  text-align: center;
  padding: 24px;
}
.empty-title {
  font-size: 14px;
  color: var(--ck-on-surface);
}
.empty-body {
  font-size: 12px;
  line-height: 1.8;
  color: var(--ck-on-surface-3);
  margin: 0;
}
.empty-body code,
.cfg-hint code {
  font-family: var(--ck-mono);
  font-size: 11px;
  padding: 1px 4px;
  border-radius: 4px;
  background: var(--ck-panel-sunken);
  border: 1px solid var(--ck-line);
}

/* 设置弹窗 */
.scrim {
  animation: ck-fade 0.16s var(--ck-ease) both;
  position: fixed;
  inset: 0;
  background: var(--ck-scrim);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 60;
}
.cfg-dialog {
  width: 520px;
  max-height: 84vh;
  overflow: auto;
  padding: 20px;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.cfg-head {
  display: flex;
  align-items: center;
}
.cfg-head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.cfg-head .spacer {
  flex: 1;
}
.cfg-head .x {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
  font-size: 13px;
}
.cfg-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 10px;
}
.cfg-grid label {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.cfg-grid label.wide {
  grid-column: 1 / -1;
}
.cfg-grid input,
.cfg-grid select {
  height: 30px;
  padding: 0 9px;
  border-radius: 8px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  outline: none;
}
.cfg-grid input:focus,
.cfg-grid select:focus {
  border-color: var(--ck-accent);
}
.hint-inline {
  font-style: normal;
  color: var(--ck-on-surface-3);
  font-size: 10px;
  margin-left: 4px;
}
/* 只读摘要行：标签与值分开（原来没有对应样式，会粘在一起） */
.cfg-kv {
  display: flex;
  align-items: baseline;
  gap: 10px;
  font-size: 12px;
  line-height: 1.9;
}
.cfg-kv > span {
  flex: none;
  width: 46px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.cfg-kv > b {
  flex: 1;
  min-width: 0;
  font-weight: 500;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cfg-hint {
  margin: 0;
  font-size: 11px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}
.cfg-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  padding-top: 4px;
  border-top: 1px solid var(--ck-line);
}
.mono {
  font-family: var(--ck-mono);
}
</style>
