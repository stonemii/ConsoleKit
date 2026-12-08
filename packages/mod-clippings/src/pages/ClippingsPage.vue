<script setup lang="ts">
/**
 * C-01 剪藏库：读 Gitee / GitHub 上的剪藏镜像（数据由 ClippingsAPP 单向推送）。
 *
 * 左栏：搜索 + 类型 + 标签 + 列表；右栏：详情。
 * 只读——回写会和手机端的整文件覆盖打架（Contents API 没有合并语义）。
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { PageHeader, Skeleton } from '@ck/ui'
import { escStack, openUrl } from '@ck/kernel'
import { useClippingsStore, type ClipRow } from '../store'

const router = useRouter()
const store = useClippingsStore()

const query = ref('')
const activeKind = ref<'all' | 'link' | 'text' | 'image'>('all')
const activeTag = ref('')
const selectedId = ref('')

const KIND_LABEL: Record<string, string> = { link: '链接', text: '文本', image: '图片' }

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase()
  return store.items.filter((it) => {
    if (activeKind.value !== 'all' && it.kind !== activeKind.value) return false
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

/** 类型 chips 只显示有数据的那些（没有图片剪藏就别放个 0） */
const kindChips = computed(() =>
  (['link', 'text', 'image'] as const).filter((k) => (store.byKind[k] ?? 0) > 0)
)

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

// ---------------- 设置抽屉 ----------------
const cfgOpen = ref(false)
const cfgForm = ref({ platform: 'gitee', owner: '', repo: '', branch: '', path: '', token: '' })
const saving = ref(false)

function openConfig() {
  const c = store.config
  cfgForm.value = {
    platform: c?.platform ?? 'gitee',
    owner: c?.owner ?? '',
    repo: c?.repo ?? '',
    branch: c?.branch ?? '',
    path: c?.path ?? '',
    token: '',
  }
  cfgOpen.value = true
  escStack.push('drawer', () => (cfgOpen.value = false))
}

function closeConfig() {
  cfgOpen.value = false
  escStack.pop('drawer')
}

async function saveConfig() {
  saving.value = true
  try {
    await store.saveConfig({
      platform: cfgForm.value.platform,
      owner: cfgForm.value.owner.trim(),
      repo: cfgForm.value.repo.trim(),
      branch: cfgForm.value.branch.trim(),
      path: cfgForm.value.path.trim(),
      token: cfgForm.value.token.trim(),
    })
    closeConfig()
    store.flash('info', '仓库配置已保存')
    if (store.config?.hasToken) void store.refresh()
  } catch (e) {
    store.flash('error', String((e as { message?: string })?.message ?? e))
  } finally {
    saving.value = false
  }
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
        <button class="btn ghost" type="button" @click="openConfig">仓库设置</button>
        <button class="btn primary" type="button" :disabled="store.refreshing" @click="refresh">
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
          <div class="chips">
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
          <div v-if="tagChips.length" class="chips tags">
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
              @click="activeTag = activeTag === t.name ? '' : t.name"
            >
              #{{ t.name }} <span class="cnt">{{ t.count }}</span>
            </button>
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
              <span v-if="it.tags.length" class="row-tags">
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
            <div v-if="selected.tags.length" class="detail-tags">
              <span v-for="t in selected.tags" :key="t" class="tag-dot">#{{ t }}</span>
            </div>
          </div>
          <div class="detail-body">{{ selected.summary || '（这条剪藏没有摘要）' }}</div>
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
            <code>{{ store.config?.path || 'clippings/backup.json' }}</code>。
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

    <!-- 仓库设置 -->
    <Teleport to="body">
      <div v-if="cfgOpen" class="scrim" @click.self="closeConfig">
        <div class="cfg-dialog">
          <div class="cfg-head">
            <h2>剪藏仓库</h2>
            <span class="spacer" />
            <button class="x" type="button" @click="closeConfig">✕</button>
          </div>
          <div class="cfg-grid">
            <label>
              <span>平台</span>
              <select v-model="cfgForm.platform">
                <option value="gitee">Gitee</option>
                <option value="github">GitHub</option>
              </select>
            </label>
            <label>
              <span>分支</span>
              <input v-model="cfgForm.branch" type="text" placeholder="master" spellcheck="false" />
            </label>
            <label class="wide">
              <span>用户名 / 组织</span>
              <input v-model="cfgForm.owner" type="text" placeholder="milay" spellcheck="false" />
            </label>
            <label class="wide">
              <span>仓库名</span>
              <input
                v-model="cfgForm.repo"
                type="text"
                placeholder="clippings-storage"
                spellcheck="false"
              />
            </label>
            <label class="wide">
              <span>文件路径</span>
              <input
                v-model="cfgForm.path"
                type="text"
                placeholder="clippings/backup.json"
                spellcheck="false"
              />
            </label>
            <label class="wide">
              <span>
                访问令牌
                <em v-if="store.config?.hasToken" class="hint-inline">
                  已保存（尾号 {{ store.config.tokenTail }}），留空则不改
                </em>
              </span>
              <input
                v-model="cfgForm.token"
                type="password"
                :placeholder="store.config?.hasToken ? '••••••••（留空不改）' : '粘贴 Gitee / GitHub 令牌'"
                spellcheck="false"
              />
            </label>
          </div>
          <p class="cfg-hint">
            令牌只存在本机数据目录，不会提交到任何仓库。Gitee 令牌需要
            <code>projects</code> 读权限；私有库需保证令牌对其可见。
          </p>
          <div class="cfg-actions">
            <button class="mini" type="button" @click="closeConfig">取消</button>
            <button class="btn primary" type="button" :disabled="saving" @click="saveConfig">
              {{ saving ? '保存中…' : '保存' }}
            </button>
          </div>
        </div>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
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
}
.tag-dot {
  font-size: 10px;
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
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.32);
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
