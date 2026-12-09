<script setup lang="ts">
/**
 * M-01 MOD 管理（v1 首版：赛博朋克 2077，M1 里程碑）。
 *
 * 本屏只做「分类 / 顺序 / 空占位 / 设置」。装文件、部署、冲突、archive 解析在后续里程碑，
 * 所以列表里的「覆盖 / 被覆盖」暂时是 0，UI 结构先按最终形态摆好。
 *
 * 优先级语义与引擎一致：**数字小 = 靠前 = 优先**（CP2077 先加载者胜）。
 */
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { PageHeader, Skeleton } from '@ck/ui'
import { useModsStore, type ModRow } from '../store'

const router = useRouter()
const store = useModsStore()

const activeCat = ref<string>('all')
const selectedId = ref('')
const settingsOpen = ref(false)
const form = ref({ gameDir: '', modsDir: '', installKind: 'hardlink' as 'hardlink' | 'copy' })
const newEmptyName = ref('')
const catDraft = ref('')

const selected = computed<ModRow | null>(
  () => store.items.find((it) => it.id === selectedId.value) ?? null
)

/** 模板里在箭头函数内部读 selected 会丢空值收窄，先算好 */
const selectedCategoryName = computed(() => {
  const it = selected.value
  if (!it) return '未分类'
  return store.categories.find((c) => c.id === it.categoryId)?.name ?? '未分类'
})

const filtered = computed(() => {
  if (activeCat.value === 'all') return store.items
  if (activeCat.value === '') return store.items.filter((it) => !it.categoryId)
  return store.items.filter((it) => it.categoryId === activeCat.value)
})

onMounted(async () => {
  await store.load()
  if (store.items.length) selectedId.value = store.items[0].id
  syncForm()
})

function syncForm() {
  const s = store.settings
  form.value = {
    gameDir: s?.gameDir ?? '',
    modsDir: s?.modsDir ?? '',
    installKind: s?.installKind ?? 'hardlink',
  }
}

function openSettings() {
  syncForm()
  settingsOpen.value = true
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

async function createEmpty() {
  const name = newEmptyName.value.trim()
  if (!name) return
  try {
    const r = await store.createEmpty(name, activeCat.value === 'all' ? null : activeCat.value)
    newEmptyName.value = ''
    selectedId.value = r.id
    store.flash('info', '已创建空 MOD（0 文件，用于占位）')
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
    if (activeCat.value === id) activeCat.value = 'all'
    store.flash('info', `分类已删除，${r.movedToUncategorized} 个 MOD 移到未分类`)
  } catch (e) {
    store.flash('error', String(e))
  }
}

/** 上移/下移：改的是全局优先级（跨分类也生效），拖拽在 M2 补 */
async function move(id: string, dir: -1 | 1) {
  const ids = store.items.map((it) => it.id)
  const i = ids.indexOf(id)
  const j = i + dir
  if (i < 0 || j < 0 || j >= ids.length) return
  const next = [...ids]
  ;[next[i], next[j]] = [next[j], next[i]]
  try {
    await store.reorder(next)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function toggle(it: ModRow) {
  try {
    await store.setEnabled(it.id, !it.enabled)
  } catch (e) {
    store.flash('error', String(e))
  }
}

async function remove(it: ModRow | null) {
  if (!it) return
  try {
    await store.remove(it.id)
    if (selectedId.value === it.id) selectedId.value = store.items[0]?.id ?? ''
    store.flash('info', '已删除')
  } catch (e) {
    store.flash('error', String(e))
  }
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
    <PageHeader
      title="MOD 管理"
      :count="`${store.counts.mods} 个 · 启用 ${store.counts.enabled} · 赛博朋克 2077`"
      back-label="工作台"
      @back="router.push('/')"
    >
      <template #actions>
        <button class="btn ghost" type="button" @click="openSettings">设置</button>
        <button class="btn primary" type="button" disabled title="部署在 M2 提供">部署</button>
      </template>
    </PageHeader>

    <!-- 状态条：路径与同盘判定（跨盘是硬链接的硬门槛） -->
    <div class="mods-bar" :class="{ warn: store.settings && !store.settings.gameDirExists }">
      <span class="dot" />
      <span class="bar-main">
        <b>{{ store.settings?.gameDir || '未设置游戏目录' }}</b>
        <template v-if="store.settings && !store.settings.gameDirExists">
          <span class="sep">·</span>
          <span class="warn-text">目录不存在，先到「设置」里改</span>
        </template>
        <span class="sep">·</span>
        <span>库 {{ store.settings?.modsDir || '—' }}</span>
        <span class="sep">·</span>
        <span>{{ store.sameVolume ? '同盘（可硬链接）' : '跨盘（会降级为复制）' }}</span>
      </span>
      <template v-if="store.notice">
        <span class="note" :class="store.noticeTone">{{ store.notice }}</span>
        <button class="bar-x" type="button" @click="store.clearNotice()">✕</button>
      </template>
    </div>

    <Skeleton v-if="store.loading && !store.items.length" :rows="6" />

    <div v-else class="mods-split">
      <!-- 左：分类 -->
      <aside class="cat-pane">
        <div class="pane-title">分类</div>
        <button class="cat-row" :class="{ on: activeCat === 'all' }" type="button" @click="activeCat = 'all'">
          <span>全部</span><span class="n">{{ store.items.length }}</span>
        </button>
        <button
          v-for="c in store.categories"
          :key="c.id"
          class="cat-row"
          :class="{ on: activeCat === c.id }"
          type="button"
          @click="activeCat = c.id"
        >
          <span class="cat-name">{{ c.name }}</span>
          <span class="n">{{ store.byCategory[c.id] ?? 0 }}</span>
          <span class="cat-x" :title="`删除分类 ${c.name}`" @click.stop="removeCategory(c.id)">✕</span>
        </button>
        <button
          class="cat-row"
          :class="{ on: activeCat === '' }"
          type="button"
          @click="activeCat = ''"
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
      </aside>

      <!-- 中：列表 -->
      <section class="list-pane">
        <div class="list-head">
          <span class="col-pri">#</span>
          <span class="col-name">MOD</span>
          <span class="col-cat">分类</span>
          <span class="col-conf">冲突</span>
          <span class="col-act" />
        </div>
        <div v-if="!filtered.length" class="empty">
          这个分类下还没有 MOD。
          <p class="empty-sub">
            M1 先支持「空 MOD 占位」；导入压缩包与部署在 M2。
          </p>
        </div>
        <button
          v-for="it in filtered"
          :key="it.id"
          class="row"
          :class="{ on: it.id === selectedId, off: !it.enabled }"
          type="button"
          @click="selectedId = it.id"
        >
          <span class="col-pri">{{ it.priority }}</span>
          <span class="col-name">
            <span class="nm">{{ it.name }}</span>
            <span v-if="it.empty" class="tag-empty">空占位</span>
            <span v-if="it.version" class="ver">{{ it.version }}</span>
          </span>
          <span class="col-cat">
            {{ store.categories.find((c) => c.id === it.categoryId)?.name ?? '未分类' }}
          </span>
          <span class="col-conf">
            <span v-if="it.overwrites" class="pill warn">覆盖 {{ it.overwrites }}</span>
            <span v-if="it.overwrittenBy" class="pill danger">被覆盖 {{ it.overwrittenBy }}</span>
            <span v-if="!it.overwrites && !it.overwrittenBy" class="muted">—</span>
          </span>
          <span class="col-act">
            <button class="mini" type="button" title="上移（更优先）" @click.stop="move(it.id, -1)">↑</button>
            <button class="mini" type="button" title="下移" @click.stop="move(it.id, 1)">↓</button>
          </span>
          <span class="switch" :class="{ on: it.enabled }" @click.stop="toggle(it)" />
        </button>
      </section>

      <!-- 右：详情 -->
      <aside class="detail-pane">
        <template v-if="selected">
          <div class="d-title">{{ selected.name }}</div>
          <div class="d-meta">
            <span class="pill">{{ selected.empty ? '空占位' : '已装文件' }}</span>
            <span class="muted">{{ selected.installKind === 'hardlink' ? '硬链接' : '复制替换' }}</span>
            <span v-if="selected.fileCount" class="muted">{{ selected.fileCount }} 文件 · {{ kb(selected.bytes) }}</span>
          </div>
          <div class="d-row">
            <span class="k">优先级</span><span class="v">{{ selected.priority }}（越小越优先）</span>
          </div>
          <div class="d-row">
            <span class="k">分类</span>
            <span class="v">
              {{ selectedCategoryName }}
            </span>
          </div>
          <div class="d-hint">
            文件结构、冲突项、安装来源在 M2 / M3 补齐。当前这一条{{ selected.empty ? '是空占位，不部署任何文件' : '还没有文件记录' }}。
          </div>
          <div class="d-foot">
            <button class="mini wide" type="button" @click="selected && remove(selected)">删除</button>
          </div>
        </template>
        <div v-else class="d-empty">选一个 MOD 看详情</div>

        <div class="d-new">
          <input
            v-model="newEmptyName"
            class="cat-input"
            type="text"
            placeholder="空 MOD 名称，回车创建"
            spellcheck="false"
            @keydown.enter.prevent="createEmpty"
          />
        </div>
      </aside>
    </div>

    <!-- 设置抽屉 -->
    <Teleport to="body">
      <div v-if="settingsOpen" class="scrim" @click.self="settingsOpen = false">
        <div class="dlg">
          <div class="dlg-head">
            <h2>MOD 设置</h2>
            <button class="x" type="button" @click="settingsOpen = false">✕</button>
          </div>
          <label class="field">
            <span>游戏目录（Cyberpunk 2077 根目录）</span>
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
          <div class="dlg-foot">
            <button class="btn ghost" type="button" @click="settingsOpen = false">取消</button>
            <button class="btn primary" type="button" @click="saveSettings">保存</button>
          </div>
        </div>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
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
  font-size: 11px;
  color: var(--ck-on-surface-2);
}
.mods-bar.warn {
  border-color: color-mix(in srgb, var(--ck-danger) 40%, transparent);
}
.mods-bar .dot {
  width: 6px;
  height: 6px;
  border-radius: 3px;
  background: var(--ck-success, #2f9e6b);
}
.mods-bar.warn .dot {
  background: var(--ck-danger);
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
  display: grid;
  grid-template-columns: 176px minmax(0, 1fr) 244px;
  gap: 12px;
  flex: 1;
  min-height: 0;
}
.cat-pane,
.list-pane,
.detail-pane {
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  min-height: 0;
  display: flex;
  flex-direction: column;
}
.cat-pane {
  padding: 10px;
  gap: 2px;
}
.pane-title {
  font-size: 11px;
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
  font-size: 12px;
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
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.cat-x {
  display: none;
  font-size: 10px;
  color: var(--ck-on-surface-3);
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
  font-size: 11px;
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
  grid-template-columns: 30px minmax(0, 1fr) 76px 108px 54px 34px;
  align-items: center;
  gap: 8px;
  padding: 7px 12px;
  font-size: 12px;
}
.list-head {
  font-size: 11px;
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
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.tag-empty {
  font-size: 9px;
  padding: 1px 5px;
  border-radius: 999px;
  border: 1px dashed var(--ck-line-strong);
  color: var(--ck-on-surface-3);
}
.col-cat {
  font-size: 11px;
  color: var(--ck-on-surface-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.pill {
  font-size: 10px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
}
.pill.warn {
  background: color-mix(in srgb, var(--ck-warning, #b6861f) 16%, transparent);
  color: var(--ck-warning, #b6861f);
}
.pill.danger {
  background: color-mix(in srgb, var(--ck-danger) 14%, transparent);
  color: var(--ck-danger);
}
.muted {
  color: var(--ck-on-surface-3);
  font-size: 11px;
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
  font-size: 10px;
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
  font-size: 13px;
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
  font-size: 11px;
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
  font-size: 10px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}
.d-foot {
  margin-top: auto;
}
.d-empty {
  font-size: 11px;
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
  font-size: 12px;
  color: var(--ck-on-surface-2);
}
.empty-sub {
  margin-top: 6px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.scrim {
  position: fixed;
  inset: 0;
  z-index: 900;
  display: grid;
  place-items: center;
  background: rgba(10, 14, 22, 0.42);
}
.dlg {
  width: 460px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 16px 18px 14px;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
}
.dlg-head {
  display: flex;
  align-items: center;
}
.dlg-head h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}
.dlg-head .x {
  margin-left: auto;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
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
  height: 30px;
  padding: 0 10px;
  font-size: 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  outline: none;
}
.dlg-hint {
  margin: 0;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.dlg-foot {
  display: flex;
  gap: 8px;
  justify-content: flex-end;
  margin-top: 4px;
}
</style>
