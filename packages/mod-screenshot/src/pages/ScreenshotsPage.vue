<script setup lang="ts">
/**
 * 截图历史页：按日期分组管理 + 截图 / 导入 / 标注 / 钉图入口。
 * 截图时先隐藏主窗口并抓冻结帧，再弹出全屏选区覆盖层让用户框选/自动识别区域；
 * 用户确认或取消后才恢复主窗。
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ConfirmDialog, Modal, PageHeader } from '@ck/ui'
import {
  isTauri,
  listenTopic,
  revealPath,
  shellCaptureStart,
  shellPickFile,
  shellPinShow,
  usePlatform,
  windowHide,
  windowShow,
} from '@ck/kernel'
import type { Annotation, Rect } from '../annotation'
import { useScreenshotStore, type ShotItem } from '../store'
import ShotEditor from './ShotEditor.vue'

const store = useScreenshotStore()
const route = useRoute()
const router = useRouter()
const { isMac } = usePlatform()

const busy = ref(false)
const search = ref('')
const activeDay = ref<string>('all') // all | today | pinned | YYYY-MM-DD
const thumbs = ref<Record<string, string>>({})
const editing = ref<{
  dataUrl: string
  item: ShotItem | null
  annotations?: Annotation[] | null
  crop?: Rect | null
} | null>(null)
const deleteTarget = ref<ShotItem | null>(null)
const deleting = ref(false)
const renameTarget = ref<ShotItem | null>(null)
const renameValue = ref('')
const renaming = ref(false)

const today = () => {
  const d = new Date()
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

const weekNames = ['周日', '周一', '周二', '周三', '周四', '周五', '周六']
function dayLabel(day: string): string {
  if (day === today()) return '今天'
  const y = new Date()
  y.setDate(y.getDate() - 1)
  const yesterday = `${y.getFullYear()}-${String(y.getMonth() + 1).padStart(2, '0')}-${String(y.getDate()).padStart(2, '0')}`
  if (day === yesterday) return '昨天'
  const d = new Date(`${day}T00:00:00`)
  return Number.isNaN(d.getTime()) ? day : `${day} ${weekNames[d.getDay()]}`
}

function timeOf(ts: number): string {
  return new Date(ts).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
}

function sizeOf(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

const filtered = computed(() => {
  const q = search.value.trim().toLowerCase()
  return store.items.filter((it) => {
    if (activeDay.value === 'today' && it.day !== today()) return false
    if (activeDay.value === 'pinned' && !it.pinned) return false
    if (activeDay.value !== 'all' && activeDay.value !== 'today' && activeDay.value !== 'pinned' && it.day !== activeDay.value) return false
    if (q && !it.name.toLowerCase().includes(q) && !it.day.includes(q)) return false
    return true
  })
})

const grouped = computed(() => {
  const map = new Map<string, ShotItem[]>()
  for (const it of filtered.value) {
    const arr = map.get(it.day) ?? []
    arr.push(it)
    map.set(it.day, arr)
  }
  return [...map.entries()].sort((a, b) => b[0].localeCompare(a[0]))
})

const filteredBytes = computed(() => filtered.value.reduce((sum, it) => sum + it.bytes, 0))
const hotkey = computed(() => (isMac ? '⌥ S' : 'Ctrl + Alt + S'))

/** 懒加载缩略图：每次最多补 18 张，避免一次性把几十 MB dataUrl 拉进前端 */
async function ensureThumbs() {
  const missing = filtered.value.filter((it) => !thumbs.value[it.id]).slice(0, 18)
  for (const it of missing) {
    try {
      const res = await store.get(it.id)
      thumbs.value = { ...thumbs.value, [it.id]: res.dataUrl }
    } catch {
      /* 单张失败不影响其余 */
    }
  }
}

watch(filtered, () => void ensureThumbs())

interface OverlayDone {
  cancelled?: boolean
  item?: ShotItem
  dataUrl?: string
  pin?: boolean
  pinError?: string
  copy?: boolean
}

async function startCapture() {
  if (busy.value) return
  busy.value = true
  let sessionId = ''
  let unlisten: (() => void) | null = null
  let startTimer = 0
  let settled = false
  try {
    if (!isTauri()) throw new Error('全屏选区截图需要在桌面应用中运行')

    // 先挂结果监听再隐藏主窗：Windows 隐藏窗口的 WebView2 会被节流，
    // 晚注册可能错过覆盖层快速取消/超时发出的 done 事件。
    let resolveDone!: (v: OverlayDone) => void
    const done = new Promise<OverlayDone>((r) => {
      resolveDone = (v) => { if (!settled) { settled = true; r(v) } }
    })
    unlisten = await listenTopic<OverlayDone>('ck.screenshot.done', resolveDone)

    // 主窗隐藏 → Rust 后台线程抓冻结帧并弹全屏覆盖层；期间主窗保持隐藏。
    // 只给「启动阶段」（抓屏 + 建窗）设超时：覆盖层就绪前卡住就报错恢复主窗。
    // ⚠ 绝不能给整个截图会话设总超时——否则用户还在框选/标注，覆盖层到点会被
    //   主窗兜底误关（旧版 9~12s 固定兜底就导致「进入后一段时间自动退出」）。
    // 覆盖层未就绪时由 Rust 看门狗负责关闭并由 Destroyed 补发 done；
    // 用户完成/取消时覆盖层 emit done 唤醒这里。
    await windowHide()
    // 只等 DWM 合成 1~2 帧让主窗从桌面消失，避免截进自身；无需固定 260ms 空等
    await new Promise((r) => setTimeout(r, 90))
    const started = await Promise.race([
      shellCaptureStart(),
      new Promise<never>((_, reject) => {
        startTimer = window.setTimeout(
          () => reject(new Error('启动截图超时，已恢复主窗，请重试')),
          15000
        )
      }),
    ]).finally(() => window.clearTimeout(startTimer))
    sessionId = started.sessionId
    const result = await done
    unlisten?.()
    unlisten = null
    await store.load()
    if (!result.cancelled && result.item) {
      if (result.pinError) {
        store.flash('error', `截图已保存，但钉图失败：${result.pinError}`)
      } else {
        store.flash('info', result.pin
          ? `已截图并钉图：${result.item.name}`
          : result.copy
            ? '已截图并复制到剪贴板'
            : `已保存截图：${result.item.name}`)
      }
    }
  } catch (e) {
    if (sessionId) await store.cancel(sessionId).catch(() => {})
    const msg = String((e as { message?: string })?.message ?? e)
    store.flash('error', msg.includes('unknown') ? `截图失败：${msg}` : msg)
  } finally {
    window.clearTimeout(startTimer)
    unlisten?.()
    await windowShow()
    busy.value = false
  }
}

async function importImage() {
  if (busy.value) return
  try {
    const path = await shellPickFile('选择图片', 'png,jpg,jpeg,webp,bmp')
    if (!path) return
    busy.value = true
    const res = await store.importFile(path)
    editing.value = { dataUrl: res.dataUrl, item: res.item }
    store.flash('info', '已导入图片，可继续标注')
  } catch (e) {
    store.flash('error', `导入失败：${String((e as { message?: string })?.message ?? e)}`)
  } finally {
    busy.value = false
  }
}

async function openEditor(item: ShotItem) {
  try {
    const res = await store.get(item.id)
    editing.value = {
      dataUrl: res.baseDataUrl || res.dataUrl,
      item,
      annotations: (res.annotations as Annotation[] | null) ?? null,
      crop: (res.crop as Rect | null) ?? null,
    }
  } catch (e) {
    store.flash('error', `打开失败：${String((e as { message?: string })?.message ?? e)}`)
  }
}

/** 保存/钉图/另存后清掉缩略图缓存并重拉，避免继续显示编辑前的旧图 */
async function refreshAfterEdit(item?: ShotItem | null) {
  if (item) delete thumbs.value[item.id]
  await ensureThumbs()
}

async function pinItem(item: ShotItem) {
  try {
    const res = await store.get(item.id)
    await shellPinShow(item.name, res.dataUrl, item.width, item.height)
    await store.setPinned(item.id, true)
    store.flash('info', `已钉图：${item.name}`)
  } catch (e) {
    store.flash('error', `钉图失败：${String((e as { message?: string })?.message ?? e)}`)
  }
}

async function openFolder(item: ShotItem) {
  try {
    await revealPath(item.path || (await store.dataDir()) + '/' + item.relPath)
  } catch (e) {
    store.flash('error', `打开目录失败：${String((e as { message?: string })?.message ?? e)}`)
  }
}

async function openDataDir() {
  try {
    await revealPath(await store.dataDir())
  } catch (e) {
    store.flash('error', String((e as { message?: string })?.message ?? e))
  }
}

function askDelete(item: ShotItem) {
  deleteTarget.value = item
}

async function confirmDelete() {
  if (!deleteTarget.value) return
  deleting.value = true
  try {
    const id = deleteTarget.value.id
    await store.remove(id)
    delete thumbs.value[id]
    deleteTarget.value = null
    store.flash('info', '已删除截图')
  } catch (e) {
    store.flash('error', `删除失败：${String((e as { message?: string })?.message ?? e)}`)
  } finally {
    deleting.value = false
  }
}

function startRename(item: ShotItem) {
  renameTarget.value = item
  renameValue.value = item.name
}

async function confirmRename() {
  if (!renameTarget.value || !renameValue.value.trim()) return
  renaming.value = true
  try {
    await store.rename(renameTarget.value.id, renameValue.value.trim())
    renameTarget.value = null
  } catch (e) {
    store.flash('error', `重命名失败：${String((e as { message?: string })?.message ?? e)}`)
  } finally {
    renaming.value = false
  }
}

async function onEditorSaved(item: ShotItem) {
  editing.value = null
  await refreshAfterEdit(item)
}

async function onEditorPin() {
  const item = editing.value?.item
  editing.value = null
  await refreshAfterEdit(item)
}

async function onImportAsNew(dataUrl: string, name: string) {
  try {
    await store.importDataUrl(dataUrl, name)
    editing.value = null
    store.flash('info', '已另存为新截图')
  } catch (e) {
    store.flash('error', `另存失败：${String((e as { message?: string })?.message ?? e)}`)
  }
}

async function handleRouteQuery() {
  const q = route.query
  if (q.capture === '1') {
    await router.replace({ path: '/screenshot' })
    await startCapture()
  } else if (typeof q.select === 'string') {
    const hit = store.items.find((i) => i.id === q.select)
    if (hit) await openEditor(hit)
  }
}

onMounted(async () => {
  await store.load()
  await handleRouteQuery()
})

// 全局截图热键在截图页内再次按下时，组件不会重新挂载，靠 query 变化触发
watch(() => route.fullPath, () => void handleRouteQuery())
</script>

<template>
  <div class="shot-page">
    <PageHeader title="截图" back-label="工作台" @back="router.push('/')">
      <template #actions>
        <button class="btn ghost" type="button" @click="importImage">导入图片</button>
        <button class="btn ghost" type="button" @click="openDataDir">打开目录</button>
        <button class="btn primary" type="button" :disabled="busy" @click="startCapture">
          {{ busy ? '截图中…' : '新建截图' }}
        </button>
      </template>
    </PageHeader>

    <div v-if="store.notice" class="notice" :class="store.noticeTone">
      <span>{{ store.notice }}</span>
      <button type="button" @click="store.clearNotice()">✕</button>
    </div>

    <div class="shot-body">
      <!-- 左侧：按日期分类 -->
      <aside class="side">
        <button class="side-item" :class="{ active: activeDay === 'all' }" type="button" @click="activeDay = 'all'">
          <span>全部截图</span><span class="cnt">{{ store.total }}</span>
        </button>
        <button class="side-item" :class="{ active: activeDay === 'today' }" type="button" @click="activeDay = 'today'">
          <span>今天</span><span class="cnt">{{ store.days.find((d) => d.day === today())?.count ?? 0 }}</span>
        </button>
        <button class="side-item" :class="{ active: activeDay === 'pinned' }" type="button" @click="activeDay = 'pinned'">
          <span>已钉图</span><span class="cnt">{{ store.pinnedCount }}</span>
        </button>
        <div class="side-title">按日期</div>
        <button
          v-for="d in store.days"
          :key="d.day"
          class="side-item"
          :class="{ active: activeDay === d.day }"
          type="button"
          @click="activeDay = d.day"
        >
          <span>{{ dayLabel(d.day) }}</span><span class="cnt">{{ d.count }}</span>
        </button>
        <p class="side-tip">全局快捷键 {{ hotkey }} 随时截图<br />冻结画面遮罩选区 → 确定 → 标注<br />Esc 随时退出截图模式<br />首次在 macOS 使用需授予「屏幕录制」权限</p>
      </aside>

      <!-- 右侧：历史网格 -->
      <section class="main">
        <div class="toolbar">
          <input v-model="search" class="search" type="text" placeholder="搜索截图名称 / 日期" spellcheck="false" />
          <span class="spacer" />
          <span class="meta">{{ filtered.length }} 张 · {{ sizeOf(filteredBytes) }}</span>
        </div>

        <div v-if="store.loading && !store.items.length" class="empty">加载中…</div>
        <div v-else-if="!filtered.length" class="empty">
          <div>还没有符合条件的截图</div>
          <button class="btn primary" type="button" @click="startCapture">立即截一张</button>
        </div>

        <div v-else class="groups">
          <div v-for="[day, items] in grouped" :key="day" class="group">
            <div class="group-head">
              <b>{{ dayLabel(day) }}</b>
              <span>{{ day }} · {{ items.length }} 张</span>
            </div>
            <div class="grid">
              <div v-for="it in items" :key="it.id" class="card" @dblclick="openEditor(it)">
                <div class="thumb" @click="openEditor(it)">
                  <img v-if="thumbs[it.id]" :src="thumbs[it.id]" :alt="it.name" loading="lazy" />
                  <div v-else class="thumb-ph">…</div>
                  <span v-if="it.pinned" class="pin-badge">已钉</span>
                </div>
                <div class="card-body">
                  <div class="card-name" :title="it.name">{{ it.name }}</div>
                  <div class="card-meta">{{ timeOf(it.createdAt) }} · {{ it.width }}×{{ it.height }} · {{ sizeOf(it.bytes) }}</div>
                  <div class="card-actions">
                    <button type="button" @click="openEditor(it)">标注</button>
                    <button type="button" @click="pinItem(it)">钉图</button>
                    <button type="button" @click="startRename(it)">重命名</button>
                    <button type="button" @click="openFolder(it)">目录</button>
                    <button class="danger" type="button" @click="askDelete(it)">删除</button>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>
    </div>

    <!-- 标注编辑器 -->
    <ShotEditor
      v-if="editing"
      :data-url="editing.dataUrl"
      :item="editing.item"
      :initial-annotations="editing.annotations"
      :initial-crop="editing.crop"
      @close="editing = null"
      @saved="onEditorSaved"
      @pin="onEditorPin"
      @import-as-new="onImportAsNew"
    />

    <ConfirmDialog
      :open="!!deleteTarget"
      title="删除截图"
      :description="`将永久删除「${deleteTarget?.name ?? ''}」及其 PNG 文件，无法恢复。`"
      confirm-text="删除"
      danger
      :busy="deleting"
      @cancel="deleteTarget = null"
      @confirm="confirmDelete"
    />

    <Modal :open="!!renameTarget" title="重命名截图" @close="renameTarget = null">
      <input v-model="renameValue" class="rename-input" type="text" spellcheck="false" @keydown.enter.prevent="confirmRename" />
      <template #foot>
        <button class="btn ghost" type="button" @click="renameTarget = null">取消</button>
        <button class="btn primary" type="button" :disabled="renaming || !renameValue.trim()" @click="confirmRename">
          保存
        </button>
      </template>
    </Modal>
  </div>
</template>

<style scoped>
.shot-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  height: 100%;
}
.notice {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-size: 12px;
}
.notice.error {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.notice button {
  border: none;
  background: transparent;
  color: inherit;
  cursor: pointer;
}
.shot-body {
  display: flex;
  gap: 20px;
  flex: 1;
  min-height: 0;
}
.side {
  width: 208px;
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding-right: 12px;
  border-right: 1px solid var(--ck-line);
  overflow: auto;
}
.side-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 32px;
  padding: 0 10px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 12px;
  font-family: var(--ck-font);
  text-align: left;
  cursor: pointer;
}
.side-item:hover {
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
}
.side-item.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 600;
}
.cnt {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.side-title {
  margin: 12px 10px 4px;
  font-size: 10px;
  letter-spacing: 0.06em;
  color: var(--ck-on-surface-3);
}
.side-tip {
  margin: auto 10px 8px;
  font-size: 10px;
  line-height: 17px;
  color: var(--ck-on-surface-3);
}
.main {
  flex: 1;
  min-width: 0;
  overflow: auto;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.toolbar {
  display: flex;
  align-items: center;
  gap: 12px;
}
.search {
  width: 280px;
  height: 32px;
  padding: 0 10px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  font-size: 12px;
  outline: none;
}
.search:focus {
  border-color: var(--ck-accent);
}
.spacer {
  flex: 1;
}
.meta {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.empty {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 14px;
  padding: 72px 0;
  font-size: 13px;
  color: var(--ck-on-surface-3);
}
.groups {
  display: flex;
  flex-direction: column;
  gap: 20px;
}
.group-head {
  display: flex;
  align-items: baseline;
  gap: 10px;
  padding-bottom: 8px;
  border-bottom: 1px solid var(--ck-line);
  margin-bottom: 12px;
  font-size: 13px;
}
.group-head span {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(224px, 1fr));
  gap: 14px;
}
.card {
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  overflow: hidden;
  box-shadow: var(--ck-shadow-e1);
}
.thumb {
  height: 132px;
  background: var(--ck-panel-sunken);
  display: grid;
  place-items: center;
  position: relative;
  cursor: pointer;
  overflow: hidden;
}
.thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.thumb-ph {
  color: var(--ck-on-surface-3);
  font-size: 16px;
}
.pin-badge {
  position: absolute;
  top: 8px;
  right: 8px;
  padding: 2px 7px;
  border-radius: 6px;
  background: var(--ck-accent);
  color: var(--ck-accent-contrast);
  font-size: 10px;
}
.card-body {
  padding: 9px 11px 10px;
}
.card-name {
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.card-meta {
  margin-top: 3px;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.card-actions {
  display: flex;
  gap: 4px;
  margin-top: 8px;
  padding-top: 7px;
  border-top: 1px solid var(--ck-line);
}
.card-actions button {
  flex: 1;
  height: 24px;
  border: none;
  border-radius: 6px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 11px;
  font-family: var(--ck-font);
  cursor: pointer;
  padding: 0 2px;
}
.card-actions button:hover {
  color: var(--ck-accent);
  background: var(--ck-accent-soft);
}
.card-actions button.danger:hover {
  color: var(--ck-danger);
  background: var(--ck-danger-soft);
}
.rename-input {
  width: 100%;
  height: 32px;
  padding: 0 10px;
  border: 1px solid var(--ck-line);
  border-radius: 8px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  outline: none;
}
.rename-input:focus {
  border-color: var(--ck-accent);
}
</style>
