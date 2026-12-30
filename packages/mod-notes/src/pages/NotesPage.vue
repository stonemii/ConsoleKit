<script setup lang="ts">
/**
 * 记事本页：左「多级分类树」+ 中「笔记列表」+ 右「Markdown 编辑器」。
 * 视图模式：源码（纯编辑）/ 实时预览（编辑 + 渲染并排）/ 阅读（纯渲染）。
 * 分类任意层级（parent_id），删除分类只迁移笔记不删笔记。
 */
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { ConfirmDialog, Modal, PageHeader } from '@ck/ui'
import { ALL_CAT, useNotesStore, type CategoryRow, type CategoryTreeNode, type ViewMode } from '../store'
import { excerptOf, renderMarkdown } from '../markdown'
import { syncPaletteCache } from '../index'

const store = useNotesStore()

const draftTitle = ref('')
const draftContent = ref('')
const saveState = ref('已保存')
let saveTimer: number | undefined

const VIEW_MODES: Array<{ id: ViewMode; label: string; hint: string }> = [
  { id: 'source', label: '源码', hint: '纯 Markdown 源码编辑' },
  { id: 'split', label: '实时预览', hint: '左侧编辑、右侧实时渲染' },
  { id: 'read', label: '阅读', hint: '沉浸阅读渲染结果' },
]

const renderedHtml = computed(() => renderMarkdown(draftContent.value))
const wordCount = computed(() => {
  const t = draftContent.value.replace(/\s+/g, '')
  return t.length
})

function formatTime(ts: number): string {
  if (!ts) return ''
  const d = new Date(ts)
  const p = (n: number) => String(n).padStart(2, '0')
  const now = new Date()
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate()
  return sameDay
    ? `${p(d.getHours())}:${p(d.getMinutes())}`
    : `${p(d.getMonth() + 1)}-${p(d.getDate())}`
}

async function saveNow() {
  if (saveTimer !== undefined) {
    clearTimeout(saveTimer)
    saveTimer = undefined
  }
  const id = store.activeNoteId
  const n = store.activeNote
  if (!id || !n) return
  if (n.title === draftTitle.value && n.content === draftContent.value) {
    saveState.value = '已保存'
    return
  }
  saveState.value = '保存中…'
  try {
    await store.updateNote(id, { title: draftTitle.value, content: draftContent.value })
    saveState.value = '已保存 · ' + formatTime(Date.now())
    syncPaletteCache(store.notes)
  } catch {
    saveState.value = '保存失败'
  }
}

function scheduleSave() {
  saveState.value = '未保存…'
  if (saveTimer !== undefined) clearTimeout(saveTimer)
  saveTimer = window.setTimeout(() => {
    void saveNow()
  }, 500)
}

function syncDraft() {
  const n = store.activeNote
  draftTitle.value = n?.title ?? ''
  draftContent.value = n?.content ?? ''
  saveState.value = '已保存'
}

// 切换笔记前由调用方显式 await saveNow()，这里只负责把草稿同步到新选中的笔记
watch(() => store.activeNoteId, syncDraft)

onMounted(async () => {
  try {
    await store.load()
    syncDraft()
    syncPaletteCache(store.notes)
  } catch {
    /* 非 Tauri 预览环境没有 IPC，保持空态即可 */
  }
})

onBeforeUnmount(() => {
  void saveNow()
})

async function pickNote(id: string) {
  if (id === store.activeNoteId) return
  await saveNow()
  store.selectNote(id)
  syncDraft()
}

async function newNote() {
  await saveNow()
  const n = await store.createNote()
  syncDraft()
  syncPaletteCache(store.notes)
  void n
}

async function deleteCurrentNote() {
  const id = store.activeNoteId
  if (!id) return
  await saveNow()
  await store.deleteNote(id)
  syncDraft()
  syncPaletteCache(store.notes)
  delNoteOpen.value = false
}

/* ---- 分类树 ---- */
interface FlatCat {
  id: string
  name: string
  parentId: string
  depth: number
  count: number
  total: number
  hasChildren: boolean
}

const flatTree = computed<FlatCat[]>(() => {
  const out: FlatCat[] = []
  const walk = (nodes: CategoryTreeNode[]) => {
    for (const n of nodes) {
      out.push({
        id: n.id,
        name: n.name,
        parentId: n.parentId,
        depth: n.depth,
        count: n.count,
        total: n.total,
        hasChildren: n.children.length > 0,
      })
      if (!store.isCollapsed(n.id)) walk(n.children)
    }
  }
  walk(store.categoryTree)
  return out
})

function catFullName(id: string): string {
  const map = new Map(store.categories.map((c) => [c.id, c]))
  const parts: string[] = []
  let cur = id
  for (let i = 0; i < 16 && cur; i++) {
    const c = map.get(cur)
    if (!c) break
    parts.unshift(c.name)
    cur = c.parentId
  }
  return parts.join(' › ') || '未分类'
}

const catOptions = computed(() => [
  { id: '', name: '未分类' },
  ...store.categories.map((c) => ({ id: c.id, name: catFullName(c.id) })),
])

async function onSelectCategory(id: string) {
  await saveNow()
  store.selectCategory(id)
  syncDraft()
}

/* ---- 分类新增/编辑弹窗 ---- */
const catOpen = ref(false)
const catForm = reactive({ id: '', name: '', parentId: '' })
const catError = ref('')

function openCatDialog(cat?: CategoryRow, parentId = '') {
  catForm.id = cat?.id ?? ''
  catForm.name = cat?.name ?? ''
  catForm.parentId = cat ? cat.parentId : parentId
  catError.value = ''
  catOpen.value = true
}

/** 上级分类候选：排除自身与自己的下级，防循环 */
const parentOptions = computed(() => {
  const exclude = new Set<string>()
  if (catForm.id) {
    exclude.add(catForm.id)
    let changed = true
    while (changed) {
      changed = false
      for (const c of store.categories) {
        if (c.parentId && exclude.has(c.parentId) && !exclude.has(c.id)) {
          exclude.add(c.id)
          changed = true
        }
      }
    }
  }
  return [{ id: '', name: '顶层分类' }].concat(
    store.categories
      .filter((c) => !exclude.has(c.id))
      .map((c) => ({ id: c.id, name: catFullName(c.id) }))
  )
})

async function submitCat() {
  const name = catForm.name.trim()
  if (!name) {
    catError.value = '请输入分类名称'
    return
  }
  try {
    await store.saveCategory({
      id: catForm.id || undefined,
      name,
      parentId: catForm.parentId,
    })
    catOpen.value = false
  } catch (e) {
    catError.value = String(e).replace('module error:', '').trim()
  }
}

/* ---- 删除确认 ---- */
const delCatOpen = ref(false)
const delCatTarget = ref<CategoryRow | null>(null)
const delNoteOpen = ref(false)
const deleting = ref(false)

function openDelCat(c: CategoryRow) {
  delCatTarget.value = c
  delCatOpen.value = true
}

async function confirmDelCat() {
  if (!delCatTarget.value || deleting.value) return
  deleting.value = true
  try {
    await store.deleteCategory(delCatTarget.value.id)
    delCatOpen.value = false
    delCatTarget.value = null
  } finally {
    deleting.value = false
  }
}

const noteCategory = computed({
  get: () => store.activeNote?.categoryId ?? '',
  set: async (v: string) => {
    if (!store.activeNote) return
    await saveNow()
    await store.updateNote(store.activeNote.id, { categoryId: v })
    syncPaletteCache(store.notes)
  },
})
</script>

<template>
  <div class="notes-page">
    <PageHeader title="记事本" :count="`${store.notes.length} 篇笔记`">
      <template #actions>
        <button class="btn primary" type="button" @click="newNote">＋ 新建笔记</button>
      </template>
    </PageHeader>

    <div class="notes-grid">
      <!-- 左：多级分类树 -->
      <aside class="cat-pane">
        <div class="pane-head">
          <span>分类</span>
          <button class="icon-btn" type="button" title="新建一级分类" @click="openCatDialog()">＋</button>
        </div>
        <div class="cat-tree">
          <div
            class="cat-row"
            :class="{ on: store.activeCategoryId === ALL_CAT }"
            @click="onSelectCategory(ALL_CAT)"
          >
            <span class="cat-empty-indent" />
            <span class="cat-icon">▤</span>
            <span class="cat-name">全部笔记</span>
            <span class="cat-num">{{ store.notes.length }}</span>
          </div>
          <div
            class="cat-row"
            :class="{ on: store.activeCategoryId === '' }"
            @click="onSelectCategory('')"
          >
            <span class="cat-empty-indent" />
            <span class="cat-icon">◇</span>
            <span class="cat-name">未分类</span>
            <span class="cat-num">{{ store.notes.filter((n) => !n.categoryId).length }}</span>
          </div>

          <div class="cat-divider" />

          <div
            v-for="c in flatTree"
            :key="c.id"
            class="cat-row"
            :class="{ on: store.activeCategoryId === c.id }"
            :style="{ '--depth': c.depth }"
            @click="onSelectCategory(c.id)"
          >
            <button
              v-if="c.hasChildren"
              class="tree-toggle"
              type="button"
              :title="store.isCollapsed(c.id) ? '展开下级' : '收起下级'"
              @click.stop="store.toggleCollapse(c.id)"
            >{{ store.isCollapsed(c.id) ? '▸' : '▾' }}</button>
            <span v-else class="tree-toggle leaf">·</span>
            <span class="cat-icon">{{ c.hasChildren ? '▣' : '▢' }}</span>
            <span class="cat-name" :title="catFullName(c.id)">{{ c.name }}</span>
            <span class="cat-num">{{ c.total }}</span>
            <span class="cat-acts">
              <button class="mini" type="button" title="新建下级分类" @click.stop="openCatDialog(undefined, c.id)">＋</button>
              <button class="mini" type="button" title="重命名 / 调整上级" @click.stop="openCatDialog(store.categories.find((x) => x.id === c.id))">✎</button>
              <button class="mini danger" type="button" title="删除分类" @click.stop="openDelCat(store.categories.find((x) => x.id === c.id)!)">✕</button>
            </span>
          </div>
          <div v-if="!flatTree.length" class="cat-hint">还没有分类，点右上角 ＋ 新建</div>
        </div>
      </aside>

      <!-- 中：笔记列表 -->
      <section class="list-pane">
        <div class="list-head">
          <input v-model="store.search" class="search" type="search" placeholder="搜索标题或正文…" />
          <span class="list-count">{{ store.visibleNotes.length }} 篇</span>
        </div>
        <div class="note-list">
          <div
            v-for="n in store.visibleNotes"
            :key="n.id"
            class="note-item"
            :class="{ on: n.id === store.activeNoteId }"
            @click="pickNote(n.id)"
          >
            <div class="ni-top">
              <b>{{ n.title || '(无标题)' }}</b>
              <span class="ni-time">{{ formatTime(n.updatedAt) }}</span>
            </div>
            <div class="ni-excerpt">{{ excerptOf(n.content) || '空白笔记' }}</div>
            <div v-if="n.categoryId" class="ni-cat">{{ catFullName(n.categoryId) }}</div>
          </div>
          <div v-if="!store.visibleNotes.length" class="list-empty">
            {{ store.search ? '没有匹配的笔记' : '这个分类下还没有笔记' }}
          </div>
        </div>
      </section>

      <!-- 右：编辑 / 预览 / 阅读 -->
      <main class="editor-pane">
        <div class="editor-bar">
          <div class="view-tabs">
            <button
              v-for="m in VIEW_MODES"
              :key="m.id"
              class="view-tab"
              :class="{ on: store.viewMode === m.id }"
              type="button"
              :title="m.hint"
              @click="store.viewMode = m.id"
            >{{ m.label }}</button>
          </div>
          <div class="bar-right">
            <select v-if="store.activeNote" v-model="noteCategory" class="cat-select" title="所属分类">
              <option v-for="o in catOptions" :key="o.id" :value="o.id">{{ o.name }}</option>
            </select>
            <span class="save-state">{{ saveState }}</span>
            <button
              v-if="store.activeNote"
              class="icon-btn danger"
              type="button"
              title="删除这篇笔记"
              @click="delNoteOpen = true"
            >✕</button>
          </div>
        </div>

        <template v-if="store.activeNote">
          <input
            v-if="store.viewMode !== 'read'"
            v-model="draftTitle"
            class="note-title"
            type="text"
            placeholder="笔记标题…"
            @input="scheduleSave"
          />
          <div v-else class="note-title-read">{{ draftTitle || '(无标题)' }}</div>

          <div class="edit-area" :class="`mode-${store.viewMode}`">
            <textarea
              v-if="store.viewMode !== 'read'"
              v-model="draftContent"
              class="md-source"
              spellcheck="false"
              placeholder="用 Markdown 开始记录…（Ctrl+S 立即保存）"
              @input="scheduleSave"
              @keydown.ctrl.s.prevent="saveNow"
              @keydown.meta.s.prevent="saveNow"
            />
            <div v-if="store.viewMode !== 'source'" class="md-preview md-body" v-html="renderedHtml" />
          </div>
          <div class="editor-foot">
            <span>{{ wordCount }} 字</span>
            <span>自动保存 · Ctrl+S 立即保存 · 支持标题 / 列表 / 表格 / 代码 / 引用 / 任务清单</span>
          </div>
        </template>
        <div v-else class="editor-empty">
          <div class="ee-title">选一篇笔记，或点「＋ 新建笔记」</div>
          <div class="ee-sub">源码、实时预览、阅读三种视图随时切换</div>
        </div>
      </main>
    </div>

    <!-- 分类编辑 -->
    <Modal :open="catOpen" :title="catForm.id ? '编辑分类' : '新建分类'" @close="catOpen = false">
      <div class="form-row">
        <label>分类名称</label>
        <input v-model="catForm.name" type="text" maxlength="80" placeholder="例如：工作 / 项目 / 周报" @keydown.enter="submitCat" />
      </div>
      <div class="form-row">
        <label>上级分类</label>
        <select v-model="catForm.parentId">
          <option v-for="o in parentOptions" :key="o.id" :value="o.id">{{ o.name }}</option>
        </select>
      </div>
      <p v-if="catError" class="form-err">{{ catError }}</p>
      <p class="form-hint">支持任意多级分类；删除分类时笔记会移到上级分类，不会丢失。</p>
      <template #foot>
        <button class="btn ghost" type="button" @click="catOpen = false">取消</button>
        <button class="btn primary" type="button" @click="submitCat">保存</button>
      </template>
    </Modal>

    <ConfirmDialog
      :open="delCatOpen"
      title="删除分类"
      :description="`将删除「${delCatTarget?.name ?? ''}」及其所有下级分类；分类内的笔记会移到上级（或变为未分类），不会被删除。`"
      :busy="deleting"
      danger
      confirm-text="删除分类"
      @confirm="confirmDelCat"
      @cancel="delCatOpen = false"
    />
    <ConfirmDialog
      :open="delNoteOpen"
      title="删除笔记"
      :description="`将永久删除「${store.activeNote?.title || '(无标题)'}」，此操作不可恢复。`"
      danger
      confirm-text="删除笔记"
      @confirm="deleteCurrentNote"
      @cancel="delNoteOpen = false"
    />
  </div>
</template>

<style scoped>
.notes-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  width: 100%;
  height: 100%;
  min-height: 0;
  font-size: 13px;
}
.notes-grid {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: 216px 264px minmax(0, 1fr);
  gap: 10px;
}
.cat-pane,
.list-pane,
.editor-pane {
  min-height: 0;
  display: flex;
  flex-direction: column;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel-glass);
  border: 1px solid var(--ck-line);
  box-shadow: var(--ck-glass-shadow);
  overflow: hidden;
}
.pane-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 36px;
  padding: 0 10px 0 12px;
  border-bottom: 1px solid var(--ck-line);
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.4px;
  color: var(--ck-on-surface-2);
}
.icon-btn {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-2);
  width: 24px;
  height: 24px;
  border-radius: var(--ck-radius-s);
  cursor: pointer;
  font-size: 13px;
}
.icon-btn:hover {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.icon-btn.danger:hover {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.cat-tree {
  flex: 1;
  overflow-y: auto;
  padding: 6px 6px 12px;
}
.cat-row {
  display: flex;
  align-items: center;
  gap: 5px;
  height: 30px;
  padding-left: calc(6px + var(--depth, 0) * 14px);
  padding-right: 4px;
  border-radius: var(--ck-radius-s);
  cursor: pointer;
  color: var(--ck-on-surface-2);
  user-select: none;
}
.cat-row:hover {
  background: var(--ck-panel-hover);
  color: var(--ck-on-surface);
}
.cat-row.on {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 600;
}
.cat-empty-indent,
.tree-toggle {
  width: 14px;
  flex: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  color: var(--ck-on-surface-3);
  font-size: 10px;
}
.tree-toggle {
  border: none;
  background: transparent;
  height: 18px;
  border-radius: 3px;
  cursor: pointer;
  padding: 0;
}
.tree-toggle:hover {
  background: var(--ck-panel-sunken);
  color: var(--ck-accent);
}
.tree-toggle.leaf {
  cursor: default;
  opacity: 0.45;
}
.cat-icon {
  font-size: 11px;
  flex: none;
  opacity: 0.7;
}
.cat-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
}
.cat-num {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  font-variant-numeric: tabular-nums;
}
.cat-acts {
  display: none;
  gap: 1px;
  flex: none;
}
.cat-row:hover .cat-acts {
  display: flex;
}
.cat-row:hover .cat-num {
  display: none;
}
.mini {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  width: 18px;
  height: 18px;
  border-radius: 3px;
  cursor: pointer;
  font-size: 10px;
  padding: 0;
}
.mini:hover {
  background: var(--ck-panel);
  color: var(--ck-accent);
}
.mini.danger:hover {
  color: var(--ck-danger);
}
.cat-divider {
  height: 1px;
  margin: 6px 8px;
  background: var(--ck-line);
}
.cat-hint {
  padding: 12px 10px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  line-height: 18px;
}

/* 中栏 */
.list-head {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  border-bottom: 1px solid var(--ck-line);
}
.search {
  flex: 1;
  min-width: 0;
  height: 28px;
  padding: 0 9px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  font-family: var(--ck-font);
  outline: none;
}
.search:focus {
  border-color: var(--ck-accent);
  box-shadow: var(--ck-focus-ring);
}
.list-count {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}
.note-list {
  flex: 1;
  overflow-y: auto;
  padding: 6px;
}
.note-item {
  padding: 9px 10px;
  border-radius: var(--ck-radius-m);
  cursor: pointer;
  border: 1px solid transparent;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.note-item:hover {
  background: var(--ck-panel-hover);
}
.note-item.on {
  background: var(--ck-accent-soft);
  border-color: color-mix(in srgb, var(--ck-accent) 28%, transparent);
}
.ni-top {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 6px;
}
.ni-top b {
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ni-time {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  flex: none;
}
.ni-excerpt {
  font-size: 11px;
  color: var(--ck-on-surface-2);
  line-height: 16px;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.ni-cat {
  font-size: 10px;
  color: var(--ck-accent);
  opacity: 0.85;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.list-empty,
.editor-empty {
  padding: 28px 16px;
  text-align: center;
  color: var(--ck-on-surface-3);
  font-size: 12px;
}

/* 右栏 */
.editor-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  height: 42px;
  padding: 0 10px;
  border-bottom: 1px solid var(--ck-line);
  flex: none;
}
.view-tabs {
  display: inline-flex;
  gap: 2px;
  padding: 2px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
}
.view-tab {
  border: none;
  background: transparent;
  color: var(--ck-on-surface-2);
  height: 26px;
  padding: 0 11px;
  border-radius: var(--ck-radius-s);
  font-size: 12px;
  font-family: var(--ck-font);
  cursor: pointer;
  white-space: nowrap;
}
.view-tab:hover {
  color: var(--ck-on-surface);
}
.view-tab.on {
  background: var(--ck-panel);
  color: var(--ck-accent);
  font-weight: 600;
  box-shadow: var(--ck-shadow-e1);
}
.bar-right {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.cat-select {
  max-width: 180px;
  height: 26px;
  padding: 0 6px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 11px;
  font-family: var(--ck-font);
  outline: none;
}
.save-state {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  white-space: nowrap;
}
.note-title,
.note-title-read {
  flex: none;
  height: 40px;
  padding: 0 18px;
  border: none;
  border-bottom: 1px solid var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 18px;
  font-weight: 600;
  font-family: var(--ck-font);
  outline: none;
}
.note-title::placeholder {
  color: var(--ck-on-surface-3);
  font-weight: 400;
}
.note-title-read {
  display: flex;
  align-items: center;
}
.edit-area {
  flex: 1;
  min-height: 0;
  display: flex;
  overflow: hidden;
}
.md-source {
  flex: 1;
  min-width: 0;
  height: 100%;
  resize: none;
  border: none;
  outline: none;
  padding: 16px 18px;
  background: transparent;
  color: var(--ck-on-surface);
  font-family: var(--ck-mono);
  font-size: 13px;
  line-height: 1.75;
  tab-size: 2;
}
.md-preview {
  flex: 1;
  min-width: 0;
  height: 100%;
  overflow-y: auto;
  padding: 16px 22px;
}
.mode-split .md-source {
  border-right: 1px solid var(--ck-line);
}
.mode-read .md-preview {
  padding: 26px 48px;
  max-width: 920px;
  margin: 0 auto;
}
.editor-foot {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  height: 28px;
  padding: 0 14px;
  border-top: 1px solid var(--ck-line);
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.editor-empty {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
}
.ee-title {
  font-size: 14px;
  color: var(--ck-on-surface-2);
}
.ee-sub {
  font-size: 11px;
}

/* Markdown 渲染样式（跟随模块强调色） */
.md-body {
  color: var(--ck-on-surface);
  font-size: 13px;
  line-height: 1.75;
  word-break: break-word;
}
.md-body :deep(h1),
.md-body :deep(h2),
.md-body :deep(h3),
.md-body :deep(h4),
.md-body :deep(h5),
.md-body :deep(h6) {
  margin: 18px 0 8px;
  font-weight: 600;
  line-height: 1.35;
  color: var(--ck-on-surface);
}
.md-body :deep(h1) { font-size: 22px; padding-bottom: 6px; border-bottom: 1px solid var(--ck-line); }
.md-body :deep(h2) { font-size: 18px; padding-bottom: 4px; border-bottom: 1px solid var(--ck-line); }
.md-body :deep(h3) { font-size: 15px; }
.md-body :deep(h4) { font-size: 14px; color: var(--ck-accent); }
.md-body :deep(p) { margin: 8px 0; }
.md-body :deep(a) { color: var(--ck-accent); text-decoration: underline; text-underline-offset: 2px; }
.md-body :deep(img) { max-width: 100%; border-radius: var(--ck-radius-s); }
.md-body :deep(ul),
.md-body :deep(ol) { margin: 8px 0; padding-left: 22px; }
.md-body :deep(li) { margin: 3px 0; }
.md-body :deep(li > input[type='checkbox']) { margin-right: 6px; accent-color: var(--ck-accent); }
.md-body :deep(blockquote) {
  margin: 10px 0;
  padding: 4px 12px;
  border-left: 3px solid var(--ck-accent);
  background: var(--ck-accent-soft);
  border-radius: 0 var(--ck-radius-s) var(--ck-radius-s) 0;
  color: var(--ck-on-surface-2);
}
.md-body :deep(blockquote p) { margin: 4px 0; }
.md-body :deep(code) {
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--ck-panel-sunken);
  color: var(--ck-accent);
  font-family: var(--ck-mono);
  font-size: 0.9em;
}
.md-body :deep(.md-code) {
  margin: 10px 0;
  padding: 12px 14px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  border: 1px solid var(--ck-line);
  overflow-x: auto;
}
.md-body :deep(.md-code code) {
  padding: 0;
  background: transparent;
  color: var(--ck-on-surface);
  font-size: 12px;
  line-height: 1.6;
}
.md-body :deep(.md-table) {
  width: 100%;
  border-collapse: collapse;
  margin: 10px 0;
  font-size: 12px;
}
.md-body :deep(.md-table th),
.md-body :deep(.md-table td) {
  border: 1px solid var(--ck-line);
  padding: 6px 10px;
  text-align: left;
}
.md-body :deep(.md-table th) {
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-weight: 600;
}
.md-body :deep(hr) {
  border: none;
  border-top: 1px solid var(--ck-line-strong);
  margin: 16px 0;
}

/* 表单 */
.form-row {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-bottom: 12px;
}
.form-row label {
  font-size: 11px;
  color: var(--ck-on-surface-2);
}
.form-row input,
.form-row select {
  height: 32px;
  padding: 0 9px;
  border: 1px solid var(--ck-line-strong);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  font-family: var(--ck-font);
  outline: none;
}
.form-row input:focus,
.form-row select:focus {
  border-color: var(--ck-accent);
  box-shadow: var(--ck-focus-ring);
}
.form-err {
  margin: 0 0 8px;
  font-size: 11px;
  color: var(--ck-danger);
}
.form-hint {
  margin: 4px 0 0;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  line-height: 17px;
}
</style>
