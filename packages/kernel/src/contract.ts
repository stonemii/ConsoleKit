/**
 * 模块契约 —— 插件式的唯一入口（方案 §3.1）
 * 模块只实现本契约；壳只消费本契约。契约之外的任何跨模块引用都违反 R2/R7。
 */
import type { Component } from 'vue'
import type { Pinia } from 'pinia'

export type DomainId = 'app' | 'skill' | 'command' | 'bookmark' | 'clippings' | 'mods' | 'screenshot' | 'notes'

/** brief §2 统一实体状态 */
export type AssetState = 'idle' | 'running' | 'syncing' | 'error' | 'disabled' | 'missing'

/** 首页入口卡（W-01）的数据源：体量 + 状态点 */
export interface DomainStats {
  count: number
  status: AssetState
}

export interface PaletteItem {
  id: string
  kind: 'action' | 'entity' | 'history'
  title: string
  subtitle?: string
  /** 供面板分组与 kind 徽标渲染 */
  domain: DomainId | 'shell'
}

/** 模块自带的路由片：壳按 registry 加前缀 /:domain/... */
export interface DomainRoute {
  name: string
  path: string
  component: Component
}

export interface ShortcutDef {
  id: string
  /** G-02 要求键位语义双端一致，仅修饰键不同 */
  keys: { mac: string; win: string }
  scope: 'global' | DomainId
  action: string
}

export interface PaletteProvider {
  /** 模块内做自己的模糊匹配（120ms 防抖由壳统一做） */
  search(query: string): PaletteItem[]
}

/** 命令面板里的一条快捷命令（模块自报，壳负责跳转） */
export interface PaletteCommand {
  /** 输入 `/run` 这样的触发串 */
  cmd: string
  label: string
  /** 目标路由：路径 + 可选 query（如 `/command/runs` + `{ tab: 'failed' }`） */
  to: string | { path: string; query?: Record<string, string> }
}

export interface DomainModule {
  id: DomainId

  /** 域的中文名（壳用它生成导航/「上次停在」文案，不再硬编码映射表） */
  title: string

  routes: DomainRoute[]

  /** 首页入口卡：卡片内容模块自己渲染，壳只给位置 */
  hubCard: Component

  /**
   * 首页上的额外区块（快速启动、运行中心…），模块自己渲染。
   * 拔掉模块时这些区块自动消失——壳不该为了某个域的首页内容去 import 那个域。
   */
  hubSections?: Component[]

  /** 命令面板快捷命令（`/run` `/failed`…），同样由模块自报 */
  commands?: PaletteCommand[]

  palette: PaletteProvider

  /** Pinia 切片，壳负责 install */
  installStore?: (ctx: { pinia: Pinia }) => void

  shortcuts?: ShortcutDef[]

  /** 首页统计（并行调用，见方案 §6.3：不跨域联表） */
  stats(): Promise<DomainStats>

  /** 生命周期：进入 / 离开域视图 */
  onActivate?: () => void | Promise<void>
  onDeactivate?: () => void

  /**
   * 退出守卫（可选）：应用关闭前壳会依次询问各域。
   * prompt 返回提示表示「现在退出有未完成的后台任务」；用户选择「同时停止并退出」时壳调用 stopAll()。
   */
  quitGuard?: () => {
    prompt: () => { title: string; message: string; detail?: string; stopLabel?: string } | null
    stopAll: () => Promise<void>
  }
}
