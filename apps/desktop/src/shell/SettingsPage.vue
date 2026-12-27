<script setup lang="ts">
/**
 * G-01 设置页：顶栏 + 220 左导航（常规/外观/数据与备份/关于）+ 右表单（内容 1088 可用宽）。
 * 浮层不能用半透明容器色——设置页内容区用不透明 panel（brief §11 规则）。
 */
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { PageHeader } from '@ck/ui'
import { revealPath, usePlatform } from '@ck/kernel'
import { registry } from '../registry'
import { useSettingsStore } from './settings'
import { skinOf } from './moduleThemes'

const { isMac, shortcut } = usePlatform()

const router = useRouter()
const settings = useSettingsStore()

const sections = [
  { id: 'general', label: '常规' },
  { id: 'appearance', label: '外观' },
  { id: 'data', label: '数据与备份' },
  { id: 'remote', label: '云端仓库' },
  { id: 'about', label: '关于' },
] as const
const active = ref<string>('appearance')

onMounted(() => {
  void settings.init()
  void settings.loadRemote()
})

/** 云端仓库：书签备份与剪藏镜像共用，模块只读这里写入的配置 */
const remoteSaving = ref(false)
const remoteMsg = ref('')
async function saveRemote() {
  remoteSaving.value = true
  try {
    await settings.saveRemote()
    remoteMsg.value = '已保存'
    setTimeout(() => (remoteMsg.value = ''), 2400)
  } catch (e) {
    remoteMsg.value = `保存失败：${String((e as { message?: string })?.message ?? e)}`
  } finally {
    remoteSaving.value = false
  }
}

const SHORTCUTS = [
  [shortcut('palette'), '命令面板'],
  [isMac ? '⌥ Space' : 'Ctrl + Alt + Space', '命令面板（全局热键）'],
  [shortcut('capture'), '快速截图（全局热键）'],
  ['?', '快捷键帮助'],
  ['Esc', '逐层退出（浮层 / 多选 / 编辑器）'],
  [shortcut('back'), '返回工作台'],
  [shortcut('save'), '编辑器保存（技能编辑器内）'],
]

/** 外观页展示每个模块的专属底色与强调色（由壳的 moduleThemes 统一调度） */
const skinList = computed(() =>
  ['home', ...registry.all().map((m) => m.id), 'settings'].map((id) => skinOf(id))
)

const domainNames = computed(() => registry.all().map((m) => m.id))

async function openDataDir() {
  if (settings.info?.dataDir) await revealPath(settings.info.dataDir)
}
</script>

<template>
  <div class="settings-page">
    <PageHeader title="设置" back-label="工作台" @back="router.push('/')" />
    <div class="body">
      <!-- 左导航 220 -->
      <nav class="nav">
        <button
          v-for="s in sections"
          :key="s.id"
          class="nav-item"
          :class="{ active: active === s.id }"
          type="button"
          @click="active = s.id"
        >
          {{ s.label }}
        </button>
      </nav>

      <!-- 右表单（1088 可用宽） -->
      <div class="form">
        <!-- 常规：快捷键速览（G-02 的页内镜像） -->
        <section v-if="active === 'general'">
          <h2>快捷键</h2>
          <div v-for="[k, d] in SHORTCUTS" :key="k" class="kv">
            <span class="key mono">{{ k }}</span>
            <span class="val">{{ d }}</span>
          </div>
        </section>

        <!-- 外观：模块底色说明 -->
        <section v-else-if="active === 'appearance'">
          <h2>模块底色</h2>
          <p class="note">
            界面采用启动器式环境底色：每个模块自带底色与强调色，切换模块时整页氛围随之变化。
            配色集中在壳的 <code>moduleThemes.ts</code> 统一维护。
          </p>
          <div class="skin-grid">
            <div v-for="s in skinList" :key="s.id" class="skin-item">
              <span class="skin-dot" :style="{ background: s.tile }" aria-hidden="true" />
              <span class="skin-name">{{ s.title }}</span>
              <span class="skin-hex mono">{{ s.accent }}</span>
            </div>
          </div>
        </section>

        <!-- 数据与备份 -->
        <section v-else-if="active === 'data'">
          <h2>数据目录</h2>
          <div class="kv">
            <span class="val mono break">{{ settings.info?.dataDir ?? '（不可用）' }}</span>
            <button class="btn ghost" type="button" @click="openDataDir">打开目录</button>
          </div>
          <p class="note">
            各域数据落位：应用域 <code>consolekit.db</code> 与 <code>icons/</code>；
            技能域备份 <code>skill/backups/</code>、回收站 <code>skill/trash/</code>；
            截图域按日期分目录 <code>screenshots/YYYY-MM-DD/</code>（元数据同库）；
            命令域运行历史同库。删除数据目录即全量重置。
          </p>
        </section>

        <!-- 云端仓库：书签备份 + 剪藏镜像共用 -->
        <section v-else-if="active === 'remote'">
          <h2>云端仓库</h2>
          <p class="note remote-intro">
            书签备份与剪藏镜像共用这一份仓库配置：Gitee 与 GitHub 都支持，
            令牌只存本机 <code>config.json</code>，不会随仓库外传。
          </p>

          <div class="remote-grid">
            <label class="field">
              <span>平台</span>
              <select v-model="settings.remote.platform">
                <option value="gitee">Gitee</option>
                <option value="github">GitHub</option>
              </select>
            </label>
            <label class="field">
              <span>分支</span>
              <input v-model="settings.remote.branch" type="text" placeholder="master" spellcheck="false" />
            </label>
            <label class="field">
              <span>用户名 / 组织</span>
              <input v-model="settings.remote.owner" type="text" placeholder="milay" spellcheck="false" />
            </label>
            <label class="field">
              <span>仓库名</span>
              <input v-model="settings.remote.repo" type="text" placeholder="clippings-storage" spellcheck="false" />
            </label>
            <label class="field wide">
              <span>访问令牌</span>
              <input
                v-model="settings.remote.token"
                type="password"
                placeholder="GitHub 用 personal access token；Gitee 用私人令牌"
                spellcheck="false"
              />
            </label>
            <label class="field wide">
              <span>书签备份路径</span>
              <input
                v-model="settings.remote.bookmarksPath"
                type="text"
                placeholder="consolekit/bookmarks.json"
                spellcheck="false"
              />
            </label>
            <label class="field wide">
              <span>剪藏存放目录</span>
              <input
                v-model="settings.remote.clippingsPath"
                type="text"
                placeholder="clippings（日期文件 YYYY-MM-DD.json 放这里）"
                spellcheck="false"
              />
            </label>
            <label class="field wide">
              <span>API 地址（可选）</span>
              <input
                v-model="settings.remote.apiBase"
                type="text"
                placeholder="留空用官方；自建 Gitee / GitHub Enterprise 才填"
                spellcheck="false"
              />
            </label>
          </div>

          <div class="remote-actions">
            <button class="btn primary" type="button" :disabled="remoteSaving" @click="saveRemote">
              {{ remoteSaving ? '保存中…' : '保存' }}
            </button>
            <span v-if="remoteMsg" class="remote-msg">{{ remoteMsg }}</span>
          </div>
          <p class="note">
            权限：Gitee 令牌需要 <code>projects</code> 读写；GitHub 令牌需要 <code>repo</code>（公开库 <code>public_repo</code> 亦可）。
            保存后到「书签 → 云端备份」或「剪藏 → 刷新」即可验证。
          </p>
        </section>

        <!-- 关于 -->
        <section v-else>
          <h2>关于 ConsoleKit</h2>
          <div class="kv"><span class="val">版本</span><b>v{{ settings.info?.version ?? 'dev' }}</b></div>
          <div class="kv">
            <span class="val">冷启动（指标 2s）</span>
            <b>{{ settings.info?.bootMs != null ? `${settings.info.bootMs} ms` : '—' }}</b>
          </div>
          <div class="kv"><span class="val">已装配域</span><b>{{ domainNames.join(' / ') }}</b></div>
          <div class="kv"><span class="val">形态</span><b>Tauri 2 · Vue 3 · TypeScript · Rust</b></div>
          <p class="note">本机工作台：应用、技能、命令的三域集合。拔掉任一域模块，壳照常运行。</p>
        </section>
      </div>
    </div>
  </div>
</template>

<style scoped>
.remote-intro {
  margin-bottom: 14px;
}
.remote-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 12px;
  max-width: 720px;
}
.remote-grid .field {
  display: flex;
  flex-direction: column;
  gap: 5px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.remote-grid .field.wide {
  grid-column: 1 / -1;
}
.remote-grid input,
.remote-grid select {
  height: 32px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  outline: none;
}
.remote-grid input:focus,
.remote-grid select:focus {
  border-color: var(--ck-accent);
}
.remote-actions {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 16px 0 8px;
}
.remote-msg {
  font-size: 11px;
  color: var(--ck-accent);
}
.settings-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  height: 100%;
}
.body {
  display: flex;
  gap: 24px;
  flex: 1;
  min-height: 0;
}
.nav {
  width: 220px;
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.nav-item {
  height: 34px;
  padding: 0 12px;
  border: none;
  border-radius: var(--ck-radius-m);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  font-family: var(--ck-font);
}
.nav-item:hover {
  background: var(--ck-panel-sunken);
}
.nav-item.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 500;
}
.form {
  flex: 1;
  min-width: 0;
  overflow: auto;
  padding: 8px 4px;
}
.form h2 {
  margin: 0 0 14px;
  font-size: 15px;
  font-weight: 500;
}
.kv {
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 8px 0;
  border-bottom: 1px solid var(--ck-line);
  font-size: 12px;
}
.kv .val {
  color: var(--ck-on-surface-2);
  flex: 1;
  min-width: 0;
}
.break {
  word-break: break-all;
}
.skin-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
  gap: 10px;
  margin-top: 14px;
}
.skin-item {
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 9px 11px;
  border-radius: 10px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
}
.skin-dot {
  width: 24px;
  height: 24px;
  border-radius: 7px;
  flex: none;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.25);
}
.skin-name {
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.skin-hex {
  margin-left: auto;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}

.theme-row {
  display: flex;
  gap: 8px;
}
.theme-opt {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 0 14px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  cursor: pointer;
  font-family: var(--ck-font);
}
.theme-opt.active {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.theme-chip {
  width: 14px;
  height: 14px;
  border-radius: 7px;
  border: 1px solid var(--ck-line-strong);
}
.swatches {
  display: flex;
  gap: 12px;
}
.swatch {
  width: 32px;
  height: 32px;
  border-radius: 16px;
  border: 2px solid transparent;
  cursor: pointer;
}
.swatch.active {
  border-color: var(--ck-on-surface);
  box-shadow: var(--ck-shadow-e2);
}
.note {
  margin-top: 14px;
  font-size: 11px;
  line-height: 19px;
  color: var(--ck-on-surface-3);
}
.note code {
  font-family: var(--ck-mono);
  background: var(--ck-panel-sunken);
  padding: 1px 5px;
  border-radius: 4px;
}
.mono {
  font-family: var(--ck-mono);
}
</style>
