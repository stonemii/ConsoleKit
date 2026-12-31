<script setup lang="ts">
/**
 * C-01 命令库 + C-02 参数表单（同屏，右栏 inspector 换表单态——brief 定稿：不新开页面）
 * 布局：页面头 + 筛选条（分类 pill + 搜索）+ 列表 640 | inspector 并列栏
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader, FilterBar, ConfirmDialog, CloseButton, ToastStack } from '@ck/ui'
import { usePlatform } from '@ck/kernel'
import { useCommandStore } from '../store'
import type { CommandRow } from '../store'

const router = useRouter()
const route = useRoute()
const store = useCommandStore()
const { isMac } = usePlatform()
const toasts = ref<InstanceType<typeof ToastStack> | null>(null)

/** 分类 pill：全部 + 后端分类表（可增删改） */
const categories = computed(() => ['全部', ...store.categories.map((c) => c.name)])
const activeCategory = ref<string>('全部')
const query = ref('')
const selectedId = ref<number | null>(null)
const editing = ref(false)
/** 命令删除确认（C-01 inspector） */
const confirmDelete = ref<number | null>(null)

async function confirmDeleteYes() {
  const id = confirmDelete.value
  confirmDelete.value = null
  if (id === null) return
  await store.remove(id)
  if (selectedId.value === id) selectedId.value = null
}
/** 多选态（brief C-01：多选批量执行 + 拓扑排序；A-03 范式：底部操作条跟随内容区宽度） */
const selecting = ref(false)
const failFast = ref(true)

// C-02 表单态
const form = ref({
  id: undefined as number | undefined,
  name: '',
  body: '',
  category: '',
  workdir: '',
  dependsOn: undefined as number | undefined,
  shell: '',
  terminal: '',
  runMode: 'pipe',
  envProfileId: undefined as number | undefined,
})

/** 左侧命令列表宽度：拖动分隔条调整，记住用户偏好 */
const listWidth = ref(640)
const LS_LIST_WIDTH = 'ck:command:listWidth'
try {
  const saved = Number(localStorage.getItem(LS_LIST_WIDTH) ?? 0)
  if (saved >= 360 && saved <= 1100) listWidth.value = saved
} catch {
  /* localStorage 不可用时用默认宽度 */
}
function startResize(e: PointerEvent) {
  e.preventDefault()
  const startX = e.clientX
  const startW = listWidth.value
  const move = (ev: PointerEvent) => {
    listWidth.value = Math.min(1100, Math.max(360, startW + ev.clientX - startX))
  }
  const up = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', up)
    try {
      localStorage.setItem(LS_LIST_WIDTH, String(listWidth.value))
    } catch {
      /* 忽略持久化失败 */
    }
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', up)
}
onBeforeUnmount(() => {
  // 组件卸载时若仍在拖动，监听随 window 自然释放；这里只做兜底清理无副作用
})

/** 顶部「运行中」下拉：列出所有运行实例，点击进入对应会话 */
const runningOpen = ref(false)
const runningItems = computed(() =>
  store.runningList.map((r) => ({
    ...r,
    name: store.items.find((it) => it.id === r.itemId)?.name ?? `#${r.itemId}`,
    mode: store.runModes[r.runId] ?? 'pipe',
  }))
)
function openRun(runId: number) {
  runningOpen.value = false
  void router.push({ path: '/command/terminal', query: { runId: String(runId) } })
}
async function stopOne(runId: number) {
  await store.stopRun(runId)
}

/** C1 环境管理弹窗 */
const envOpen = ref(false)
/** 环境变量编辑：一行一个 K-V 输入框，不再让人手写 KEY=VALUE 文本 */
interface EnvPair {
  k: string
  v: string
}
const envEdit = ref<{ id?: number; name: string; rows: EnvPair[] } | null>(null)

function openEnvNew() {
  envEdit.value = { name: '', rows: [{ k: '', v: '' }] }
  // 每次进来都回到安全默认：只补缺、不清用户已填的
  scenarioMode.value = 'append'
  scenarioHint.value = ''
}

/** 列表里显示"几个变量"，不要把整串 JSON 摊出来 */
function envVarCount(vars: string): number {
  try {
    return Object.keys(JSON.parse(vars) as Record<string, string>).length
  } catch {
    return 0
  }
}

function openEnvEdit(p: { id: number; name: string; vars: string }) {
  let rows: EnvPair[] = []
  try {
    const obj = JSON.parse(p.vars) as Record<string, string>
    rows = Object.entries(obj).map(([k, v]) => ({ k, v }))
  } catch {
    rows = []
  }
  if (rows.length === 0) rows = [{ k: '', v: '' }]
  envEdit.value = { id: p.id, name: p.name, rows }
  scenarioMode.value = 'append'
  scenarioHint.value = ''
}

function addEnvRow() {
  envEdit.value?.rows.push({ k: '', v: '' })
}

function removeEnvRow(i: number) {
  const e = envEdit.value
  if (!e) return
  e.rows.splice(i, 1)
  if (e.rows.length === 0) e.rows.push({ k: '', v: '' })
}

/** K-V 行 → 对象（键为空的整行忽略） */
function rowsToEnv(rows: EnvPair[]): Record<string, string> {
  const out: Record<string, string> = {}
  for (const r of rows) {
    const k = r.k.trim()
    if (!k) continue
    out[k] = r.v
  }
  return out
}

async function saveEnv() {
  const e = envEdit.value
  if (!e || !e.name.trim()) return
  await store.envSave({ id: e.id, name: e.name.trim(), vars: rowsToEnv(e.rows) })
  envEdit.value = null
}

async function deleteEnv(id: number) {
  await store.envDelete(id)
}

/** C3 分类管理弹窗 */
const catOpen = ref(false)
const catRename = ref<{ from: string; to: string } | null>(null)

const newCatName = ref('')

async function addCategory() {
  const name = newCatName.value.trim()
  if (!name) return
  await store.catSave({ name })
  newCatName.value = ''
}

async function removeCategory(name: string) {
  await store.catDelete(name)
}

async function doCatRename() {
  if (!catRename.value) return
  const to = catRename.value.to.trim()
  if (!to || to === catRename.value.from) {
    catRename.value = null
    return
  }
  const target = store.categories.find((c) => c.name === catRename.value?.from)
  await store.catSave({ id: target?.id, name: to, from: catRename.value.from })
  catRename.value = null
}
const paramValues = ref<Record<string, string>>({})
/** 参数占位帮助卡 */
const paramHelp = ref(false)

/**
 * 常见场景：一个场景 = 一组必须配齐的变量 + 可照着改的示例值。
 * 单变量清单的问题是「知道 JAVA_HOME 要填，但不知道还要配 PATH」，
 * 场景化以后点一下就把这一套填好，用户只负责把路径改成本机的。
 */
type EnvVarSpec = { k: string; win: string; posix: string; note: string }
type EnvScenario = { id: string; label: string; desc: string; vars: EnvVarSpec[] }

const ENV_SCENARIOS: EnvScenario[] = [
  {
    id: 'java',
    label: 'Java 开发',
    desc: 'javac / java 能在命令行直接跑，Maven、Gradle 项目也依赖这套',
    vars: [
      {
        k: 'JAVA_HOME',
        win: 'C:\\Program Files\\Java\\jdk-21',
        posix: '/Library/Java/JavaVirtualMachines/jdk-21.jdk/Contents/Home',
        note: 'JDK 根目录（不含 bin），改成你本机的安装路径',
      },
      {
        k: 'PATH',
        win: '%JAVA_HOME%\\bin;%PATH%',
        posix: '${JAVA_HOME}/bin:${PATH}',
        note: '把 JDK 的 bin 追加到 PATH；%PATH% / ${PATH} 指系统原有值',
      },
      {
        k: 'CLASSPATH',
        win: '.;%JAVA_HOME%\\lib\\tools.jar',
        posix: '.:${JAVA_HOME}/lib/tools.jar',
        note: 'JDK 9+ 基本不需要；老项目 / 教学环境才配',
      },
    ],
  },
  {
    id: 'node',
    label: 'Node 前端',
    desc: '大项目构建常缺内存、或要走国内镜像',
    vars: [
      {
        k: 'NODE_OPTIONS',
        win: '--max-old-space-size=4096',
        posix: '--max-old-space-size=4096',
        note: '放开 Node 的内存上限，Vite/webpack 大项目常见 OOM 用这个',
      },
      {
        k: 'NPM_CONFIG_REGISTRY',
        win: 'https://registry.npmmirror.com',
        posix: 'https://registry.npmmirror.com',
        note: '换成国内镜像；不需要就删掉这一行',
      },
    ],
  },
  {
    id: 'python',
    label: 'Python 开发',
    desc: '主要治 Windows 下的中文乱码与编码问题',
    vars: [
      { k: 'PYTHONUTF8', win: '1', posix: '1', note: '让 Python 默认按 UTF-8 读写文件' },
      {
        k: 'PYTHONIOENCODING',
        win: 'utf-8',
        posix: 'utf-8',
        note: '控制台输出编码，配合上一项防中文乱码',
      },
      {
        k: 'PYTHONPATH',
        win: 'C:\\proj\\src',
        posix: '${HOME}/proj/src',
        note: '额外的模块搜索路径，改成你自己的源码目录',
      },
    ],
  },
  {
    id: 'maven',
    label: 'Maven',
    desc: 'mvn 不在 PATH、或想指定某一份 Maven',
    vars: [
      {
        k: 'MAVEN_HOME',
        win: 'C:\\Program Files\\apache-maven-3.9.9',
        posix: '${HOME}/.sdkman/candidates/maven/current',
        note: 'Maven 安装目录',
      },
      {
        k: 'PATH',
        win: '%MAVEN_HOME%\\bin;%PATH%',
        posix: '${MAVEN_HOME}/bin:${PATH}',
        note: '把 mvn 命令加进 PATH',
      },
    ],
  },
  {
    id: 'proxy',
    label: 'HTTP 代理',
    desc: '命令行里 npm / pip / git 要走本机代理时',
    vars: [
      {
        k: 'HTTP_PROXY',
        win: 'http://127.0.0.1:7890',
        posix: 'http://127.0.0.1:7890',
        note: '改成你代理软件的实际端口',
      },
      {
        k: 'HTTPS_PROXY',
        win: 'http://127.0.0.1:7890',
        posix: 'http://127.0.0.1:7890',
        note: '一般与 HTTP_PROXY 相同',
      },
      {
        k: 'NO_PROXY',
        win: 'localhost,127.0.0.1,.local',
        posix: 'localhost,127.0.0.1,.local',
        note: '这些地址不走代理',
      },
    ],
  },
]

/** 点开哪个场景的说明卡（同时把该场景缺的变量填进去） */
const scenarioHint = ref<string>('')
/**
 * 点场景时怎么处理已有的 KEY=VALUE：
 * - append：保留已填的，只补缺的（默认，安全）
 * - replace：先清空再填（换场景时想"只要这一套"就选它）
 */
const scenarioMode = ref<'append' | 'replace'>('append')

function scenarioValue(v: EnvVarSpec): string {
  return isMac ? v.posix : v.win
}

function scenarioHasVar(s: EnvScenario, k: string): boolean {
  return (envEdit.value?.rows ?? []).some((r) => r.k.trim().toUpperCase() === k)
}

/** 一键填入：只补缺的，已有的值绝不覆盖（用户可能已经改成自己的路径了） */
function applyScenario(s: EnvScenario) {
  const rows = envEdit.value?.rows
  if (!rows) return
  if (scenarioMode.value === 'replace') {
    // 换场景 = 只要这一套：先清空（用户明确点了「替换」才走这里）
    rows.splice(0, rows.length)
    for (const v of s.vars) rows.push({ k: v.k, v: scenarioValue(v) })
  } else {
    for (const v of s.vars) {
      if (scenarioHasVar(s, v.k)) continue
      rows.push({ k: v.k, v: scenarioValue(v) })
    }
  }
  if (rows.length === 0) rows.push({ k: '', v: '' })
  scenarioHint.value = s.id
}

function activeScenario(): EnvScenario | undefined {
  return ENV_SCENARIOS.find((s) => s.id === scenarioHint.value)
}

onMounted(async () => {
  await store.init()
  // W-02 实体直达：/command?select=ID → 列表选中
  const sel = Number(route.query.select ?? 0)
  if (sel) selectedId.value = sel
})

const filtered = computed(() =>
  store.items.filter((it) => {
    const catOk = activeCategory.value === '全部' || it.category === activeCategory.value
    const q = query.value.trim().toLowerCase()
    const qOk = !q || it.name.toLowerCase().includes(q) || it.body.toLowerCase().includes(q)
    return catOk && qOk
  })
)

const selected = computed<CommandRow | null>(
  () => store.items.find((it) => it.id === selectedId.value) ?? null
)

const paramNames = computed(() => (selected.value ? store.paramsOf(selected.value) : []))

const preview = computed(() =>
  selected.value ? store.preview(selected.value, paramValues.value) : ''
)

const selectedRunIds = computed(() => store.runIdsOf(selectedId.value ?? -1))
const inspectorOutputs = computed(() => {
  const ids = selectedRunIds.value
  const latest = ids.length ? ids[ids.length - 1] : store.lastRunOf(selectedId.value ?? -1)?.id
  return latest != null ? (store.outputs[latest] ?? []).slice(-6) : []
})

function select(item: CommandRow) {
  if (selecting.value) {
    store.toggleSelect(item.id)
    return
  }
  selectedId.value = item.id
  editing.value = false
}

/**
 * C2 运行 = 打开**应用内终端**（PTY 会话，R-02 页面），不是系统终端。
 * 有参数时先进表单（brief：防盲跑），表单里保存后再从详情运行。
 */
async function runSelected() {
  if (!selected.value) return
  const hasParams = store.paramsOf(selected.value).length > 0
  if (hasParams) {
    editing.value = false
    openEditor(selected.value)
    return
  }
  await runInTerminal()
}

/** 应用内终端运行并跳转：按命令配置选择管道或 PTY 交互模式；允许同命令多实例 */

async function runInTerminal() {
  const it = selected.value
  if (!it) return
  try {
    const runId = await store.run(it)
    void router.push({ path: '/command/terminal', query: { runId: String(runId) } })
  } catch (e) {
    const msg = String((e as { message?: string })?.message ?? e)
    toasts.value?.pushToast({ tone: 'error', title: '启动失败', subtitle: msg })
  }
}

async function stopItem(it: CommandRow) {
  try {
    const wasRunning = store.isRunning(it.id)
    const ok = await store.stop(it.id)
    if (ok) {
      toasts.value?.pushToast({
        tone: 'success',
        title: `已终止「${it.name}」`,
        subtitle: '已杀死整个进程树（含子进程）',
      })
    } else {
      toasts.value?.pushToast({
        tone: 'info',
        title: wasRunning ? '终止请求已发出' : '该命令已不在运行',
        subtitle: wasRunning ? '进程正在退出…' : '',
      })
    }
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '终止失败', subtitle: String(e) })
  }
}

/** 用户可选：改用系统终端打开 */
async function runInSystemTerminal() {
  if (!selected.value) return
  try {
    await store.runExternal(selected.value.id)
  } catch (e) {
    alert(String(e))
  }
}

async function batchRun() {
  await store.batchRun(failFast.value)
}

function exitSelecting() {
  selecting.value = false
  store.batch.selected = []
}

function openEditor(item: CommandRow) {
  editing.value = true
  form.value = {
    id: item.id,
    name: item.name,
    body: item.body,
    category: item.category ?? '',
    workdir: item.workdir ?? '',
    dependsOn: item.dependsOn ?? undefined,
    shell: item.shell ?? '',
    terminal: item.terminal ?? '',
    runMode: item.runMode === 'pty' ? 'pty' : 'pipe',
    envProfileId: item.envProfileId ?? undefined,
  }
  paramValues.value = Object.fromEntries(store.paramsOf(item).map((k) => [k, '']))
}

function newCommand() {
  editing.value = true
  selectedId.value = null
  form.value = { id: undefined, name: '', body: '', category: '', workdir: '', dependsOn: undefined, shell: '', terminal: '', runMode: 'pipe', envProfileId: undefined }
  paramValues.value = {}
}

async function saveForm() {
  await store.upsert({
    id: form.value.id,
    name: form.value.name || '未命名',
    body: form.value.body,
    category: form.value.category || undefined,
    workdir: form.value.workdir || undefined,
    dependsOn: form.value.dependsOn,
    shell: form.value.shell || undefined,
    terminal: form.value.terminal || undefined,
    runMode: form.value.runMode,
    envProfileId: form.value.envProfileId,
  })
  editing.value = false
}

/**
 * 运行并跳到终端页看输出。
 *
 * 之前列表里的 ▶ 直接 `store.run(it)`（管道模式）就算了——管道模式的输出是推给
 * 事件流的，用户不主动打开终端页就「什么都看不到」，看着像没运行。
 */
async function runAndShow(it: CommandRow, params?: Record<string, string>) {
  try {
    // 同一命令可并发多个实例：每次运行都是新的 runId，运行中再次点 ▶ 会再开一个会话
    const runId = await store.run(it, params)
    void router.push({ path: '/command/terminal', query: { runId: String(runId) } })
  } catch (e) {
    const msg = String((e as { message?: string })?.message ?? e)
    toasts.value?.pushToast({ tone: 'error', title: '启动失败', subtitle: msg })
  }
}

/** 试运行：带参数执行当前表单对应实体 */
async function trialRun() {
  const target = form.value.id ? store.items.find((it) => it.id === form.value.id) : null
  if (!target) return
  await runAndShow(target, paramValues.value)
}

const CATEGORY_COLORS: Record<string, string> = {
  构建: '#4C5BD4',
  测试: '#3E6BD4',
  部署: '#2C8FD6',
  脚本: '#E05252',
}

function categoryColor(cat: string | null): string {
  return (cat && CATEGORY_COLORS[cat]) || '#5B6B7C'
}

function fmtTime(ms: number | null): string {
  if (!ms) return '—'
  const d = new Date(ms * 1000)
  const today = new Date().setHours(0, 0, 0, 0)
  const sameDay = d.getTime() >= today
  const hm = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
  return sameDay ? hm : `${d.getMonth() + 1}/${d.getDate()} ${hm}`
}
</script>

<template>
  <div class="cmd-page">
    <PageHeader title="命令" :count="`${store.items.length} 条`" back-label="工作台" @back="router.push('/')" >
      <template #actions>
        <div class="run-entry">
          <button class="btn ghost" type="button" @click="runningOpen = !runningOpen">
            运行中
            <span v-if="runningItems.length" class="badge-dot">{{ runningItems.length }}</span>
          </button>
          <div v-if="runningOpen" class="run-menu">
            <div class="run-menu-head">
              <b>运行中的会话</b>
              <button class="link" type="button" @click="runningOpen = false; router.push('/command/runs')">运行中心 →</button>
            </div>
            <div v-if="runningItems.length === 0" class="run-menu-empty">当前没有运行中的命令</div>
            <div v-for="r in runningItems" :key="r.runId" class="run-menu-row" @click="openRun(r.runId)">
              <span class="dot running" />
              <span class="run-menu-name">{{ r.name }}</span>
              <span class="run-menu-meta mono">#{{ r.runId }} · {{ r.mode === 'pty' ? '交互' : '管道' }}</span>
              <button class="mini danger" type="button" title="停止这个实例" @click.stop="stopOne(r.runId)">停止</button>
            </div>
          </div>
        </div>
        <button class="btn ghost" type="button" @click="router.push('/command/runs')">
          运行中心
          <span v-if="store.runningList.length" class="badge-dot">{{ store.runningList.length }}</span>
        </button>
        <button class="btn ghost" type="button" @click="selecting = !selecting; exitSelecting()" v-if="!selecting">多选</button>
        <button class="btn ghost" type="button" @click="exitSelecting" v-else>退出多选</button>
        <button class="btn ghost" type="button" @click="envOpen = true">环境管理</button>
        <button class="btn ghost" type="button" @click="catOpen = true">分类管理</button>
        <button class="btn ghost" type="button" @click="newCommand">新建命令</button>
      </template>
    </PageHeader>

    <FilterBar placeholder="搜索命令" @search="query = $event">
      <template #left>
        <button
          v-for="c in categories"
          :key="c"
          class="pill"
          :class="{ active: activeCategory === c }"
          type="button"
          @click="activeCategory = c"
        >
          {{ c }}
        </button>
      </template>
    </FilterBar>

    <div class="main">
      <!-- 列表 640 -->
      <div class="list" :style="{ width: listWidth + 'px' }">
        <!-- F-04 加载骨架 -->
        <div v-if="store.loading && store.items.length === 0" class="skeletons">
          <Skeleton v-for="i in 6" :key="i" height="52px" radius="12px" />
        </div>
        <div v-if="filtered.length === 0 && !store.loading" class="empty">
          还没有命令。点右上「新建命令」创建第一条。
        </div>
        <div
          v-for="it in filtered"
          :key="it.id"
          class="row"
          :class="{ selected: it.id === selectedId && !selecting, checked: store.batch.selected.includes(it.id) }"
          @dblclick="select(it); runSelected()"
          @click="select(it)"
        >
          <span v-if="selecting" class="checkbox" :class="{ on: store.batch.selected.includes(it.id) }" />
          <span class="icon" :style="{ background: categoryColor(it.category) }">&gt;_</span>
          <span class="text">
            <span class="name">{{ it.name }}</span>
            <span class="dir">{{ it.workdir || '~' }}</span>
          </span>
          <span class="state">
            <template v-if="store.isRunning(it.id)">
              <span class="dot running" />
              <button
                class="state-link"
                type="button"
                title="进入最近一次运行的会话"
                @click.stop="openRun(store.runIdsOf(it.id)[store.runIdsOf(it.id).length - 1])"
              >
                运行中{{ store.runIdsOf(it.id).length > 1 ? ` ×${store.runIdsOf(it.id).length}` : '' }}
              </button>
            </template>
            <template v-else-if="it.dependsOn">
              <span class="dep-hint">依赖：{{ store.items.find(x => x.id === it.dependsOn)?.name ?? '#' + it.dependsOn }}</span>
            </template>
            <template v-else-if="(store.lastRunOf(it.id)?.exitCode ?? 0) !== 0 && store.lastRunOf(it.id)">
              <span class="dot failed" /> 失败
            </template>
            <template v-else>{{ fmtTime(store.lastRunOf(it.id)?.finishedAt ?? null) }}</template>
          </span>
          <button
            v-if="store.isRunning(it.id)"
            class="btn icon sm danger"
            type="button"
            title="停止该命令的全部运行实例（终止进程树）"
            @click.stop="stopItem(it)"
          >
            ■
          </button>
          <button class="btn icon sm" type="button" title="运行并查看输出（可重复点击开多个实例）" @click.stop="runAndShow(it)">▶</button>
        </div>

        <!-- 批量执行底部操作条（brief A-03 范式：跟随内容区宽度，不写死偏移） -->
        <div v-if="selecting && store.batch.selected.length > 0" class="batch-bar">
          <span class="batch-count">已选 {{ store.batch.selected.length }} 项</span>
          <label class="ff"><input v-model="failFast" type="checkbox" /> 失败即停</label>
          <span class="spacer3" />
          <span v-if="store.batch.chain?.running" class="chain-progress">
            {{ store.batch.chain.done }}/{{ store.batch.chain.total }} · {{ store.batch.chain.currentName }}
          </span>
          <span v-else-if="store.batch.chain && !store.batch.chain.running" class="chain-progress done">
            {{ store.batch.chain.aborted ? '已中止' : '已完成' }}
          </span>
          <button class="btn primary" type="button" :disabled="store.batch.chain?.running" @click="batchRun">
            批量执行
          </button>
          <button class="btn ghost" type="button" @click="exitSelecting">取消</button>
        </div>
      </div>

      <div class="divider" title="拖动调整列表宽度" @pointerdown="startResize" />

      <!-- inspector 并列栏（浏览态）/ C-02 表单态 -->
      <div class="inspector">
        <!-- C-02 参数表单 -->
        <template v-if="editing">
          <div class="insp-head">
            <h2>{{ form.id ? '编辑命令' : '新建命令' }}</h2>
          </div>
          <label class="field">
            <span>名称</span>
            <input v-model="form.name" type="text" placeholder="命令名称，如：启动开发服务器" />
          </label>
          <label class="field">
            <span>工作目录</span>
            <input v-model="form.workdir" type="text" class="mono" placeholder="~/Projects/demo（留空则用默认目录）" />
          </label>
          <label class="field">
            <span>
              命令体
              <button
                class="tip-dot btn-dot"
                type="button"
                title="查看 ${var} 参数占位用法"
                @click.prevent="paramHelp = !paramHelp"
              >
                ?
              </button>
            </span>
            <textarea v-model="form.body" rows="4" class="mono" placeholder="python export.py --start ${start}" />
          </label>
          <div v-if="paramHelp" class="help-card">
            <b>命令体里写 <code>${name}</code> 就声明了一个参数。</b>
            <p>保存后详情页会出现对应输入框；运行时用填的值替换，没填则保留原样。</p>
            <p>示例：<code>python export.py --start ${start} --region ${region}</code></p>
            <p>固定值直接写死即可，不必每个都做成参数。</p>
          </div>
          <div class="field-pair">
            <label class="field">
              <span>分类</span>
              <select v-model="form.category">
                <option value="">未分类</option>
                <option v-for="c in categories.slice(1)" :key="c" :value="c">{{ c }}</option>
              </select>
            </label>
            <label class="field">
              <span>
                运行 Shell
                <span class="tip-dot" title="留空即跟随系统：Windows 用 PowerShell，macOS 用 zsh">?</span>
              </span>
              <select v-model="form.shell">
                <option value="">默认</option>
                <option value="powershell">PowerShell</option>
                <option value="cmd">cmd</option>
                <option value="zsh">zsh</option>
                <option value="sh">sh</option>
              </select>
            </label>
            <label class="field">
              <span>
                系统终端
                <span class="tip-dot" title="仅 Windows 生效：点「系统终端」时用哪个程序打开">?</span>
              </span>
              <select v-model="form.terminal">
                <option value="">默认（新控制台窗口）</option>
                <option value="wt">Windows Terminal</option>
                <option value="cmd">cmd（/k 保留窗口）</option>
              </select>
            </label>
            <label class="field">
              <span>
                环境配置
                <span class="tip-dot" title="注入子进程，不改系统环境">?</span>
              </span>
              <select v-model="form.envProfileId">
                <option :value="undefined">不使用</option>
                <option v-for="p in store.envProfiles" :key="p.id" :value="p.id">{{ p.name }}</option>
              </select>
            </label>
            <label class="field">
              <span>
                运行模式
                <span class="tip-dot" title="管道：只读实时输出；PTY 交互：可键盘输入，适合 claude 等交互程序">?</span>
              </span>
              <select v-model="form.runMode">
                <option value="pipe">管道（只读输出）</option>
                <option value="pty">PTY 交互（可输入）</option>
              </select>
            </label>
            <label class="field">
              <span>
                依赖
                <span class="tip-dot" title="批量执行时先跑这条命令">?</span>
              </span>
              <select v-model="form.dependsOn">
                <option :value="undefined">无</option>
                <option v-for="it in store.items.filter(x => x.id !== form.id)" :key="it.id" :value="it.id">
                  {{ it.name }}
                </option>
              </select>
            </label>
          </div>
          <template v-if="form.id">
            <div class="section-label">参数</div>
            <div v-if="paramNames.length === 0" class="hint">命令体没有 ${var} 占位，无需参数。</div>
            <label v-for="p in paramNames" :key="p" class="field row-field">
              <span class="mono">{{ p }}</span>
              <input v-model="paramValues[p]" type="text" class="mono" />
            </label>
            <div class="section-label">将要运行的完整命令</div>
            <pre class="preview mono">{{ preview }}</pre>
            <div class="actions">
              <button class="btn primary" type="button" @click="trialRun">试运行</button>
              <button class="btn ghost" type="button" @click="saveForm">保存</button>
            </div>
          </template>
          <template v-else>
            <div class="actions">
              <button class="btn primary" type="button" @click="saveForm">保存</button>
            </div>
          </template>
        </template>

        <!-- C-01 浏览 inspector -->
        <template v-else-if="selected">
          <div class="insp-head">
            <h2>{{ selected.name }}</h2>
            <span class="badge">{{ selected.category || '未分类' }}</span>
            <span v-if="store.isRunning(selected.id)" class="run-badge">
              ● 运行中{{ selectedRunIds.length > 1 ? ` ×${selectedRunIds.length}` : '' }}
            </span>
            <span class="spacer" />
            <button class="link" type="button" @click="openEditor(selected)">编辑命令</button>
            <button class="link danger" type="button" @click="confirmDelete = selected.id">删除</button>
          </div>
          <pre class="body mono">{{ selected.body }}</pre>
          <div class="meta">
            <div><span>工作目录</span><b class="mono">{{ selected.workdir || '~' }}</b></div>
            <div>
              <span>最近运行</span>
              <b>
                {{ fmtTime(store.lastRunOf(selected.id)?.startedAt ?? null) }}
                <template v-if="store.lastRunOf(selected.id)?.exitCode !== null && store.lastRunOf(selected.id)">
                  · 退出 {{ store.lastRunOf(selected.id)!.exitCode }}
                </template>
              </b>
            </div>
          </div>
          <div class="section-label">最近输出</div>
          <pre class="output mono">{{ inspectorOutputs.length ? inspectorOutputs.join('\n') : '（尚无输出）' }}</pre>
          <div class="spacer2" />
          <div v-if="selectedRunIds.length" class="run-sessions">
            <div v-for="rid in selectedRunIds" :key="rid" class="run-session-row">
              <button class="run-session-link" type="button" @click="openRun(rid)">
                ● 会话 #{{ rid }} · {{ store.runModes[rid] === 'pty' ? '交互' : '管道' }}
              </button>
              <button class="mini" type="button" @click="openRun(rid)">进入</button>
              <button class="mini danger" type="button" @click="stopOne(rid)">停止</button>
            </div>
          </div>
          <div class="actions">
            <button class="btn ghost" type="button" @click="runSelected" title="再开一个新实例并进入终端">
              ▶ 运行{{ store.isRunning(selected.id) ? '（新实例）' : '' }}
            </button>
            <button
              v-if="store.isRunning(selected.id)"
              class="btn danger"
              type="button"
              title="终止该命令的全部运行实例（杀死进程树）"
              @click="stopItem(selected)"
            >
              ■ 停止
            </button>
            <button class="btn ghost" type="button" @click="runInSystemTerminal" title="在系统终端窗口里打开（应用外）">
              系统终端
            </button>
          </div>
          <div class="hint run-explain">
            运行 = 在应用内终端页执行并实时看输出（同一命令可再开多个实例；PTY 交互命令可在终端输入）；
            系统终端 = 交给系统终端窗口，在应用外执行。
          </div>
        </template>

        <div v-else class="empty">选中左侧一条命令查看详情</div>
      </div>
    </div>

    <!-- C1 环境管理弹窗 -->
    <Teleport to="body">
      <div v-if="envOpen" class="scrim" @click.self="envOpen = false; envEdit = null">
        <div class="mgr-dialog env-dialog">
          <div class="insp-head">
            <h2>环境管理</h2>
            <span class="spacer" />
            <CloseButton @close="envOpen = false; envEdit = null" />
          </div>

          <div class="mgr-body">
          <template v-if="!envEdit">
            <div v-for="p in store.envProfiles" :key="p.id" class="mgr-row">
              <span class="mgr-name">{{ p.name }}</span>
              <span class="mgr-count mono">{{ envVarCount(p.vars) }} 个变量</span>
              <button class="mini" type="button" @click="openEnvEdit(p as unknown as { id: number; name: string; vars: string })">编辑</button>
              <button class="mini danger" type="button" @click="deleteEnv(p.id)">删除</button>
            </div>
            <div v-if="store.envProfiles.length === 0" class="hint">还没有环境配置。</div>
            <button class="btn ghost" type="button" @click="openEnvNew">＋ 新建环境配置</button>
            <div class="hint">每行一个 KEY=VALUE。运行命令时注入子进程，与系统环境变量隔离。</div>
          </template>

          <template v-else>
            <label class="field">
              <span>名称</span>
              <input v-model="envEdit.name" type="text" placeholder="Node 20 开发环境" />
            </label>
            <div class="field">
              <span>环境变量</span>
              <div class="kv-list">
                <div v-for="(row, i) in envEdit.rows" :key="i" class="kv-row">
                  <input v-model="row.k" class="kv-k mono" type="text" placeholder="KEY" spellcheck="false" />
                  <span class="kv-eq">=</span>
                  <input v-model="row.v" class="kv-v mono" type="text" placeholder="value" spellcheck="false" />
                  <button class="kv-del" type="button" title="删除这一项" @click="removeEnvRow(i)">✕</button>
                </div>
                <button class="kv-add" type="button" @click="addEnvRow">＋ 添加变量</button>
              </div>
              <div class="env-presets">
                <div class="env-presets-head">
                  <span class="env-presets-label">常见场景</span>
                  <span class="env-presets-tip">
                    点一下把该场景要配的变量和示例值一起填好，再把路径改成你本机的
                  </span>
                  <span class="spacer" />
                  <div class="env-mode" role="group" aria-label="应用场景时如何处理已有变量">
                    <button
                      type="button"
                      :class="{ active: scenarioMode === 'append' }"
                      title="保留已填的变量，只补这个场景缺的"
                      @click="scenarioMode = 'append'"
                    >
                      追加
                    </button>
                    <button
                      type="button"
                      :class="{ active: scenarioMode === 'replace' }"
                      title="先清空当前所有变量，只保留这个场景（已填的值会丢）"
                      @click="scenarioMode = 'replace'"
                    >
                      替换
                    </button>
                  </div>
                </div>
                <div class="env-chips">
                  <button
                    v-for="s in ENV_SCENARIOS"
                    :key="s.id"
                    class="env-chip"
                    :class="{ active: scenarioHint === s.id }"
                    type="button"
                    :title="s.desc"
                    @click="applyScenario(s)"
                  >
                    {{ s.label }}
                  </button>
                </div>
                <div v-if="activeScenario()" class="env-scenario">
                  <div class="env-scenario-head">
                    <b>{{ activeScenario()!.label }}</b>
                    <span class="env-scenario-desc">{{ activeScenario()!.desc }}</span>
                  </div>
                  <div class="env-scenario-rows">
                    <div v-for="v in activeScenario()!.vars" :key="v.k" class="env-scenario-row">
                      <div class="env-scenario-line">
                        <span class="env-scenario-k mono">{{ v.k }}</span>
                        <span class="env-scenario-eq">=</span>
                        <span class="env-scenario-v mono" :title="scenarioValue(v)">
                          {{ scenarioValue(v) }}
                        </span>
                      </div>
                      <div class="env-scenario-note">{{ v.note }}</div>
                    </div>
                  </div>
                  <div class="env-scenario-foot">
                    值里可以引用别的变量：<code>%JAVA_HOME%</code> 或 <code>${JAVA_HOME}</code>；
                    引用 <code>%PATH%</code> 取的是系统原有 PATH（即“追加”），不用手抄一遍完整路径。
                  </div>
                </div>
              </div>
            </div>
          </template>
          </div>
          <!-- 底部按钮固定在弹窗底：内容再长也不跟着滚 -->
          <div v-if="envEdit" class="dialog-actions">
            <button class="mini" type="button" @click="envEdit = null">取消</button>
            <button class="btn primary" type="button" @click="saveEnv">保存</button>
          </div>
        </div>
      </div>
    </Teleport>

    <!-- C3 分类管理弹窗 -->
    <Teleport to="body">
      <div v-if="catOpen" class="scrim" @click.self="catOpen = false; catRename = null">
        <div class="mgr-dialog">
          <div class="insp-head">
            <h2>分类管理</h2>
            <span class="spacer" />
            <CloseButton @close="catOpen = false; catRename = null" />
          </div>
          <!-- 新增分类 -->
          <div class="cat-new">
            <input v-model="newCatName" class="mgr-input" placeholder="新分类名称" @keydown.enter="addCategory" />
            <button class="btn primary" type="button" :disabled="!newCatName.trim()" @click="addCategory">
              添加
            </button>
          </div>

          <!-- 分类列表（默认四类同样可改名/删除） -->
          <div v-for="c in store.categories" :key="c.id" class="mgr-row">
            <template v-if="catRename && catRename.from === c.name">
              <input v-model="catRename.to" class="mgr-input" @keydown.enter="doCatRename" />
              <button class="mini" type="button" @click="doCatRename">保存</button>
              <button class="mini" type="button" @click="catRename = null">取消</button>
            </template>
            <template v-else>
              <span class="mgr-name">{{ c.name }}</span>
              <span class="mgr-count">{{ c.count }} 条</span>
              <button class="mini" type="button" @click="catRename = { from: c.name, to: c.name }">改名</button>
              <button class="mini danger" type="button" @click="removeCategory(c.name)">删除</button>
            </template>
          </div>
          <div v-if="store.categories.length === 0" class="hint">还没有分类，在上方添加。</div>
          <div class="hint">删除分类不会删除命令，命令会回到「未分类」。</div>
        </div>
      </div>
    </Teleport>

    <!-- 命令删除确认 -->
    <ToastStack ref="toasts" />
    <ConfirmDialog
      :open="confirmDelete !== null"
      :title="`删除命令「${store.items.find((c) => c.id === confirmDelete)?.name ?? ''}」？`"
      description="该命令记录将被移除，不影响系统上的任何文件。"
      confirm-text="删除"
      danger
      @confirm="confirmDeleteYes"
      @cancel="confirmDelete = null"
    />
  </div>
</template>

<style scoped>
/* 行内问号提示点 */
.tip-dot {
  display: inline-grid;
  place-items: center;
  width: 14px;
  height: 14px;
  margin-left: 4px;
  border-radius: 999px;
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-3);
  font-size: 9px;
  line-height: 1;
  cursor: help;
}
.btn-dot {
  cursor: pointer;
  font-family: var(--ck-font);
}
.btn-dot:hover {
  color: var(--ck-accent);
  border-color: var(--ck-accent);
}
.help-card {
  margin: 6px 0 8px;
  padding: 10px 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
  font-size: 11px;
  line-height: 1.7;
  color: var(--ck-on-surface-2);
}
.help-card b {
  color: var(--ck-on-surface);
}
.help-card p {
  margin: 4px 0 0;
}
.help-card code {
  font-family: var(--ck-mono);
  font-size: 10px;
  padding: 1px 4px;
  border-radius: 4px;
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
}
.run-explain {
  margin-top: 6px;
  line-height: 1.6;
}
.env-presets {
  margin-top: 10px;
}
.env-presets-head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin-bottom: 6px;
}
.env-presets-label {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  flex: none;
}
.env-presets-tip {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  opacity: 0.8;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.env-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.env-chip {
  height: 24px;
  padding: 0 10px;
  border: 1px solid var(--ck-line);
  border-radius: 999px;
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  font-size: 11px;
  cursor: pointer;
}
.env-chip:hover {
  color: var(--ck-accent);
  border-color: var(--ck-accent);
}
.env-chip.active {
  background: var(--ck-accent-soft);
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
/* 场景说明卡：把「配哪几个、填成什么样」摊开给人看，不用再去搜 */
.env-scenario {
  margin-top: 8px;
  padding: 10px 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
}
.env-scenario-head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin-bottom: 6px;
}
.env-scenario-head b {
  font-size: 11px;
  color: var(--ck-on-surface);
}
.env-scenario-desc {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.env-scenario-rows {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
/* 弹窗只有 400 多像素宽：四列排不下（示例路径会被截成 "…VirtualMac…"），
   改成「KEY = 示例值」一行 + 说明一行，读起来更顺 */
.env-scenario-row {
  padding: 5px 0;
  font-size: 10px;
}
.env-scenario-row + .env-scenario-row {
  border-top: 1px dashed var(--ck-line);
}
.env-scenario-line {
  display: flex;
  align-items: baseline;
  gap: 6px;
  min-width: 0;
}
.env-scenario-k {
  color: var(--ck-accent);
  font-weight: 600;
  flex: none;
}
.env-scenario-eq {
  color: var(--ck-on-surface-3);
  flex: none;
}
.env-scenario-v {
  color: var(--ck-on-surface-2);
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.env-scenario-note {
  margin-top: 2px;
  color: var(--ck-on-surface-3);
  line-height: 1.55;
}
.env-scenario-foot {
  margin-top: 8px;
  padding-top: 8px;
  border-top: 1px dashed var(--ck-line);
  font-size: 10px;
  line-height: 1.7;
  color: var(--ck-on-surface-3);
}
.env-scenario-foot code {
  font-family: var(--ck-mono);
  font-size: 9px;
  padding: 1px 4px;
  border-radius: 4px;
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
}

/* 页头入口上的计数：运行中（accent）/ 失败（danger） */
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
.cmd-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  height: 100%;
}
.main {
  display: flex;
  flex: 1;
  min-height: 0;
}
.list {
  width: 640px;
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 2px;
  overflow: auto;
}
.divider {
  width: 1px;
  background: var(--ck-line);
  margin: 0 20px;
  flex: none;
  cursor: col-resize;
  position: relative;
}
.divider::after {
  content: '';
  position: absolute;
  inset: 0 -8px;
}
.divider:hover {
  background: var(--ck-accent);
}
.inspector {
  flex: 1;
  min-width: 0;
  overflow: auto;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.row {
  display: flex;
  align-items: center;
  gap: 12px;
  height: 52px;
  flex: none;
  padding: 0 10px 0 12px;
  border-radius: var(--ck-radius-m);
  cursor: default;
}
.row:hover {
  background: var(--ck-panel-sunken);
}
.row.selected {
  background: var(--ck-accent-soft);
}
.icon {
  width: 26px;
  height: 26px;
  border-radius: 7px;
  display: grid;
  place-items: center;
  color: #fff;
  font-size: 9px;
  font-family: var(--ck-mono);
  flex: none;
}
.text {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.name {
  font-size: 13px;
  font-weight: 500;
  color: var(--ck-on-surface);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.row.selected .name {
  color: var(--ck-accent);
}
.dir {
  font-size: 11px;
  font-family: var(--ck-mono);
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.state {
  flex: none;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  display: flex;
  align-items: center;
  gap: 5px;
}
.dot {
  width: 5px;
  height: 5px;
  border-radius: 3px;
}
.dot.running {
  background: var(--ck-success);
}
.dot.failed {
  background: var(--ck-danger);
}
.insp-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.insp-head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 500;
}
.badge {
  height: 18px;
  padding: 0 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  font-size: 11px;
  color: var(--ck-on-surface-2);
  line-height: 18px;
}
.run-badge {
  font-size: 11px;
  color: var(--ck-accent);
  white-space: nowrap;
}
.run-entry {
  position: relative;
}
.run-menu {
  position: absolute;
  top: 32px;
  right: 0;
  z-index: 60;
  width: 320px;
  max-height: 320px;
  overflow: auto;
  padding: 8px;
  border-radius: var(--ck-radius-l);
  border: 1px solid var(--ck-line-strong);
  background: var(--ck-panel);
  box-shadow: var(--ck-shadow-e3);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.run-menu-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 2px 4px 6px;
  font-size: 11px;
}
.run-menu-head b {
  color: var(--ck-on-surface-2);
  font-weight: 600;
}
.run-menu-empty {
  padding: 14px 4px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
  text-align: center;
}
.run-menu-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 8px;
  border-radius: var(--ck-radius-m);
  cursor: pointer;
  font-size: 12px;
}
.run-menu-row:hover {
  background: var(--ck-panel-sunken);
}
.run-menu-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ck-on-surface);
}
.run-menu-meta {
  flex: none;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.state-link {
  border: none;
  background: transparent;
  padding: 0;
  color: var(--ck-success);
  font-size: 11px;
  cursor: pointer;
}
.state-link:hover {
  text-decoration: underline;
}
.run-sessions {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 8px 10px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel-sunken);
}
.run-session-row {
  display: flex;
  align-items: center;
  gap: 6px;
}
.run-session-link {
  flex: 1;
  min-width: 0;
  border: none;
  background: transparent;
  padding: 0;
  text-align: left;
  color: var(--ck-accent);
  font-size: 11px;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.link {
  border: none;
  background: none;
  color: var(--ck-accent);
  font-size: 11px;
  cursor: pointer;
}
.link.danger {
  color: var(--ck-danger);
}
.spacer,
.spacer2 {
  flex: 1;
}
.mono {
  font-family: var(--ck-mono);
}
.body {
  margin: 0;
  padding: 10px 12px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  font-size: 11px;
  line-height: 18px;
  color: var(--ck-on-surface);
  white-space: pre-wrap;
  word-break: break-all;
}
.meta {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.meta > div {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
}
.meta span {
  color: var(--ck-on-surface-3);
}
.meta b {
  font-weight: 400;
  color: var(--ck-on-surface-2);
}
.section-label {
  font-size: 11px;
  color: var(--ck-on-surface-3);
  margin-top: 4px;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.field input,
.field textarea,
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
.field textarea {
  height: auto;
  padding: 6px 8px;
  resize: vertical;
}
.field-pair {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px 12px;
}
.field-pair .field {
  min-width: 0;
}
.field-pair .field > span {
  display: flex;
  align-items: center;
  min-width: 0;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.row-field {
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
}
.row-field input {
  width: 160px;
}
.preview {
  margin: 0;
  padding: 9px 12px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  font-size: 11px;
  line-height: 18px;
  color: var(--ck-on-surface-2);
  word-break: break-all;
}
.output {
  margin: 0;
  padding: 10px 12px;
  min-height: 96px;
  border-radius: var(--ck-radius-m);
  background: #0e1116;
  color: #c9d1d9;
  font-size: 11px;
  line-height: 18px;
  white-space: pre-wrap;
  word-break: break-all;
}
.actions {
  display: flex;
  gap: 8px;
}
.pill {
  height: 26px;
  padding: 0 12px;
  border: none;
  border-radius: 13px;
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 12px;
  cursor: pointer;
}
.pill.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 500;
}
.empty {
  padding: 32px 0;
  text-align: center;
  color: var(--ck-on-surface-3);
  font-size: 12px;
}
.hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
/* 多选态（brief A-03） */
.checkbox {
  width: 14px;
  height: 14px;
  flex: none;
  border: 1.5px solid var(--ck-line-strong);
  border-radius: 4px;
  display: inline-block;
}
.checkbox.on {
  background: var(--ck-accent);
  border-color: var(--ck-accent);
}
.row.checked {
  background: var(--ck-accent-soft);
}
.dep-hint {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 150px;
  display: inline-block;
}
/* 批量操作条：跟随列表宽度，不写死偏移（修掉 AppMgr 旧 bug 的延续） */
.batch-bar {
  position: sticky;
  bottom: 0;
  display: flex;
  align-items: center;
  gap: 10px;
  height: 56px;
  margin-top: auto;
  padding: 0 14px;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e2);
}
.batch-count {
  font-size: 12px;
  font-weight: 500;
  color: var(--ck-on-surface);
}
.ff {
  display: flex;
  align-items: center;
  gap: 5px;
  font-size: 11px;
  color: var(--ck-on-surface-2);
  cursor: pointer;
}
.spacer3 {
  flex: 1;
}
.chain-progress {
  font-size: 11px;
  color: var(--ck-accent);
}
.chain-progress.done {
  color: var(--ck-on-surface-3);
}
/* 管理弹窗 */
.scrim {
  position: fixed;
  inset: 0;
  background: var(--ck-scrim);
  z-index: 120;
  display: grid;
  place-items: center;
}
.mgr-dialog {
  width: 560px;
  max-height: 520px;
  overflow: auto;
  border-radius: var(--ck-radius-xl);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e3);
  padding: 20px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.insp-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.insp-head h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 500;
}
.mgr-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 10px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
}
.mgr-name {
  flex: none;
  max-width: 160px;
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mgr-count {
  flex: 1;
  min-width: 0;
  font-size: 10px;
  color: var(--ck-on-surface-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mgr-input {
  flex: 1;
  height: 26px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  padding: 0 8px;
  font-size: 12px;
  outline: none;
}
.kv-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.kv-row {
  display: flex;
  align-items: center;
  gap: 6px;
}
.kv-k,
.kv-v {
  flex: 1;
  min-width: 0;
  height: 30px;
  padding: 0 8px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  font-size: 11.5px;
  outline: none;
}
.kv-k:focus,
.kv-v:focus {
  border-color: var(--ck-accent);
}
.kv-eq {
  color: var(--ck-on-surface-3);
  font-size: 11px;
}
.kv-del {
  flex: none;
  width: 22px;
  height: 22px;
  border: none;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-3);
  cursor: pointer;
}
.kv-del:hover {
  background: var(--ck-danger-soft);
  color: var(--ck-danger);
}
.kv-add {
  align-self: flex-start;
  height: 26px;
  padding: 0 10px;
  border: 1px dashed var(--ck-line-strong);
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11px;
  cursor: pointer;
}
.kv-add:hover {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.env-text {
  width: 100%;
  height: 120px;
  resize: vertical;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  padding: 8px 10px;
  font-size: 12px;
  outline: none;
}
/* 环境弹窗：顶部标题与底部按钮固定，只有中间内容滚动。
   （分类管理弹窗共用 .mgr-dialog，所以这些覆盖只挂在 .env-dialog 上） */
.env-dialog {
  overflow: hidden;
  max-height: min(78vh, 620px);
}
.env-dialog .mgr-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  /* 滚动条别贴着圆角/边框 */
  padding-right: 2px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.env-dialog .mgr-body::-webkit-scrollbar {
  width: 8px;
}
.env-dialog .mgr-body::-webkit-scrollbar-thumb {
  background: var(--ck-line-strong);
  border-radius: 999px;
}
.env-dialog .dialog-actions {
  flex: none;
  padding-top: 10px;
  border-top: 1px solid var(--ck-line);
}
/* 场景应用方式：追加 / 替换 */
.env-mode {
  display: inline-flex;
  flex: none;
  border: 1px solid var(--ck-line);
  border-radius: 999px;
  overflow: hidden;
}
.env-mode button {
  height: 20px;
  padding: 0 8px;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 10px;
  cursor: pointer;
}
.env-mode button + button {
  border-left: 1px solid var(--ck-line);
}
.env-mode button:hover {
  color: var(--ck-accent);
}
.env-mode button.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 600;
}
.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
.hint {
  font-size: 11px;
  line-height: 18px;
  color: var(--ck-on-surface-3);
}
.spacer {
  flex: 1;
}
</style>
