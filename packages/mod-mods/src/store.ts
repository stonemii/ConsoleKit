/**
 * MOD 域状态切片。
 *
 * 列表顺序（sortOrder）只是展示/整理顺序，**不参与部署胜负**；
 * 冲突与覆盖由「覆盖规则」控制（没有规则时按 MOD 名兜底）。
 */
import { defineStore } from 'pinia'
import { ipc } from '@ck/kernel'

let undoTimer: ReturnType<typeof setTimeout> | null = null
/** 拖动排序请求序号：连续拖动时只让最后一次的后台刷新落地，避免旧响应把新顺序盖回去 */
let moveSeq = 0

export type InstallKind = 'hardlink' | 'copy'

export interface ModThumbItem {
  dataUrl: string | null
  error?: string
  cached?: boolean
}

export interface ModThumbsPayload {
  items: Record<string, ModThumbItem>
}

export interface DownloadRow {
  id: number
  game: string
  modId: number | null
  fileId: number | null
  name: string
  path: string
  bytes: number
  md5Ok: boolean | null
  status: 'queued' | 'downloading' | 'done' | 'error'
  error: string
  /** N 网文件声明的版本号（拿不到为空串） */
  version?: string
  createdAt: number
  fileExists: boolean
  /** 这个 MOD 是否已安装进当前游戏库（下载列表显示「已安装」标识） */
  installed?: boolean
}

export interface ModRow {
  id: string
  name: string
  /** 别名：列表显示用（留空 = 显示原名）；不参与冲突/依赖匹配 */
  alias?: string
  version: string
  author: string
  sourceUrl: string
  notes: string
  enabled: boolean
  /** 列表展示顺序（越小越靠前）；拖拽/上移下移只改它，没有部署语义 */
  sortOrder: number
  /** 'mod' = 正常 MOD；'divider' = 列表分割线（name 即标题） */
  kind: 'mod' | 'divider'
  categoryId: string | null
  empty: boolean
  installKind: InstallKind
  fileCount: number
  bytes: number
  overwrites: number
  overwrittenBy: number
  /** 真正落到游戏目录的文件数（开关生效的可见结果） */
  deployedFiles: number
  /** 所属 MOD 组（一个 MOD 可以属于多个组；整组启停语义） */
  tags: Array<{ id: string; name: string; color: number }>
  /** 标签（纯归类/展示/筛选，与 MOD 组是两套数据，没有启停语义） */
  labels: Array<{ id: string; name: string; color: number }>
  /** 安装时间（视图排序用，与加载顺序无关） */
  createdAt: number
  /** MOD 在库目录里的真实文件夹路径（空占位为空串） */
  stagingDir: string
  /** 覆盖规则：我覆盖了几个 / 被几个覆盖 */
  overrideOut: number
  overrideIn: number
  /** 声明的依赖（按 MOD 名；关系视图/依赖角标直接读它，不用一条条问后端） */
  requires?: string[]
  /** 是否有 N 网来源（用于展示「从 N 网获取依赖」） */
  nexusSource?: boolean
  /** 解析后的 N 网游戏 slug 与 MOD id（详情页跳 N 网下载页） */
  nexusGame?: string
  nexusModId?: number | null
}

export interface OverrideRow {
  id: string
  name: string
  /** 对面覆盖我（配这条会成环） */
  coversMe: boolean
  /** 我覆盖对面 */
  iCover: boolean
  /** 两个 MOD 的同路径文件数（真正会互相覆盖的） */
  sharedFiles: number
}

export interface NexusRequirementRow {
  name: string
  modId: number | null
  url: string
  /** 跳转页面（前置框架统一给 N 网页面；普通依赖给 N 网 / 外链地址） */
  pageUrl?: string
  notes: string
  kind: 'mod' | 'external' | 'dlc'
  inLibrary: boolean
  enabled: boolean
  localId?: string | null
  /** 若这条依赖对应本游戏的前置框架（如 RED4ext / CET），给出框架名，可一键从 GitHub 安装 */
  framework?: string | null
  /** 该框架是否有可自动下载的官方 GitHub 发布包 */
  canDownload?: boolean
}

export interface NexusRequirementsPayload {
  game: string
  modId: number
  modName: string
  items: NexusRequirementRow[]
}

export interface TagRow {
  id: string
  name: string
  color: number
  /** 这个组里的 MOD 数 */
  count: number
  /** 其中已启用的数量 */
  enabledCount: number
}

export interface LabelRow {
  id: string
  name: string
  color: number
  /** 打了这个标签的 MOD 数 */
  count: number
}

export interface CategoryRow {
  id: string
  name: string
  /** 二级分类的父分类 id；一级分类为空串 */
  parentId?: string
  /** 显示名：一级 = 名称；二级 = 一级>二级 */
  fullName?: string
  sort: number
  color: number
  count: number
}

export interface GameRow {
  id: string
  name: string
  active: boolean
  loadOrderKind: 'modlist' | 'none'
  notes: string
  frameworkCount: number
  roots: string[]
  /** 这款游戏的 MOD 数量（画廊卡片显示） */
  modCount: number
  hasCover: boolean
}

export interface GameListPayload {
  /** 是否已经选过游戏：没选过就停在画廊 */
  chosen: boolean
  activeGameId: string
  items: GameRow[]
}

export interface ModsSettings {
  /** 当前游戏（描述表里的 id） */
  gameId: string
  gameName: string
  /** 加载顺序是否能被干预 */
  loadOrderKind: 'modlist' | 'none'
  gameDir: string
  modsDir: string
  installKind: InstallKind
  /** 同时下载的最大任务数（全局设置，默认 5，范围 1–10） */
  downloadConcurrency: number
  gameDirExists: boolean
  manifestDir: string
  backupDir: string
}

export interface ConflictItem {
  rel: string
  /** 胜负是「覆盖规则」定的（否则按 MOD 名兜底） */
  byRule: boolean
  chain: Array<{ modId: string; name: string; order: number }>
}

export interface ResourceConflict {
  hash: string
  count: number
  mods: string | null
  /** 涉及的 archive 文件名（逗号分隔），来自 mods_archive_entry.archive_rel */
  archives: string | null
}

export interface Conflicts {
  pathLevel: { total: number; items: ConflictItem[] }
  resourceLevel: { total: number; items: ResourceConflict[] }
}

export interface DriftResult {
  ok: number
  missing: number
  modified: number
  drifted: number
  samples: Array<{ rel: string; state: string }>
}

export interface DeployResult {
  linked: number
  copied: number
  downgraded: number
  backedUp: number
  conflicts: number
  failed: number
  purged?: { removed: number; restored: number }
  /** 用户中途取消时为 true（已落盘的文件不回滚，但会如实报告进度） */
  cancelled?: boolean
  done?: number
  total?: number
}

export interface InstallPreview {
  files: number
  bytes: number
  wrapper: string | null
  roots: Array<{ root: string; files: number; bytes: number }>
  sample: string[]
  unknownRoot: boolean
}

export interface LoadOrderItem {
  file: string
  order: number
  mod: string
}

export interface LoadOrder {
  archives: LoadOrderItem[]
  redmods: Array<{ folder: string; mod: string }>
  modlistWritten: boolean
}

export interface FrameworkItem {
  name: string
  path: string
  /** 是否已安装：游戏目录已有文件，或库里已装且启用（等待点「部署」写入游戏目录） */
  present: boolean
  /** 游戏目录里已有该框架文件（真正部署过） */
  deployed?: boolean
  /** MOD 库里已有同名前置框架条目（无论是从 GitHub 自动下载还是手动安装） */
  inLibrary?: boolean
  enabled?: boolean
  required: boolean
  /** 官方 GitHub 仓库（owner/repo）；仅用于依赖里的 GitHub 外链识别 */
  repo?: string | null
  /** 对应的 N 网 MOD id（null 表示随游戏附带或 N 网没有条目） */
  nexusModId?: number | null
  /** 是否支持在部署中心一键从 N 网下载 */
  canDownload?: boolean
  /** N 网页面（免费账号手动点 Mod Manager Download 用） */
  pageUrl?: string | null
}

export interface ProfileRow {
  id: string
  name: string
  createdAt: number
  enabledCount: number
}

export type DeployStatus = 'none' | 'undeployed' | 'partial' | 'deployed'

export interface ModsStatus {
  settings: ModsSettings
  counts: { mods: number; enabled: number; categories: number; empty: number }
  /** 游戏目录与 MOD 库是否同卷：false 时硬链接会降级为复制 */
  sameVolume: boolean
  /** 依据部署计划文件数与实际部署清单比对得出的部署状态 */
  deployStatus: DeployStatus
  /** 库里有改动、还没点「部署」：true 时界面提示待部署 */
  deployPending: boolean
  /** 最近一次导致待部署的改动（安装 MOD / 启用 MOD / 覆盖规则变更 …） */
  deployReason: string
  /** 启用 MOD 计划部署的文件数 */
  deployFiles: number
  /** mods_deployed 清单中实际记录的文件数 */
  deployedFiles: number
}

export const useModsStore = defineStore('mods', {
  state: () => ({
    items: [] as ModRow[],
    categories: [] as CategoryRow[],
    settings: null as ModsSettings | null,
    counts: { mods: 0, enabled: 0, categories: 0, empty: 0 },
    sameVolume: true,
    deployStatus: 'none' as DeployStatus,
    deployPending: false,
    deployReason: '',
    deployFiles: 0,
    deployedFiles: 0,
    games: [] as GameRow[],
    tags: [] as TagRow[],
    labels: [] as LabelRow[],
    /** N 网 key 状态（只有有没有 + 尾号，绝不回明文） */
    nexus: { hasKey: false, keyHint: '' } as { hasKey: boolean; keyHint: string },
    /** MOD 缩略图 data URL（key = mods_item.id）。命中后端磁盘缓存则不耗 N 网 API 配额 */
    thumbs: {} as Record<string, string>,
    /** N 网 nxm 下载记录（成功 + 失败；后端 mods_download 表，最多 200 条） */
    downloads: [] as DownloadRow[],
    /** 是否已选过游戏（画廊是否自动跳过） */
    chosen: false,
    activeGameId: '', 
    loading: false,
    error: '',
    notice: '',
    noticeTone: 'info' as 'info' | 'error',
    /** 可撤销操作的"撤销"入口（例如误点启停、误归类） */
    noticeUndo: null as null | { label: string; run: () => void | Promise<void> },
  }),

  getters: {
    /** 真正的 MOD（排除列表分割线） */
    mods: (state) => state.items.filter((i) => i.kind !== 'divider'),
    /** 按分类计数，未分类归到 null 键（分割线不算） */
    byCategory(state): Record<string, number> {
      const out: Record<string, number> = {}
      for (const it of state.items) {
        if (it.kind === 'divider') continue
        const k = it.categoryId ?? ''
        out[k] = (out[k] ?? 0) + 1
      }
      return out
    },
    enabledCount: (state) => state.items.filter((i) => i.kind !== 'divider' && i.enabled).length,
    /** 未分类条数（左栏单独列出） */
    uncategorized(): number {
      return this.byCategory[''] ?? 0
    },
  },

  actions: {
    flash(tone: 'info' | 'error', msg: string, undo?: { label: string; run: () => void | Promise<void> }) {
      this.noticeTone = tone
      this.notice = msg
      this.noticeUndo = undo ?? null
      if (undoTimer) clearTimeout(undoTimer)
      if (undo) {
        // 有撤销入口的提示留久一点（9s），不然后悔之前就没了
        undoTimer = setTimeout(() => {
          if (this.notice === msg) this.clearNotice()
        }, 9000)
      }
    },
    clearNotice() {
      this.notice = ''
      this.noticeUndo = null
      if (undoTimer) clearTimeout(undoTimer)
    },
    async runUndo() {
      const u = this.noticeUndo
      if (!u) return
      this.clearNotice()
      await u.run()
    },

    async load() {
      this.loading = true
      this.error = ''
      try {
        const [status, mods, cats] = await Promise.all([
          ipc<ModsStatus>('mods', 'status'),
          ipc<{ items: ModRow[] }>('mods', 'mod_list'),
          ipc<{ items: CategoryRow[] }>('mods', 'category_list'),
        ])
        this.settings = status.settings
        const g = await ipc<GameListPayload>('mods', 'game_list')
        this.games = g.items ?? []
        this.chosen = g.chosen
        this.activeGameId = g.activeGameId
        const t = await ipc<{ items: TagRow[] }>('mods', 'tag_list')
        this.tags = t.items ?? []
        this.nexus = await ipc<{ hasKey: boolean; keyHint: string }>('mods', 'nexus_status')
        this.counts = status.counts
        this.sameVolume = status.sameVolume
        this.deployStatus = status.deployStatus
        this.deployPending = !!status.deployPending
        this.deployReason = status.deployReason ?? ''
        this.deployFiles = status.deployFiles
        this.deployedFiles = status.deployedFiles
        const l = await ipc<{ items: LabelRow[] }>('mods', 'label_list')
        this.labels = l.items ?? []
        this.items = mods.items ?? []
        this.categories = cats.items ?? []
      } catch (e) {
        this.error = String(e)
      } finally {
        this.loading = false
      }
    },

    async saveSettings(
      patch: Partial<
        Pick<ModsSettings, 'gameId' | 'gameDir' | 'modsDir' | 'installKind' | 'downloadConcurrency'>
      >
    ) {
      this.settings = await ipc<ModsSettings>('mods', 'settings_set', patch as Record<string, unknown>)
      await this.load()
    },

    /** 画廊里点封面：记下选择，下次直接进这款 */
    async chooseGame(id: string) {
      await ipc('mods', 'game_choose', { id })
      await this.load()
    },

    /** 封面图（后端读成 data URL，避免为一张图开放 asset 协议） */
    async gameCover(id: string): Promise<string | null> {
      try {
        const r = await ipc<{ dataUrl: string | null }>('mods', 'game_cover', { id })
        return r.dataUrl ?? null
      } catch {
        return null
      }
    },

    /** 设/清封面（传 null 清空） */
    async setGameCover(id: string, path: string | null) {
      await ipc('mods', 'game_set_cover', { id, path: path ?? '' })
      await this.load()
    },

    /** 切游戏：各游戏的目录/库/安装方式互不共用 */
    async setGame(gameId: string) {
      await this.saveSettings({ gameId })
    },

    async saveCategory(payload: { id?: string; name: string; color?: number; parentId?: string }) {
      await ipc('mods', 'category_save', payload as Record<string, unknown>)
      await this.load()
    },

    async removeCategory(id: string) {
      const r = await ipc<{ movedToUncategorized: number }>('mods', 'category_remove', { id })
      await this.load()
      return r
    },

    /** 空 MOD 占位：给手改文件留容器 */
    async createEmpty(name: string, categoryId?: string | null) {
      const r = await ipc<{ id: string }>('mods', 'mod_create_empty', {
        name,
        categoryId: categoryId ?? undefined,
      })
      await this.load()
      return r
    },

    /** 改元信息：名字 / 分类（传空串移回未分类）/ 备注 / 版本 / 来源 */
    /** 部署历史（倒序，最多 30 条） */
    async deployHistory() {
      return await ipc<{
        items: Array<{
          id: number
          at: number
          kind: string
          ok: boolean
          detail: string
          mods: number
          enabled: number
          rollbackable: boolean
        }>
      }>('mods', 'deploy_history')
    },

    /** 回到某次部署的状态并重新部署 */
    async deployRollback(id: number) {
      const r = await ipc<{ applied: number; missing: number; deploy: DeployResult }>(
        'mods',
        'deploy_rollback',
        { id }
      )
      await this.load()
      return r
    },

    /** 重复检测：整包重复 + 跨 MOD 的同内容文件 */
    async findDuplicates() {
      return await ipc<{
        wholeGroups: Array<{ mods: Array<{ id: string; name: string }> }>
        sameFiles: Array<{ rel: string; hash: string; modIds: string[] }>
        sameFileCount: number
      }>('mods', 'mods_find_duplicates')
    },

    /** 某条 MOD 的依赖声明 + 它们在库里的状态 */
    async requireList(id: string) {
      const r = await ipc<{
        items: Array<{ name: string; inLibrary: boolean; enabled: boolean }>
      }>('mods', 'require_list', { id })
      return r.items ?? []
    },

    /** 整体替换依赖声明（按名字） */
    async requireSet(id: string, names: string[]) {
      const r = await ipc<{ count: number }>('mods', 'require_set', { id, names })
      await this.load()
      return r
    },

    /** 全库依赖体检（只看启用中的 MOD） */
    async checkRequires() {
      return await ipc<{
        missing: Array<{ modId: string; mod: string; require: string }>
        disabled: Array<{ modId: string; mod: string; require: string }>
        ok: boolean
      }>('mods', 'mods_check_requires')
    },

    /** 检查有 N 网来源的 MOD 是否有新版 */
    async checkUpdates() {
      return await ipc<{
        checked: number
        updates: number
        items: Array<{
          id: string
          name: string
          game: string
          modId: number
          currentFileId: number | null
          latestFileId: number
          latestVersion: string
          latestFileName: string
          hasUpdate: boolean
          page: string
        }>
        failed: Array<{ id: string; name: string; error: string }>
      }>('mods', 'nexus_check_updates')
    },

    /** 改元数据（名字/分类/版本/作者/来源/备注） */
    async updateMod(
      id: string,
      patch: {
        name?: string
        alias?: string
        categoryId?: string
        version?: string
        author?: string
        notes?: string
        sourceUrl?: string
      }
    ) {
      const r = await ipc<{ ok: boolean; updated: number }>('mods', 'mod_update', {
        id,
        ...patch,
      })
      await this.load()
      return r
    },

    /** 开关：只改库状态并标记待部署，游戏目录要等用户点「部署」才变化 */
    async setEnabled(id: string, enabled: boolean) {
      const r = await ipc<{ id: string; enabled: boolean; pending?: boolean }>(
        'mods',
        'mod_set_enabled',
        { id, enabled }
      )
      await this.load()
      return r
    },

    /** 新建/改名标记（同名不会重复建，后端会返回已有 id） */
    async saveTag(payload: { id?: string; name: string; color?: number }) {
      const r = await ipc<{ id: string; existing?: boolean }>(
        'mods',
        'tag_save',
        payload as Record<string, unknown>
      )
      await this.load()
      return r
    },

    async removeTag(id: string) {
      await ipc('mods', 'tag_remove', { id })
      await this.load()
    },

    /** 设置某个 MOD 的标记集合（整体覆盖） */
    async setModTags(modId: string, tagIds: string[]) {
      await ipc('mods', 'mod_set_tags', { id: modId, tagIds })
      await this.load()
    },

    /** 整体设置某个 MOD 组的成员（组管理弹窗里勾选一批后保存） */
    async setGroupMembers(tagId: string, modIds: string[]) {
      const r = await ipc<{ tagId: string; count: number }>('mods', 'tag_set_members', {
        tagId,
        modIds,
      })
      await this.load()
      return r
    },

    /** 新建/改名标签（同名不重复建） */
    async saveLabel(payload: { id?: string; name: string; color?: number }) {
      const r = await ipc<{ id: string; existing?: boolean }>(
        'mods',
        'label_save',
        payload as Record<string, unknown>
      )
      await this.load()
      return r
    },

    async removeLabel(id: string) {
      await ipc('mods', 'label_remove', { id })
      await this.load()
    },

    /** 设置某个 MOD 的标签集合（整体覆盖） */
    async setModLabels(modId: string, labelIds: string[]) {
      await ipc('mods', 'mod_set_labels', { id: modId, labelIds })
      await this.load()
    },

    /** 整体设置某个标签的成员（标签管理弹窗里勾选一批后保存） */
    async setLabelMembers(labelId: string, modIds: string[]) {
      const r = await ipc<{ labelId: string; count: number }>('mods', 'label_set_members', {
        labelId,
        modIds,
      })
      await this.load()
      return r
    },

    /** 新增分割线 = 新建分类（分割线下的 MOD 自动归入该分类）；parentId 给出时建二级 */
    async addDivider(title: string, afterId?: string | null, parentId?: string | null) {
      const r = await ipc<{ id: string; categoryId: string; name: string }>('mods', 'divider_add', {
        title,
        afterId: afterId ?? undefined,
        parentId: parentId ?? undefined,
      })
      await this.load()
      return r
    },

    /** 停用/启用一个 MOD 组 = 把组员各自设成停用/启用（只改库状态，部署需点「部署」） */
    async groupSetEnabled(id: string, enabled: boolean) {
      const r = await ipc<{ affected: number; enabled: boolean; pending?: boolean }>(
        'mods',
        'group_set_enabled',
        { id, enabled }
      )
      await this.load()
      return r
    },

    /** 磁盘重扫：孤儿目录 / 失效记录；adopt=true 时把孤儿收编成 MOD */
    async rescan(adopt = false) {
      const r = await ipc<{
        orphans: Array<{ dir: string; path: string; files: number; bytes: number }>
        missing: Array<{ id: string; name: string }>
        adopted: number
      }>('mods', 'mods_rescan', { adopt })
      if (adopt) await this.load()
      return r
    },

    /** 删除磁盘上的孤儿目录（仅限 MOD 库根目录下、库里没有记录引用的目录） */
    async deleteOrphan(path: string) {
      return await ipc<{ ok: boolean; path: string; files: number; bytes: number }>(
        'mods',
        'orphan_delete',
        { path }
      )
    },

    /** 导出清单（JSON 文本，交给保存对话框） */
    async exportManifest() {
      return await ipc<Record<string, unknown>>('mods', 'manifest_export')
    },

    /** 导入清单（按名字匹配已有 MOD） */
    async importManifest(path: string) {
      const r = await ipc<{
        matched: number
        missing: string[]
        categoriesCreated: number
        groupsCreated: number
        labelsCreated?: number
        overrides: number
      }>('mods', 'manifest_import', { path })
      await this.load()
      return r
    },

    /** 取消正在进行的部署（下一个文件处停下） */
    async deployCancel() {
      await ipc('mods', 'deploy_cancel', {})
    },

    /** 批量启用/停用：只改库状态并标记待部署 */
    async bulkSetEnabled(ids: string[], enabled: boolean) {
      const r = await ipc<{ affected: number; enabled: boolean; pending?: boolean }>(
        'mods',
        'mod_bulk_set_enabled',
        { ids, enabled }
      )
      await this.load()
      return r
    },

    /** 批量归类（categoryId 为 null = 未分类） */
    async bulkSetCategory(ids: string[], categoryId: string | null) {
      const r = await ipc<{ affected: number }>('mods', 'mod_bulk_set_category', {
        ids,
        categoryId,
      })
      await this.load()
      return r
    },

    /** 批量加入一个 MOD 组 */
    async bulkAddGroup(ids: string[], groupId: string) {
      const r = await ipc<{ affected: number }>('mods', 'mod_bulk_add_group', { ids, groupId })
      await this.load()
      return r
    },

    /** 保存 N 网 API key（空串 = 清除） */
    /** 刷新下载列表（按时间倒序） */
    async loadDownloads(): Promise<DownloadRow[]> {
      const r = await ipc<{ items: DownloadRow[] }>('mods', 'download_list', {})
      this.downloads = r?.items ?? []
      return this.downloads
    },

    /** 删除一条下载记录；deleteFile=true 时连同磁盘压缩包一起删除 */
    async removeDownload(id: number, deleteFile = false) {
      const r = await ipc<{ removed: number; fileDeleted?: boolean }>('mods', 'download_remove', {
        id,
        deleteFile,
      })
      await this.loadDownloads()
      return r
    },

    /** 清空已完成/失败的下载记录（不删磁盘文件） */
    async clearDownloads() {
      await ipc('mods', 'download_clear', {})
      await this.loadDownloads()
    },

    /** 把 nxm 链接加入后端下载队列（立即返回，下载进度与完成通过事件通知） */
    async enqueueNxm(url: string) {
      return await ipc<{
        id: number
        status: string
        game: string
        modId: number
        fileId: number
      }>('mods', 'nxm_enqueue', { url })
    },

    /** 应用内直接下载某个 N 网 MOD（依赖列表一键加入下载队列；需要 N 网 API key，直接下载需 Premium） */
    async enqueueNexusMod(game: string, modId: number) {
      return await ipc<{
        id: number
        status: string
        game: string
        modId: number
        fileId: number
      }>('mods', 'nxm_enqueue_mod', { game, modId })
    },

    async setNexusKey(key: string) {
      this.nexus = await ipc<{ hasKey: boolean; keyHint: string }>('mods', 'nexus_set_key', { key })
    },

    /** 当前 N 网/下载走的网络出口（系统代理 / 环境变量 / 直连） */
    async nexusNetworkInfo() {
      return await ipc<{
        source: 'windows-system' | 'env' | 'direct' | 'local'
        proxy: string | null
        envVar: string | null
        label: string
      }>('mods', 'nexus_network_info')
    },

    /**
     * 取 MOD 缩略图（按 MOD 行 id）。
     * 后端：命中本地缓存直接回；否则用 N 网 API key 取 `thumbnail_url`/`picture_url` 落盘再回。
     * 没有 N 网来源的 MOD 回 `dataUrl: null`（前端继续用程序化封面），单条失败不抛整批。
     */
    async thumbsFor(
      ids: string[],
      refresh = false
    ): Promise<Record<string, { dataUrl: string | null; error?: string }>> {
      if (!ids.length) return {}
      const r = await ipc<ModThumbsPayload>('mods', 'mod_thumbnails', { ids, refresh })
      const items = r?.items ?? {}
      for (const [id, v] of Object.entries(items)) {
        if (v?.dataUrl) this.thumbs[id] = v.dataUrl
      }
      return items
    },

    /**
     * 处理一条 nxm:// 链接：换直链 → 下载 → MD5 校验。
     * 返回的 path 直接喂给安装队列（不在下载阶段解压）。
     */
    async nxmDownload(url: string) {
      return await ipc<{
        path: string
        name: string
        bytes: number
        md5: string
        md5Expected: string | null
        md5Ok: boolean | null
        game: string
        modId: number
        fileId: number
      }>('mods', 'nxm_download', { url })
    },

    /** 某条 MOD 的覆盖选项：谁能覆盖谁、有多少同路径文件 */
    async overrideList(id: string): Promise<OverrideRow[]> {
      const r = await ipc<{ items: OverrideRow[] }>('mods', 'override_list', { id })
      return r.items ?? []
    },

    /** 设置「我覆盖谁」（整体覆盖出边；成环会被拒绝） */
    async overrideSet(id: string, loserIds: string[]) {
      const r = await ipc<{ count: number; pending?: boolean }>('mods', 'override_set', {
        id,
        loserIds,
      })
      await this.load()
      return r
    },

    /** 轻量刷新列表（只拉 mod_list + category_list）：拖动排序后不跑整包 load，避免卡顿 */
    async refreshModsLight(seq?: number) {
      try {
        const [mods, cats] = await Promise.all([
          ipc<{ items: ModRow[] }>('mods', 'mod_list'),
          ipc<{ items: CategoryRow[] }>('mods', 'category_list'),
        ])
        if (seq !== undefined && seq !== moveSeq) return
        this.items = mods.items ?? []
        this.categories = cats.items ?? []
      } catch {
        /* 轻量刷新失败不影响下次 load */
      }
    },

    /** 拖动落点：插到 beforeId 之前（beforeId 为空 = 放最后）。只改列表展示顺序 */
    async moveMod(id: string, beforeId: string | null) {
      const seq = ++moveSeq
      const prev = this.items
      const idx = prev.findIndex((x) => x.id === id)
      // 先乐观重排本地列表：松手即到位，不等往返 + 整包刷新，拖动手感不卡
      if (idx >= 0) {
        const moving = prev[idx]
        const rest = prev.filter((x) => x.id !== id)
        let pos = rest.length
        if (beforeId) {
          const p = rest.findIndex((x) => x.id === beforeId)
          if (p >= 0) pos = p
        }
        rest.splice(pos, 0, moving)
        this.items = rest
      }
      try {
        const r = await ipc<{ id: string; sortOrder: number }>('mods', 'mod_move', {
          id,
          beforeId: beforeId ?? '',
        })
        // 落点跨过分割线时后端会同步分类：后台拉一次轻量列表对齐分类列，不阻塞拖动
        if (seq === moveSeq) void this.refreshModsLight(seq)
        return r
      } catch (e) {
        this.items = prev
        if (seq === moveSeq) await this.refreshModsLight(seq)
        throw e
      }
    },

    /** 安装前预览：只看压缩包结构，不落盘 */
    async inspectZip(path: string): Promise<InstallPreview> {
      return await ipc<InstallPreview>('mods', 'install_inspect', { path })
    },

    async installZip(
      path: string,
      name?: string,
      categoryId?: string | null,
      nexus?: { game: string; modId: number; fileId: number }
    ) {
      const r = await ipc<{ id: string; files: number; archives: number; resources: number }>(
        'mods',
        'install_zip',
        { path, name, categoryId: categoryId ?? undefined, nexus }
      )
      await this.load()
      return r
    },

    async deploy(): Promise<DeployResult> {
      const r = await ipc<DeployResult>('mods', 'deploy')
      await this.load()
      return r
    },

    async undeploy() {
      const r = await ipc<{ removed: number; restored: number }>('mods', 'undeploy')
      await this.load()
      return r
    },

    async uninstall(id: string) {
      const r = await ipc<{
        purged: { removed: number; restored: number; skipped?: boolean }
        redeploy: DeployResult | null
        deploySkipped?: boolean
        pending?: boolean
      }>('mods', 'uninstall', { id })
      await this.load()
      return r
    },

    async drift(): Promise<DriftResult> {
      return await ipc<DriftResult>('mods', 'drift')
    },

    async conflicts(): Promise<Conflicts> {
      return await ipc<Conflicts>('mods', 'conflicts')
    },

    async loadOrder(): Promise<LoadOrder> {
      return await ipc<LoadOrder>('mods', 'load_order')
    },

    async frameworks(): Promise<{
      game: string
      items: FrameworkItem[]
      warnings: string[]
      notes: string
    }> {
      return await ipc<{ game: string; items: FrameworkItem[]; warnings: string[]; notes: string }>(
        'mods',
        'frameworks'
      )
    },

    /** 自动下载并安装一个缺失的前置框架（N 网 MAIN 文件 → 入库 → 启用；Premium 直连） */
    async frameworkDownload(name: string) {
      return await ipc<{
        name: string
        status: 'installed' | 'enabled' | 'present'
        modId?: string
        version?: string
        tag?: string
        asset?: string
        bytes?: number
        path?: string
        nexusModId?: number
        pageUrl?: string
        skipped?: boolean
      }>('mods', 'framework_download', { name })
    },

    /** 回填库里已有 N 网来源但缺版本号的旧 MOD（N 网文件元数据） */
    async fillVersions(): Promise<{ checked: number; updated: number; failed: string[] }> {
      return await ipc<{ checked: number; updated: number; failed: string[] }>(
        'mods',
        'nexus_fill_versions'
      )
    },

    /** 从 N 网读取某个 MOD 的依赖列表（公开 GraphQL v2，不需要 key） */
    async nexusRequirements(id: string): Promise<NexusRequirementsPayload> {
      return await ipc<NexusRequirementsPayload>('mods', 'nexus_requirements', { id })
    },

    /** 存当前「启用集合 + 列表顺序」为 Profile */
    async profileSave(name: string) {
      const r = await ipc<{ id: string }>('mods', 'profile_save', { name })
      return r
    },

    async profileApply(id: string) {
      const r = await ipc<{ applied: number }>('mods', 'profile_apply', { id })
      await this.load()
      return r
    },

    async profileRemove(id: string) {
      await ipc('mods', 'profile_remove', { id })
    },

    async fileTree(id: string): Promise<Array<{ rel: string; size: number }>> {
      const r = await ipc<{ items: Array<{ rel: string; size: number }> }>('mods', 'file_tree', { id })
      return r.items ?? []
    },

    async remove(id: string) {
      await ipc('mods', 'mod_remove', { id })
      await this.load()
    },
  },
})
