/**
 * 模块底色与身份信息（壳级视觉元数据）。
 *
 * 参考 game-accelerator / 启动器式布局：每个模块有自己的环境底色、强调色和图标；
 * 首页卡片的色块、顶部图标条的高亮、模块页左栏的图标瓦片都从这里取，避免三处各写一套。
 * 这里只放展示层信息，不影响 DomainModule 契约与模块业务。
 */

export interface ModuleSkin {
  id: string
  title: string
  /** 英文小标（左栏副标题 / 首页卡片眉题） */
  en: string
  desc: string
  /** 模块强调色（亮色，用于深色底上的文字/描边/选中态） */
  accent: string
  /** 顶部与卡片用的强调色伴随色 */
  accent2: string
  /** 整页环境底色（多层渐变，铺在 app-root 上） */
  bg: string
  /** 图标瓦片渐变 */
  tile: string
  /** 瓦片上的图标颜色 */
  tileInk: string
  /** 统计单位（首页卡片 / 模块左栏） */
  unit: string
}

const SKINS: Record<string, ModuleSkin> = {
  home: {
    id: 'home',
    title: '我的工作台',
    en: 'WORKBENCH',
    desc: '常用模块、时间与日历的总览入口',
    accent: '#a5c8ff',
    accent2: '#6f9cff',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(83, 130, 196, 0.55) 0%, transparent 56%), radial-gradient(90% 75% at 96% 100%, rgba(53, 88, 142, 0.5) 0%, transparent 60%), linear-gradient(160deg, #2d3e54 0%, #1a2636 55%, #111925 100%)',
    tile: 'linear-gradient(155deg, #ffffff 0%, #dde7f6 100%)',
    tileInk: '#152032',
    unit: '个模块',
  },
  app: {
    id: 'app',
    title: '应用',
    en: 'APPLICATION LIBRARY',
    desc: '本机应用库 · 分类、收藏与一键启动',
    accent: '#94adff',
    accent2: '#5f7cf5',
    bg: 'radial-gradient(120% 85% at 12% 0%, rgba(86, 110, 232, 0.5) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(122, 88, 220, 0.42) 0%, transparent 60%), linear-gradient(160deg, #26325a 0%, #171f3b 58%, #101528 100%)',
    tile: 'linear-gradient(155deg, #8aa4ff 0%, #3f5fe0 100%)',
    tileInk: '#ffffff',
    unit: '个应用',
  },
  skill: {
    id: 'skill',
    title: '技能',
    en: 'SKILLS',
    desc: '技能包 · 元数据、依赖与编辑器',
    accent: '#d6a5ff',
    accent2: '#a06bff',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(156, 100, 226, 0.5) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(214, 112, 196, 0.35) 0%, transparent 60%), linear-gradient(160deg, #3e2b50 0%, #261a36 58%, #17101f 100%)',
    tile: 'linear-gradient(155deg, #d3a4ff 0%, #814ee0 100%)',
    tileInk: '#ffffff',
    unit: '个技能',
  },
  command: {
    id: 'command',
    title: '命令',
    en: 'COMMANDS',
    desc: '常用命令库 · 运行中心与终端',
    accent: '#62e3cf',
    accent2: '#22b5b0',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(44, 176, 168, 0.46) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(72, 140, 200, 0.35) 0%, transparent 60%), linear-gradient(160deg, #173a41 0%, #0f252c 58%, #0a171c 100%)',
    tile: 'linear-gradient(155deg, #6ff0dc 0%, #159a9a 100%)',
    tileInk: '#04211f',
    unit: '条命令',
  },
  bookmark: {
    id: 'bookmark',
    title: '书签',
    en: 'BOOKMARKS',
    desc: '浏览器书签整理 · 文件夹与导出',
    accent: '#ffc27a',
    accent2: '#f09045',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(220, 148, 72, 0.48) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(184, 98, 58, 0.35) 0%, transparent 60%), linear-gradient(160deg, #46311f 0%, #2a1d12 58%, #1a120c 100%)',
    tile: 'linear-gradient(155deg, #ffd18f 0%, #e08a30 100%)',
    tileInk: '#2b1803',
    unit: '个书签',
  },
  clippings: {
    id: 'clippings',
    title: '剪藏',
    en: 'CLIPPINGS',
    desc: '剪藏镜像 · 分组、标签与云端同步',
    accent: '#82e3a8',
    accent2: '#3fb679',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(82, 184, 122, 0.46) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(52, 128, 150, 0.35) 0%, transparent 60%), linear-gradient(160deg, #233c2f 0%, #15251d 58%, #0e1813 100%)',
    tile: 'linear-gradient(155deg, #93efb9 0%, #2fa364 100%)',
    tileInk: '#052315',
    unit: '条剪藏',
  },
  mods: {
    id: 'mods',
    title: 'MOD 管理',
    en: 'MOD LIBRARY',
    desc: '游戏 MOD · 安装、覆盖规则、分组与部署',
    accent: '#ffd75e',
    accent2: '#e0b235',
    // 夜之城橄榄金：对齐赛博朋克 2077 MOD 工作区的视觉
    bg: 'radial-gradient(120% 85% at 12% 0%, rgba(219, 197, 72, 0.42) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(150, 128, 40, 0.36) 0%, transparent 60%), linear-gradient(160deg, #55521f 0%, #33310f 58%, #1d1c09 100%)',
    tile: 'linear-gradient(155deg, #ffe27a 0%, #d4ae2a 100%)',
    tileInk: '#261d02',
    unit: '个 MOD',
  },
  screenshot: {
    id: 'screenshot',
    title: '截图',
    en: 'SCREENSHOTS',
    desc: '截图 · 标注 · 钉图与按日管理',
    accent: '#ff95bd',
    accent2: '#e4568f',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(214, 86, 140, 0.46) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(170, 80, 150, 0.34) 0%, transparent 60%), linear-gradient(160deg, #432232 0%, #2a1420 58%, #1a0d14 100%)',
    tile: 'linear-gradient(155deg, #ffa6c8 0%, #d94f89 100%)',
    tileInk: '#2b0816',
    unit: '张截图',
  },
  notes: {
    id: 'notes',
    title: '记事本',
    en: 'NOTES',
    desc: 'Markdown 笔记 · 源码 / 实时预览 / 阅读与多级分类',
    accent: '#ffb59e',
    accent2: '#e87458',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(224, 122, 92, 0.44) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(190, 104, 74, 0.34) 0%, transparent 60%), linear-gradient(160deg, #402a25 0%, #271a18 58%, #171010 100%)',
    tile: 'linear-gradient(155deg, #ffc0a8 0%, #d9654a 100%)',
    tileInk: '#2c0d06',
    unit: '篇笔记',
  },
  settings: {
    id: 'settings',
    title: '设置',
    en: 'PREFERENCES',
    desc: '外观、数据目录、云端仓库与关于',
    accent: '#b9c8de',
    accent2: '#8ea2be',
    bg: 'radial-gradient(120% 85% at 10% 0%, rgba(122, 140, 170, 0.4) 0%, transparent 56%), radial-gradient(85% 70% at 95% 100%, rgba(88, 100, 124, 0.35) 0%, transparent 60%), linear-gradient(160deg, #2f343d 0%, #1c2027 58%, #13161b 100%)',
    tile: 'linear-gradient(155deg, #d3deee 0%, #8796ad 100%)',
    tileInk: '#121922',
    unit: '',
  },
}

export function skinOf(id: string): ModuleSkin {
  return SKINS[id] ?? SKINS.settings
}

/** 内联线性图标（16×16 网格），壳内统一使用 */
export const NAV_ICONS: Record<string, string[]> = {
  home: ['M2.5 7.5 8 2.5l5.5 5', 'M4.2 6.8V13h7.6V6.8'],
  app: ['M2.5 2.5h4.5v4.5H2.5z', 'M9 2.5h4.5v4.5H9z', 'M2.5 9h4.5v4.5H2.5z', 'M9 9h4.5v4.5H9z'],
  skill: ['M8 1.8l1.6 4.6L14.2 8l-4.6 1.6L8 14.2 6.4 9.6 1.8 8l4.6-1.6z'],
  command: ['M2.5 3h11v10h-11z', 'M4.8 6.2 6.8 8l-2 1.8', 'M8.2 9.8h3.2'],
  bookmark: ['M4.2 2.5h7.6v11L8 11l-3.8 2.5z'],
  clippings: ['M5.5 2.5h5v2h-5z', 'M4 4.5h8v9H4z', 'M6 8h4M6 10.5h3'],
  mods: ['M2.5 5.2 8 2.4l5.5 2.8L8 8z', 'M2.5 8l5.5 2.8L13.5 8', 'M2.5 11l5.5 2.8L13.5 11'],
  screenshot: ['M2.5 5.5V2.5h3', 'M10.5 2.5h3v3', 'M13.5 10.5v3h-3', 'M5.5 13.5h-3v-3'],
  notes: ['M4 2.5h6.5L13 5v8.5H4z', 'M10.2 2.5V5H13', 'M6 8h4.5M6 10.5h4.5'],
  settings: [
    'M8 10.2a2.2 2.2 0 1 0 0-4.4 2.2 2.2 0 0 0 0 4.4z',
    'M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1',
  ],
  help: [
    'M8 14.2A6.2 6.2 0 1 0 8 1.8a6.2 6.2 0 0 0 0 12.4z',
    'M6.4 6.2a1.7 1.7 0 1 1 2.3 1.6c-.5.2-.7.6-.7 1.1',
    'M8 11.2h.01',
  ],
  search: ['M7.2 11.4a4.2 4.2 0 1 0 0-8.4 4.2 4.2 0 0 0 0 8.4z', 'M10.4 10.4 13.6 13.6'],
  plus: ['M8 3.2v9.6M3.2 8h9.6'],
  gear: ['M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z', 'M8 1.8v1.5M8 12.7v1.5M1.8 8h1.5M12.7 8h1.5M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1'],
  home2: ['M2.8 7.9 8 3l5.2 4.9', 'M4.6 7.2v6.2h6.8V7.2'],
  arrow: ['M4 12 12 4', 'M6.5 4H12v5.5'],
  calendar: ['M2.6 4.2h10.8v9H2.6z', 'M2.6 6.8h10.8', 'M5.4 2.4v2.4M10.6 2.4v2.4'],
}

export function iconPaths(name: string): string[] {
  return NAV_ICONS[name] ?? NAV_ICONS.app
}
