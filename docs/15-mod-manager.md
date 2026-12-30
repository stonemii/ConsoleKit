# MOD 管理域（v1：赛博朋克 2077）设计规格

> 本文是实施前的定稿规格。结论来自对 Vortex / MO2 的调研与 CP2077 实际加载机制的核对，
> 关键事实附来源。**任何与本文冲突的实现都算 bug。**

## 0. 结论先行：三条与直觉相反的事实

| # | 事实 | 影响 |
|---|---|---|
| 1 | CP2077 的 `.archive` 按文件名 ASCII 排序加载，**先加载者胜**（不是 Bethesda 的"后者覆盖"） | 需求②的表述要按引擎改：UI 必须"越靠前越优先" |
| 2 | `.archive` 的索引里存的是 **FNV1A64 哈希**，不是文件路径 | 冲突能按哈希精确判出，但"显示成人话路径"需要额外数据源 |
| 3 | REDmod（`mods/<文件夹>`）**严格在所有 archive 之后**加载 | REDmod 与 archive 不存在互相覆盖，只需各自排内部顺序 |

来源：
- [REDmodding Wiki · Archive files Load Order](https://wiki.redmodding.org/cyberpunk-2077-modding/~/revisions/i2tESnfvLSkCQYz2sa6F/for-mod-users/users-modding-cyberpunk-2077/load-order)（ASCII 排序、先加载者生效、`modlist.txt` 语义、REDmod 排在 archive 之后）
- [Archive Conflict Checker 作者说明](https://www.nexusmods.com/cyberpunk2077/mods/11126?tab=posts)（"first overriding last"、`modlist.txt` 可不改名调序）
- [MO2 的 CP2077 插件 PR #132](https://github.com/ModOrganizer2/modorganizer-basic_games/pull/132)（`enforce_archive_load_order` / `reverse_archive_load_order`，以及 `r6/cache/modded/MO_REDmod_load_order.txt`）
- WolvenKit 解析器源码：`WolvenKit.RED4/Archive/Base/Header.cs`（magic `1380009042`、header 40 / extended `0xAC`）、`Base/Index.cs`（`FileEntries: Dictionary<ulong, FileEntry>`）、`Base/FileEntry.cs`（`NameHash64`）、`IO/ArchiveReader.cs`（header → customData（可含 lxrs footer）→ index）

## 1. v1 范围（已确认）

需求清单 7 条 + 确认追加 3 项：

1. 分类管理（一个 MOD 可属多分类，拖拽归类）
2. 加载顺序（**靠前优先**，写 `archive/pc/mod/modlist.txt`，不改文件名）
3. 冲突显示（**两级**：同路径文件级 + archive 内资源级）
4. 安装：硬链接优先，跨盘自动降级为复制替换；卸载必须无残留
5. 预览：MOD 文件树 + 每个文件的目标落点
6. 空 MOD 占位（0 文件，可占优先级挡位）
7. 设置：游戏目录 / MOD 库目录 / 安装方式 / 跨盘警告 / 备份区
8. **前置框架体检**（RED4ext / redscript / ArchiveXL / TweakXL / Codeware / CET / REDmod）
9. **部署漂移检测 + 一键修复**
10. **Profile 配置档案**（多套组合切换）

明确不做（记入后续）：FOMOD 向导、Nexus 下载集成、tweak 冲突检测（社区无工具，静态数据库无法判）、
多游戏抽象（v1 把 CP2077 的规则写在 `game` 描述里，为后续抽出来留位置）。

## 2. 数据模型（SQLite，表前缀 `mm_`）

```sql
mm_mod(          -- 库里的每个 MOD
  id TEXT PRIMARY KEY,          -- 稳定 id（安装时生成，不随改名变）
  name TEXT NOT NULL,
  version TEXT, author TEXT, source_url TEXT, notes TEXT,
  enabled INTEGER DEFAULT 1,
  priority INTEGER NOT NULL,    -- 越小越优先（1 = 最高）
  category_id TEXT,             -- 主分类；多分类见 mm_mod_category
  empty INTEGER DEFAULT 0,      -- 空占位 MOD
  staging_dir TEXT NOT NULL,    -- MOD 解压目录的绝对路径
  install_kind TEXT,            -- hardlink | copy
  file_count INTEGER DEFAULT 0, bytes INTEGER DEFAULT 0,
  created_at INTEGER, updated_at INTEGER
);
mm_mod_category(mod_id TEXT, category_id TEXT, PRIMARY KEY(mod_id, category_id));
mm_category(id TEXT PRIMARY KEY, name TEXT, sort INTEGER, color INTEGER);
mm_file(         -- 部署清单：一个 MOD 会落地哪些文件
  mod_id TEXT, rel_path TEXT,   -- 相对游戏根，统一 / 分隔，小写比较
  hash_sha1 TEXT, size INTEGER,
  PRIMARY KEY(mod_id, rel_path)
);
mm_archive_entry(  -- 解析 .archive 得到的资源哈希（资源级冲突用）
  mod_id TEXT, archive_rel TEXT, res_hash TEXT,
  PRIMARY KEY(mod_id, archive_rel, res_hash)
);
mm_profile(id TEXT PRIMARY KEY, name TEXT, is_active INTEGER, created_at INTEGER);
mm_profile_mod(profile_id TEXT, mod_id TEXT, enabled INTEGER, priority INTEGER);
mm_deploy_log(id INTEGER PK, at INTEGER, kind TEXT, ok INTEGER, detail TEXT);
```

备份区不进库：`<MOD库>/backups/<相对路径>`，靠存在与否判断。

## 3. 目录布局

```
<MOD库>/
  mods/<modId>/            解压后的原始文件（只读，永不改）
  manifest/<modId>.json    部署清单（与人肉排查兼容，库丢了也能救）
  backups/<相对路径>        复制替换模式下被覆盖的原游戏文件
  profiles/<id>.json       Profile 快照（启用集合 + 优先级）
```

## 4. 部署引擎

### 4.1 赢家判定（先算后写）

```
targets: Map<rel_path, [{mod, priority, install_kind}]>
对每个 target：
  按 priority 升序排序 → winners[0] 部署，其余记为该 MOD 的 "被覆盖"
同路径文件级冲突 = 该 target 的候选数 > 1
```

**只给赢家写**，不做"先写后覆盖"——那样无法区分"我们覆盖的"和"用户自己放的"。

### 4.2 两种安装方式

| 方式 | 动作 | 前提 | 卸载 |
|---|---|---|---|
| 硬链接 | `fs::hard_link(staging, target)` | 同盘（st_dev 相同） | 删链接即可 |
| 复制替换 | 先把原文件备份到 `backups/<rel_path>`（若存在），再 `copy` | 无 | 删复制体 + 从 backups 还原 |

硬链接检测：目标盘与库盘不同卷 → **自动降级为复制**并在结果里明说降级了几个。
跨盘硬链接会返回 `EXDEV`，必须捕获而不是当失败。

### 4.3 卸载（干净的定义）

1. 读 `manifest/<modId>.json`
2. 逐条：若目标是**我们建的硬链接**（比对 inode / 链接计数）→ 删；若是复制体 → 删并还原 backup
3. 空目录向上递归清理（只清空目录，遇到非空即停）
4. 删 staging + manifest
5. 校验：清单里每个路径都不再存在，或存在但我们认得不是我们的

**不做"按目录整个删"**——用户手放的 MOD 可能在同一目录里。

### 4.4 漂移检测

对比 manifest 与磁盘：链接缺失 / 大小不符 / 被替换成普通文件（Steam 校验的典型结果）。
输出三类计数，提供"重新部署受影响的 N 个文件"。

## 5. 冲突引擎

### 5.1 文件级（路径）

`mm_file` 按 `rel_path` 聚合，候选 > 1 即冲突。UI 展示覆盖链（左=生效）。

### 5.2 资源级（archive 内部）

读 `.archive`：magic → header（40 / `0xAC`）→ customData（先试 lxrs footer 取明文路径）→ index（`FileEntries` 以 FNV1A64 为键）。

- **冲突判定只用哈希**：两个 archive 的哈希集合求交，非空即资源级冲突。
  这一步不依赖任何外部数据，是 v1 可以保证交付的部分。
- **路径显示**：实测样本（v12）**没有 lxrs footer**，索引里只有哈希 → 界面显示 `0x<前 12 位>`。
  这是当前的诚实状态：冲突能精确判出"这两个 MOD 改了同一个资源"，但说不出资源叫什么。
  后续若要显示真实路径，需要接一份哈希库（游戏资源路径总表），v1 不做。

> 风险与闸门：解析器要用真实 `.archive` 验证。**首个样本验证不通过就不进入 UI 联调**，
> 避免把整个模块押在一个没跑通的解析器上。版本差异（header `0x28` / `0xAC`）先按 WolvenKit 的分支做，
> 遇到读不出来的样本记录版本号再补。

### 5.2 安装（批量 + 拖入）

安装是 MOD 管理器里最高频的操作，所以给了三条入口：

| 入口 | 说明 |
|---|---|
| 「安装 MOD」多选 | 一次挑多个 .zip，逐个只读预览 |
| 拖文件进窗口 | 拖进来的 zip 直接进队列，整屏有落点提示 |
| 7z / rar | ✅ zip、7z、rar 都按魔数识别、同样剥壳/落点/哈希；rar 走系统 7-Zip / WinRAR(UnRAR) / bsdtar 解压（v0.4.23） |

队列里每个包独立显示：文件数、大小、落点目录、**是否会被剥一层壳**、**是否与已装 MOD 同名**、
以及读不了的原因（坏包只标记自己，不拖累别的包）。

两个默认行为值得记：
- **格式判定按魔数而不是扩展名**（`7z\xBC\xAF\x27\x1C` / `PK\x03\x04`），
  扩展名改过的包也能正确识别；不认识就给出可操作提示
- **安装只入库，不自动部署**（v0.4.5）：装完需用户点右上角「部署」才写入游戏目录；启停、改覆盖规则、应用 Profile、自动下载前置等改动同理，**只有点「部署」才会落到文件**；卸载时立即清理该 MOD 自己已落盘的文件，其余接替改动同样等点部署。顶部页头状态徽标与状态条实时显示「部署状态」（已全部部署 `n/n` · 有改动待部署 · 未部署 · 部分部署 · 待清除部署 · 部署中 `x%` · 失败 / 漂移），由 `status` 返回的 `deployStatus / deployPending / deployReason / deployFiles / deployedFiles` 与最近一次部署结果共同决定
- **同名提示**：装完会出现两条同名记录，提前说清楚，避免"为什么有两个一样的"

失败清理：解压中途失败会**删掉半截 staging 目录**——库里没这条 MOD 但磁盘上留一堆文件，
是对用户最不友好的一类残留。

**库目录命名**：`<清洗后的 MOD 名>__<唯一 ID>`（如 `Cyberpunk HUD Reworked__mod-1766...-0`），
放在 `<modsDir>/mods/` 下。名称会剔除路径分隔符与 Windows 非法字符、折叠空白、去首尾点/空格、
避开保留设备名并限长 40 字符；ID 后缀保证同名/多版本包不撞目录，真实路径记在 `staging_dir`，
部署与卸载都按它定位，不靠目录名反查。列表详情与右键菜单提供「打开库目录」直达该 MOD 的文件夹。
旧版纯 ID 目录不受影响，继续按 `staging_dir` 正常对账与部署。

## 5.3 两两覆盖规则（右键「覆盖选项」）

优先级是**全局顺序**，覆盖规则是**点对点关系**——"B 覆盖 A"只影响 A 与 B 之间，
不改变两者与其它 MOD 的相对位置。

- 数据：`mods_override(game_id, winner_id, loser_id)`
- 生效顺序：`priority` 顺序作为基准 → 叠加规则边（winner→loser）→ **拓扑排序**
  - 出队时按 priority/name 取最小，结果稳定且贴近用户预期
  - 规则条数为 0 时直接用 priority 顺序（零开销）
- **成环必须拒绝**：在事务里先写入、跑一次拓扑、有环就 ROLLBACK 再报错。
  不能"检测到环再手动删"——中间态会留在库里（这是自查时发现的真 bug）
- 只影响**同路径文件**：两个 MOD 各有各的独有文件时，谁都照常生效
- 冲突面板会标注「规则」：这处冲突的胜负是规则定的，不是优先级顺序定的

UI：行上右键 → 覆盖选项…（候选列表带"同路径文件数"，会成环的行禁用）；
详情区也有「覆盖规则 设置…」入口；行名后 `⇄出/入` 徽标表示规则条数。

### 5.3 明确不做的

tweak 冲突（tweakDB 静态值，两个 MOD 改同一把枪的数值）——社区至今没有工具能做，
我们也不假装能做；UI 里写清"这类冲突无法自动检测"。

## 6. 加载顺序

| 对象 | 机制 | 实现 |
|---|---|---|
| `.archive` | `archive/pc/mod/modlist.txt`，**列在前 = 先加载 = 胜** | 部署时按 priority 升序重写该文件；点"还原默认"则删除它（游戏回落到 ASCII 排序） |
| REDmod | `mods/<文件夹名>`，ASCII 排序；且严格排在所有 archive 之后 | **v1 只读展示**。那份 load order 文件是启动器传给 `redMod.exe` 的参数，我们不启动游戏就无法生效；改名排序风险大于收益，明确不做 |
| CET / redscript / red4ext | 无官方顺序概念，按目录扫描 | 只在 UI 里展示扫描顺序，不干预 |

**不采用改名加前缀**作为主手段：污染文件名、卸载要记得改回；改名留给"高级：强制改写文件名"开关。

### 加载顺序 ≠ 列表排序（两条独立的线）

这两件事经常被做成一个，但语义完全不同：

| | 优先级（数据） | 列表排序（视图） |
|---|---|---|
| 是什么 | `priority` 字段，决定谁覆盖谁，写进 `modlist.txt` | 只是看起来的顺序 |
| 改了会怎样 | 部署结果可能变、`modlist.txt` 重写 | 什么都不变 |
| 存在哪 | 数据库 | 前端 localStorage（视图偏好，按人不按游戏） |
| 入口 | 点「优先级」数字 / 拖把手 / ↑↓ / 详情行 | 「显示」下拉：按优先级 / 名称 A→Z / Z→A / 最近安装 / 最早安装 |

**拖动的边界**：
- 按下后移动超过 4px 才算拖动，所以"点一下选中"不会被误判成排序
- 在按名称/时间的视图下拖动 = 明确想调顺序，于是**自动切回「按优先级」并提示**，
  而不是把用户拦在门外（切的是视图，不是数据）
- 开关、按钮、输入框上的按下不触发拖动（避免误操作）

### 加载顺序的四条设置路径

| 入口 | 适合 | 实现 |
|---|---|---|
| 列表「优先级」点数字 | "我就要它排第 3" | `mod_set_priority`：直接写数值（**任意整数**，不重排别人） |
| **拖动整行**（不用非得抓把手） | "大致挪一下" | `mod_move`：有间隙取中点，没间隙才把落点之后 +1；落点分上下（行上半=插到它前面） |
| 行尾 ↑ ↓ | 精确挪一格 | 和邻居交换数值（只动两行） |
| 详情「优先级」行 | 选中某条时直接改 | 同第一条 |

`priority` 是**任意整数**，不是"第几位"：

- 允许重复（相同按名字排），允许负数，允许留大间隔（方便日后往里插）
- 拖动**不改别人的数字**：两个邻居之间有空隙就取中点；没空隙才把落点之后的整体 +1
- 筛选与视图排序都不改它，所以列里显示的是真实数值，不随视图变化

## 10.6 MOD组：把若干 MOD 打成一个整体

「MOD组」= 一组 MOD 的集合，用来**整组启用 / 停用**。

### 关键语义：组没有自己的开关

停用组**不是**给组加一层"外层闸门"，而是**把组员各自设成停用**。
只有一处真相——成员自己的 `enabled`：

| 操作 | 效果 |
|---|---|
| 停用组 | 组内每个 MOD 的 `enabled = 0`，文件从游戏目录移除 |
| 启用组 | 组内每个 MOD 的 `enabled = 1`，文件回来 |
| 组的状态显示 | **按成员推算**：全开 / 全关 / 部分（`enabledCount/count`） |

好处：不会出现"组关着但某个成员还开着"这种说不清的中间态；成员单独开关也不会和组状态打架。

- 数据：`mods_tag`（组）+ `mods_item_tag`（成员关系）；**组表里没有可用的 enabled 列**
  （v9 曾把组做成外层闸门，v10 起废弃并统一置 1）
- `group_set_enabled`：批量改成员 `enabled` 并标记待部署（不再自动同步游戏目录，点「部署」后生效）
- 列表「状态」列（启用 / 停用）是唯一需要看的状态；组上的 `1/2` 只是成员计数

## 10.7 列表上的「状态」

停用有两条路径，但落点只有一个——成员自己的 `enabled`：

1. 单条开关（行尾 switch / 详情开关）
2. 停用整个 MOD组 → 组员逐个变成停用

所以列表用一列「状态」（启用/停用）如实反映，不需要区分"因为什么被停用"。
被停用的行整体置灰，避免"看着能用其实没生效"。

## 10.7.1 文件清单与冲突定位

- 详情里的文件树支持**筛路径**（大 MOD 动辄上千文件），
  被别的 MOD 也提供的文件会**标成警示色**——这是"哪个文件在打架"的最短路径
- 冲突面板每行可点：关掉面板 → 选中赢家 → 文件树过滤并高亮那个文件
  只给一个路径字符串等于让用户自己去翻，不叫"能查问题"

## 10.7.2 部署进度与取消

- 后端每 25 个文件 `publish("mods.deploy.progress", {done,total})`，
  前端显示百分比进度条 + 取消按钮（不会刷爆事件循环）
- 取消语义：**下一个文件处停下**，已落盘的不回滚，但如实报告 `done/total`；
  每次 `deploy` 开始都会**复位取消标记**（否则一次取消会永久生效——这是自查发现的坑）
- 测试用 `#[cfg(test)] deploy_delay_us` 制造"部署进行中"的窗口，
  真实并发地取消，而不是假装取消

## 10.7.3 元数据 / 重扫 / 清单

**元数据**：版本、作者、来源链接、备注都能改（详情标题旁「编辑」）。
能改不能看等于半成品，所以详情里也把它们显示出来：`v1.2.3 · 作者 · 来源页`，备注单独一段。

**重扫磁盘**（部署中心 → 重扫磁盘）：对账 `mods/<id>/` 与数据库
- 孤儿目录：磁盘上有、库里没记录（崩溃残留或手动拷贝）→ 可一键收编成 MOD
- 失效记录：库里有、目录没了 → 列出让用户决定

**清单导入导出**：按**名字**引用，不用本机 id（换机器才有意义）
- 导出：元数据 + 优先级 + 启用集合 + 分类名 + 组名 + 覆盖规则
- 导入：按名字匹配已有 MOD 后恢复配置；分类/组不存在就按名字新建；
  匹配不到的只报告（文件不在，凭空造记录没意义）；`kind` 不符直接拒绝

## 10.7.4 列表性能与键盘

**虚拟滚动**：超过 80 条只渲染可视窗口 + 上下各 6 行缓冲，200 条时 DOM 里只有 ~20 行。
顺带修了一个真 bug：`.list-pane` 原来是 `overflow: hidden` 且没有内层滚动容器，
行超出高度就被裁掉、**根本滚不动**——大库实际是不可用的。

**拖动与虚拟滚动**：落点判定改用 `elementFromPoint(...).closest('.row')` + `data-idx`，
不再依赖 DOM 顺序（窗口里只有一部分行，顺序 ≠ 列表顺序）。行内所有索引用全局 `vStart + idx`。

**键盘**（列表聚焦时）
| 键 | 行为 |
|---|---|
| ↑ / ↓ | 移动选中并滚动到可见 |
| 空格 | 切换当前行启用状态 |
| Delete / Backspace | 卸载（走确认框） |
| Ctrl/Cmd + A | 进入多选并全选 |
| Esc | 退出多选 / 清空搜索 |

**可访问性**：`role=listbox/option` + `aria-selected` + `aria-activedescendant`，
开关是 `role=switch` + `aria-checked` + 可用空格/回车切换，图标按钮补 `aria-label`，
焦点态用 `:focus-visible` 描边。

## 10.7.5 依赖与更新检查

**依赖声明**（详情「依赖」行 → 设置…，弹出「选择依赖」）
- 已选依赖显示为**列表**（名字 · 状态 · ✕），不是标签；状态区分启用中 / 已停用 / 库里已找不到
- 下方「选择 MOD…」展开下拉面板（fixed 定位，不会被弹窗裁切），面板里只列**还没选的**
  （列表=已选，下拉=可添加），选完面板不自动关
- 过滤：搜索（名字/作者）+ **分类下拉**（全部 / 未分类 / 各分类），两者叠加生效
- 存储仍按**名字**，所以库里找不到的历史名字（老数据）单独列成"库里已找不到"，
  只能点掉、不能新增——不算错，标黄
- 库里命中但被停用 → 标红（这是真问题）
- 启用某条 MOD 时**自动体检一次**，缺前置当场提示（进游戏才崩代价太大）
- 部署中心「依赖体检」：全库扫一遍，缺失 / 被停用分开列（一个要装、一个只要打开）

**更新检查**（部署中心「检查更新」）
- 只查记录了 N 网来源的 MOD：`mods_item` 的 `nexus_game` / `nexus_mod_id` / `nexus_file_id`
  这些字段在 nxm 下载 → 安装时自动写入
- 只比 **MAIN** 文件（`category_name == "MAIN"`）的 `file_id`：
  OPTIONAL/MISC 的更新不代表本体有新版，拿它们比会天天提示
- 免费账号不能自动下载，所以这里只提示版本 + 给「下载页」按钮，
  点进页面再点 Mod Manager Download，nxm 会回到本应用
- 逐个请求、失败单独列（401/429 不吞掉，让用户知道是 key 还是限速）

## 10.7.6 部署历史 / 回滚 / 重复检测

**部署历史**（部署中心「部署历史」）
- 每次 `deploy` 结束写一条带**状态快照**的记录：`mods_deploy_log.snapshot` =
  所有 MOD 的 `{id, name, enabled, priority}`（迁移 v13 加列）
- 「回到这次」= 按快照恢复启用与优先级 → 再部署一次；
  已被卸载的 MOD 跳过（不复活文件），并在结果里说明跳过了几个
- 老版本写下的记录没有快照 → 按钮置灰并说明原因，不做"看似能点其实没用"的按钮
- 只留最近 50 条（`log_deploy` 里顺手清理）

**重复检测**（部署中心「重复检测」）
- 整包重复：把每条 MOD 的 `rel|hash` 排序拼接再哈希，指纹相同即文件集合完全一致
  （多半是同一个 MOD 装了两遍）
- 跨 MOD 同内容文件：按 `(rel, hash)` 聚合，只报出现在 ≥2 个 MOD 的
  （同一个 MOD 内重复没意义）
- 这两类是"库变脏"的典型信号，但不自动删——删哪个要人判断

## 10.7.7 交互打磨（A/B/C/D 四组）

**A · 空态分场景 + 撤销**
- 列表空态拆成四种说法：库为空 / 搜索无结果（带「清空搜索」）/ 组筛选为空 / 分类为空。
  之前搜不到也写"这个分类下还没有 MOD"，会让人以为库空了
- `store.flash(tone, msg, undo)` 支持带「撤销」按钮（9s 内有效）：启停、批量启停、
  批量归类（放回原分类而不是全丢未分类）、批量加组（只移出本次新加的）、优先级改动

**B · 信息架构**
- 部署中心分两个页签：**部署**（重新部署/清除/漂移/历史 + 前置/加载顺序/Profile）与
  **库维护**（重扫/清单/依赖体检/检查更新/重复检测 + 一行说明），不再 10 个按钮挤一行
- 顶栏只留主操作：部署中心 / 冲突 / 安装 MOD / 更多 / 部署；
  N 网、多选、设置收进「更多」下拉
- 多选模式下右侧详情换成「已选 N 个」摘要（启用/停用数量 + 退出入口），
  不再显示某个单条让人以为"操作的是它"

**C · 查问题的路径**
- 列表冲突列变成按钮：点一下打开冲突面板并**只显示与该 MOD 相关的条目**，可点「显示全部」
- 文件树默认折叠成一行「▸ 文件 · N [含冲突 M]」，展开后有筛路径；
  有冲突时显示一行图例说明橙色路径的意思
- 依赖 pill 可点：跳到库里对应的那个 MOD
- 冲突数据改为**懒加载 + 防抖刷新**（列表签名变化 350ms 后才查），不再一进页面就扫全库

**D · 流程一致性**
- 安装队列有进度条与「取消安装」：取消 = 当前这个装完就停，已装的保留，并说明剩几个没装
- N 网对话框改成三步引导 + 「打开 N 网 ↗」；没有 key 时提示里直接给「去设置里填」；
  打开对话框时若剪贴板里有 `nxm://` 自动填入

## 10.8 N 网（Nexus Mods）集成

### 三条路径，先做免费能走的那条

| 路径 | 需要 | 状态 |
|---|---|---|
| **nxm:// 链接下载** | 免费账号 + personal API key | ✅ v0.3.39 / 自动下载 ✅ v0.3.58 |
| API 元数据（搜索/更新检查） | API key | 未做 |
| 应用内搜索并直接下载 | **Premium**（免费账号拿不到自动化直链） | 不做 |

> **API key 不等于"应用内直接下载"**：免费账号必须先到 N 网网页登录、点文件页的
> 「Mod Manager Download」拿一条短效 `nxm://…?key=..&expires=..` 链接；
> 应用只是接收并处理这条链接，不会也不能凭 key 自己按 modId 拉文件。

### 流程（深链自动下载）

```
网页点「Mod Manager Download」
   └─ 浏览器把 nxm://<游戏>/mods/<id>/files/<id>?key=..&expires=..
        └─ 系统按协议处理器启动 ConsoleKit（Windows/Linux 是新进程）
             └─ 单实例插件转发给已运行实例（没有就新开）
                  └─ deep-link on_open_url → 存待处理队列 + emit nxm:open
                       └─ 壳 App.vue 取走队列 → 路由 /mods/games/<游戏>?nxm=…
                            └─ MOD 页自动换直链 → 下载 + MD5 校验 → 自动进安装队列
```

- 堆叠两层兜底：**单实例插件**（Windows 不额外开第二个窗口）+
  **Rust 待处理队列**（冷启动 / 用户不在 MOD 页 / 前端监听还没挂上时也不丢链接）
- 收到链接后**自动开始下载**（不再只弹窗等用户点）；「从 N 网下载」面板保留**下载队列**
  （逐条显示下载中 / 已完成 / 失败、文件大小、MD5 结果、错误原因与「重试」按钮），
  下载成功自动打开上层的「安装 MOD」队列（`layer=60`，关掉安装弹窗仍能回看下载记录）
- 无 key 时直接显示「还没填 API key —— 去设置里填」；链接里的游戏在本机没配置时拒绝下载并说明
- 手动粘贴入口仍在「更多 → N 网下载队列…」，与自动下载共用同一套逻辑
- **协议关联自检与一键重新注册**（MOD 设置 → 下载协议）：
  - `shell_deep_link_status`：Windows 读 `HKCU\Software\Classes\nxm\shell\open\command`
    并比对当前 exe 路径；macOS 读 `.app/Contents/Info.plist` 的 `nxm` 声明且要求在 `/Applications`；
    Linux 查 `xdg-mime query default x-scheme-handler/nxm`
  - `shell_deep_link_register`：调用 `deep_link.register_all()` 把当前 exe 写回
    `HKCU\Software\Classes\nxm`，结果与操作建议当场显示
  - 浏览器（Edge/Chrome）会缓存协议选择，重新注册后需**重启浏览器**；
    Firefox 有独立处理器设置（`设置 → 文件和应用 → nxm`），会覆盖系统默认，需单独改
  - macOS 不支持运行时注册，必须用 Release 的 `universal.dmg` 装进 `/Applications`

### 页面没有「Mod Manager Download」按钮时

按钮由 N 网按文件开关决定（游戏是否接入 + 作者是否允许），与本机装了什么管理器、浏览器是否关联无关；
作者关掉后页面就不提供 nxm 入口，CK **不做自动补 `nmm=1`**（v0.3.89 已移除该入口）。
遇到这种文件请用「Manual Download」手动下载，然后在 CK「安装 MOD」里拖入/选择压缩包，装完照常自动部署。

### 文件名后缀与格式识别（v0.3.89）

- N 网 API 返回的 `name` 有时不带扩展名：`nexus::download()` 边下边抓文件头，按魔数（`PK\x03\x04` / `7z\xBC\xAF\x27\x1C` / `Rar!\x1A\x07`）
  为落盘文件补正 `.zip` / `.7z` / `.rar` 后缀（后缀与内容不符时按真实内容改正）
- 前端 `addPaths()` 不再按扩展名预判格式，统一交给后端 `engine::detect_kind()` 按魔数识别；
  zip / 7z / rar 之外的格式由后端返回具体原因

### 下载列表（v0.3.89）

- 迁移 14 新增 `mods_download` 表：`game / mod_id / file_id / name / path / bytes / md5_ok / status / error / created_at`，
  **不保存带 key/expires 的原始 nxm 链接**；成功与失败都记录一条
- `nxm_download` 完成或失败时写记录；新命令：
  - `download_list`：按时间倒序最多 200 条，附 `fileExists`（磁盘文件是否还在）
  - `download_remove { id }`：删一条记录（不删磁盘文件）
  - `download_clear`：清空全部记录（不删磁盘文件）
- UI：「更多 → 下载列表」或「从 N 网下载」弹窗底部「下载列表」打开；每条显示文件名、时间、大小、游戏/#modId/fileId、
  MD5 结果、错误原因与路径，可「安装」（直接进入安装队列）、「打开目录」（`shell_reveal`）、「移除」；底部「清空记录」
- 页面挂载与每次 nxm 下载结束都会刷新 `store.downloads`

## 10.9 MOD 工作区视觉改造（v0.3.87，夜之城控制台）

参考 Cyberpunk 2077 Mod Manager 的暗色霓虹风格，把 MOD 页做成独立暗色工作区；
**只作用 `.mods-page` 及其后代**，不改全局令牌，不影响其他模块与壳：

- `.mods-page` 内重绑 `--ck-*` 为暗色霓虹取值（`--ck-accent` 变青色），旧控件（`.btn` / `.mini` /
  `.switch` / 树 / 输入）自动跟随，无需逐个按钮改样式；额外声明 `color-scheme: dark`
- 独立令牌 `--m-*`：背景 `#070910` + 细网格 + 青/粉两团柔光；主色青 `#35e0ff`、选中粉 `#ff3d8b`、
  警告琥珀 `#ffd166`、成功薄荷 `#3df0a5`、等宽装饰字 `--m-mono`
- 页头改为自绘（不再用通用 `PageHeader`）：返回胶囊 + `◆ MOD LIBRARY // <游戏>` 等宽小标 +
  白→青渐变标题 + 数量徽标；右侧动作按钮重绘（安装 MOD 粉色描边、部署青色高亮）
- 左栏：`STATISTICS` 三格（总 / 启用 / 停用）+ `CATEGORIES` 分类导航（选中态左侧青色光条）
- 列表：工具栏（搜索框 + `SORT` + **全部启用 / 全部停用 / 扫描磁盘**，批量启停只作用于当前筛选结果并带撤销）；
  行高 36→54，新增**程序化封面**（`coverStyle()` 按名字+ID 哈希出稳定色相，`coverMono()` 取前两个字符），
  双行信息（名称/标签 + 版本/作者/分类），优先级 `#N` 芯片，冲突胶囊，青色霓虹开关，
  选中行粉色描边 + 左侧粉条；上移/下移按钮 hover 才显现
- 右栏：顶部封面 hero（渐变 + 大号字母 + 状态徽标 + 分类），内容区独立滚动，
  底部固定渐变 CTA（有来源页 → 在 Nexus 查看；否则 → 打开库目录）与库目录/卸载按钮；
  仍是 196 / flex / 308 三栏，窄窗媒体查询依次收敛（≤1400 / ≤1200 / ≤1040 隐藏冲突列）
- 静态样张：`design/mods-night-city-preview.html`（与 SFC 同一份 CSS，可直接浏览器打开）


### 真实 N 网缩略图（v0.3.88）

列表行与详情 hero 现在优先显示 N 网上的真实 MOD 缩略图，拿不到时才退回程序化字母封面。

- **来源解析**：`nexus_source_of()` 优先用 `mods_item.nexus_game/nexus_mod_id`，
  缺的（老库 / 手动填来源）从 `source_url` 解析 `/<game>/mods/<id>`（也兼容 `/games/<game>/mods/<id>`）
- **后端命令 `mod_thumbnails`**（`crates/ck-mod-mods`）：
  - 入参 `{ ids: [modRowId…], refresh?: bool }`，单次最多 60 条；返回 `{ items: { id: { dataUrl, error?, cached? } } }`
  - 磁盘缓存 `data/mod-thumbs/<game>-<modId>.img`：命中直接读盘回 data URL，**不再消耗 N 网 API 配额**；
    `refresh=true` 时忽略旧缓存重拉
  - 未命中时调 `nexus::mod_picture()`（`GET /v1/games/<game>/mods/<id>.json`，优先 `thumbnail_url`，退回 `picture_url`），
    再 `nexus::fetch_image()` 下载（≤8 MB，按魔数识别 PNG/JPEG/GIF/WebP），写缓存后返回
  - 没有 N 网来源的本地 MOD 返回 `dataUrl: null`；401 / key 失效 / 429 时本批剩余条目直接短路，
    避免把配额打光；单条失败只影响该条
  - 仍走 `agent_for()`：跟随系统代理与环境变量、信任系统证书
- **前端懒加载**：只请求当前可见行（虚拟列表用 vStart/vEnd，小库用 scrollTop + viewH 估算），
  8 条一批串行；已尝试的条目记在 `thumbTried`，不会重复触发；保存 N 网 key 后清空重试；
  状态在 `store.thumbs`（按 MOD 行 id 缓存，仅内存）
- **样式**：列表封面 `<img>` 绝对定位铺满裁切（`object-fit: cover`），保留淡扫描线；
  详情 hero 直接用真实图满幅做背景，并压深色渐变保证状态徽标/分类可读

### 安装流程防卡死

- `status()` 的 `deployFiles` 改用 `SELECT COUNT(DISTINCT f.rel_path)` 直接统计启用 MOD 的目标路径数，
  与 `plan().winners().count()` 等价；旧实现每次 `load()` 都全库读行+排序，大库时点安装会长时间阻塞
- 安装弹窗在「安装中 → 部署中」全程保持打开，显示分阶段进度（安装个数 / 部署百分比），
  部署阶段可「取消部署」，每个包的失败原因当场 flash，不再静默吞掉

### 部署中心自动补齐前置框架（v0.3.95，v0.4.24 起改走 N 网）

部署中心 → 部署页签 →「前置框架」支持一键补齐缺失框架（赛博朋克 2077 共 8 项体检）：

- **来源（v0.4.24 起）**：统一从 **N 网** 下载各前置的 MAIN 文件（不再从 GitHub 拉最新版 Release，避免最新版与游戏版本不兼容）；
  `game.rs` 的 `Framework` 用 `nexus_mod` 绑定 N 网 MOD id，`frameworks` 命令下发 `nexusModId / canDownload / pageUrl`（N 网页面）：
  - RED4ext `2380`、redscript `1511`、ArchiveXL `4198`、TweakXL `4197`、Codeware `7780`、CET `107`、Input Loader `4575`
  - `repo` 字段保留仅用于把依赖里的 GitHub 外链识别为对应框架；原 `github.rs` 下载模块已移除
  - REDmod 随游戏附带（`nexus_mod: None`），不自动下载，UI 提示用游戏启动器校验文件完整性
- Input Loader 体检标志路径修正为 `red4ext/plugins/input_loader/input_loader.dll`（v0.2.x 新布局），
  同时把旧版 `r6/input` 与 `r6/cache/inputContexts.xml` 列为备用标志（`Framework.alts`）
- **命令 `framework_download { name }`**：需先填 N 网 API Key；`latest_main` 取 MAIN 文件 → `download_with_progress`
  下载到 `<MOD库>/downloads/frameworks/`（进度事件 `mods.framework.progress`）→ `install_zip` 入库（带 nexus 来源与版本号）→
  归入「基础前置」分类（没有就自动创建）→ 启用（不自动部署，等用户点「部署」）；已在游戏目录直接跳过；
  库里已有对应框架（按 N 网 modId / 框架名 / 别名识别，含手动从 N 网下载安装的）则只启用，不重复下载。
  应用内直连需 N 网 **Premium** 账号：免费账号返回 403 时会给出提示与 N 网页面 URL
- **免费账号手动下载**：部署中心与前端的依赖弹窗都提供「N 网页面 ↗」跳转（`https://www.nexusmods.com/cyberpunk2077/mods/<id>?tab=files`），
  在网页点 Mod Manager Download → nxm 链接自动进下载列表 → 下载列表安装。`install_zip` 会按 `nexus_mod_id`
  自动把前置框架统一命名为框架名（CET / RED4ext / …）并归入「基础前置」，`frameworks / require_list / mods_check_requires`
  同时按 N 网 modId、框架名与别名（CET ↔ Cyber Engine Tweaks 等）识别为已安装
- **UI**：块标题右侧「从 N 网下载缺失前置（N）」按钮逐项串行执行，行内显示等待 / 下载百分比 / 安装中 / 已补齐 / 失败；
  缺失行另有「N 网下载」与「N 网页面 ↗」按钮；失败原因列在下方；全部齐全显示「前置已齐全」
- **不卡界面**：`domain_call` 改为 `async` + `spawn_blocking`，所有域命令（N 网下载、部署、前置下载、剪藏同步等）
  不再占 Tauri 主线程，进度事件可实时送达前端
- 并发保护：`ModsHandle.framework_busy` 保证同一时刻只有一个自动补齐任务

### 下载/安装与部署解耦（v0.3.98）

此前 `nxm_download`、`install_zip`、`mods_rescan`、`plan` 等库侧操作都走 `dirs()`，而 `dirs()` 会先要求游戏目录已设置，
导致「还没配游戏目录就不能下载/安装」。现在把两段拆开：

- `mods_dir()` 只要求 MOD 库目录（未设置时回落 `data/modstore/<gameId>` 并自动创建）：
  - `install_zip`（手动安装 / 拖入 / N 网下载后的安装队列 / 前置框架自动安装）
  - `nxm_download`（N 网 nxm 下载）
  - `mods_rescan`（重扫磁盘）、`plan()`（覆盖与冲突计算，`mod_list` / `load_order` 也受益）
  - `framework_download` 的游戏目录检测改为可选：没有游戏目录时仍下载入库并启用，`sync` 返回「未配置游戏目录」的说明而不是报错
- `dirs()` 仍只服务部署相关：`deploy` / `sync_deploy` / `purge` / `undeploy` / `drift`；提示文案补充「下载与安装不受影响」
- `uninstall` 在没有可用游戏目录时跳过 purge/redeploy（返回 `deploySkipped: true`），只清理库内文件与记录
- 前端：
  - 安装入口（`pickZips`、拖拽 `addPaths`、下载列表「安装」）不再要求先填游戏目录
  - 安装完成后若 `gameDirExists` 为假，不调用部署、不报「部署失败」，改为提示「已入 MOD 库，配置游戏目录后点部署生效」
  - 只有点「部署」时才校验游戏目录并引导到设置页；部署中心无游戏目录时跳过漂移检查，避免误报
  - 状态条未配置游戏目录不再标红为「目录不存在」，改为说明「仅部署生效需要；下载 / 安装可正常使用」

### 合规边界（不碰）

- 不逆向站点、不模拟点击、不绕过 Premium 下载门槛
- 不重新分发 MOD 文件、不缓存全量数据库
- 请求带可识别 `User-Agent`；429 直接告诉用户"过几分钟再试"，不做重试风暴

### 网络栈：系统代理与系统证书（v0.3.85）

MO2 / Vortex 走系统网络栈，CK 的 `ureq 2` 默认既不读代理环境变量、也不认 Windows 证书库，
会出现「同一条 nxm 链接 MO2 能下、CK 超时或证书错误」。`crates/ck-mod-mods/src/nexus.rs` 统一用
`agent_for()` 构造客户端：

- 启用 `proxy-from-env` + Windows 读取 `HKCU\...\Internet Settings` 的 `ProxyEnable/ProxyServer`
  （Clash / v2rayN 开「系统代理」只写注册表，不写环境变量）
- 启用 `native-certs` 信任系统根证书（含代理工具自签 CA）
- 回环地址直连，不受系统代理影响；nxm 的 `key`/`expires` 做查询参数转义
- 401 / 403 细化为「API key 失效」「链接过期或 key 与网页账号不一致」「CDN 拒绝」，不再笼统提示 Premium

### 已知限制

- **API key 目前明文存在本机设置表里**（换系统钥匙串是后续项）。它只能读你账号的元数据与换下载链接；
  免费账号换直链时，这个 key 必须与浏览器登录的 N 网账号一致
- nxm 链接有效期短（`expires`），过期只能回网页重新点一次
- MD5 拿不到时（API 异常）不阻断安装，但会明确告知"未校验"

## 11. 多游戏抽象（M7）

引擎（安装 / 部署 / 卸载 / 冲突 / 漂移）与游戏无关；一款游戏的全部特殊性集中在
`crates/ck-mod-mods/src/game.rs` 的一个 `GameProfile` 里：

```rust
pub struct GameProfile {
    pub id: &'static str,
    pub name: &'static str,
    pub detect: &'static [&'static str],     // 怎么认出这是这款游戏的根目录
    pub roots: &'static [&'static str],      // 压缩包里这些顶层目录直映游戏根
    pub archive_dir: Option<&'static str>,   // archive 放哪（加载顺序用）
    pub load_order: LoadOrder,               // ModlistTxt | None
    pub frameworks: &'static [Framework],    // 前置体检项 + 谁依赖谁
    pub notes: &'static str,                 // 给用户看的说明
}
```

**加一款新游戏 = 加一条，不动引擎。** 已有两条：`cyberpunk2077` 与 `generic`（纯文件覆盖型，
用来覆盖「其它游戏只换文件」的场景，也是抽象是否真的解耦的试金石）。

### 隔离规则

| 维度 | 规则 |
|---|---|
| MOD 归属 | `mods_item.game_id`，列表 / 部署计划 / 清部署 / 冲突统计全按当前游戏过滤 |
| 目录与库 | 设置按游戏分键：`gameDir:<id>` / `modsDir:<id>` / `installKind:<id>`；读不到时回落旧键（升级兼容） |
| 部署记录 | `mods_deployed.game_id`——否则切游戏后清部署会去删另一款游戏的文件 |
| 加载顺序 | 只对 `load_order = ModlistTxt` 的游戏生成；其它游戏明确返回「不支持」而不是静默写个文件 |
| 前置体检 | 完全由 `frameworks` 描述驱动；通用档为空 |

| 分类 | `mods_category.game_id`：各游戏的分类体系独立（赛博朋克的「基础前置」不该出现在别的游戏里） |
| 标记 | `mods_tag.game_id`：同上，标记也按游戏分开 |
| Profile | `mods_profile.game_id`：列表只显示当前游戏的；跨游戏应用会被拒绝（否则会把 A 游戏的启用状态套到 B 上）；存快照时只收录当前游戏的 MOD |

### 已知边界

- `generic` 档不做 archive 解析（`.archive` 是 REDengine 的容器），它的资源级冲突恒为 0。


---

## 10.10 列表整理与冲突规则（v0.3.99）

### 移除「优先级」：列表顺序只做整理

- 迁移 15：`mods_item.priority` / `mods_profile_item.priority` 改名 `sort_order`，并新增
  `kind` 列（`'mod'` 正常 MOD / `'divider'` 列表分割线）。
- 冲突胜负**只由覆盖规则（`mods_override`）决定**；没有规则时按 MOD 名（忽略大小写、字典序）兜底，
  与列表怎么排无关。`modlist.txt`、部署计划、冲突面板都按这套「覆盖规则 + 名称基准」的生效顺序计算。
- UI 去掉了列表的「优先级」列、详情里的优先级输入、排序菜单里的「按优先级」与行内改数字；
  排序下拉改为「手动顺序 / 名称 A→Z / 名称 Z→A / 最近安装 / 最早安装」。
- 拖动与上移/下移只改列表展示顺序（`sort_order`），**不触发同步部署**；后端移除 `mod_set_priority` 命令。
- Profile、部署快照、清单导入导出记录的是列表顺序；旧清单/旧快照里的 `priority` 字段仍兼容读取。

### 新建空 MOD 移到右键菜单

- 详情底部的「空 MOD 名称，回车创建」输入框已移除；改为在列表空白处或 MOD 行右键 →「新建空 MOD…」弹窗输入名称。

### MOD 组：勾选批量加入 / 移出

- 新增命令 `tag_set_members { tagId, modIds }`：整体替换某个 MOD 组的成员（只允许当前游戏的正常 MOD）。
- 顶栏 MOD 组区域每个组新增 ✎ 按钮、末尾新增「＋ 组」按钮，打开组管理弹窗：
  可改组名、搜索 MOD、勾选/取消成员（全选当前、清空）、保存后一次性写入；也支持删除该组。
- 原有「多选 → 加入组」保留。

### N 网依赖列表（GraphQL v2）

- 新增命令 `nexus_requirements { id }`：对当前 MOD 的 N 网来源（`nexus_game/nexus_mod_id` 或 `source_url`）调用
  公开 GraphQL v2 `https://api.nexusmods.com/v2/graphql`，查询 `mod.modRequirements`：
  - `nexusRequirements.nodes`：站内依赖（`modId / modName / notes / externalRequirement`）与站外链接（`url`）
  - `dlcRequirements`：资料片要求（`gameExpansion.name / notes`）
- 先 `game(domainName)` 取数字 `gameId`，再查 `mod(modId, gameId)`；**公开 MOD 无需 API key**（填了 key 会附带 `apikey` 头）。
- 返回 `{ game, modId, modName, items: [{ name, modId, url, notes, kind: mod|external|dlc, inLibrary, enabled, localId }] }`，
  按 `mods_item.nexus_mod_id` 或名称标出「已在库 / 已装未启用 / 未安装」。
- UI：MOD 详情「依赖」行与右键菜单（有 N 网来源时）新增「从 N 网获取」，弹窗勾选依赖后
  「写入依赖声明」会合并到 `mods_require`，之后「依赖体检」即可检查缺失/停用。

### 列表分割线

- `divider_add { title, afterId? }` 新增一条 `kind='divider'` 的记录（`name` 即标题，`enabled=0`，不参与部署/冲突/统计/扫描）；
  `mod_update` 改名、`mod_remove` 删除；列表空白处 / 行右键可「添加分割线…」「重命名分割线…」「删除分割线」。
- 样式：金色双侧渐变连线 + 居中胶囊标题 + 柔和光晕，行高与普通行一致（虚拟列表按 54px 计）。
- 只在「手动顺序 + 无分类/组/搜索筛选」时显示；切换到名称/时间排序或筛选时自动隐藏，避免干扰筛选结果。
- 工具栏新增「＋ 分割线」按钮（默认插在当前选中 MOD 下方，未选中则追加到末尾）。

---

## 10.11 分类重命名、标签列与依赖/冲突总览（v0.4.0）

### 分类重命名

- `category_save` 支持只传 `{ id, name }` 改名：没给 `color` 时保持原颜色（之前会把颜色清零）；
  改名校验同游戏下不重名（忽略大小写）、不允许空名。
- 左侧分类行支持**双击改名**，或悬停后点 ✎ 在行内输入：回车/失焦保存，Esc 取消；
  改完不丢分类下的 MOD。删除按钮仍是 ✕。

### 标签独立成列 + 图标优化

- MOD 列表新增 `标签` 列（位于 MOD 名称与冲突列之间）：只放 MOD 组标签，不再挤在名称旁；
  最多显示 2 个标签 + `+N`，完整列表在 title 中。
- 标签统一使用清晰的「吊牌」SVG 图标（表头、行内标签、MOD组栏与组按钮），
  并按组 `color` 序号给 6 档稳定色相，背景/描边/文字一起着色，不再是一排难分辨的小字。
- 覆盖规则计数（⇄x/y）移到名称下方的元信息行，名称行更干净。
- 窄窗口（≤1200px 收窄列宽、≤1040px 与冲突列一起隐藏），保证名称列仍有空间。

### 依赖与冲突直观查看

- `mod_list` 返回的每条 MOD 新增 `requires: string[]`（来自 `mods_require`），前端可直接构建全库依赖关系。
- 页头「冲突」升级为「依赖与冲突」，徽标数 = 文件冲突数 + 依赖问题数；弹窗分两个页签：
  - **依赖关系**：顶部汇总「依赖问题 / 文件冲突 / 资源冲突」；问题区列出启用中 MOD 的
    缺失前置（未安装）与被停用前置；下面的关系表按 MOD 展示「需要（✓ / ⏸ / ✕）」与「被依赖」，
    点名字直接跳到对应 MOD。口径与后端口径一致：只看启用中的 MOD。
  - **冲突**：先给「覆盖关系」汇总（赢家 → 输家 × 文件数，标出规则裁决），再列同路径文件明细
    （绿色「胜」= 生效、划线 = 被覆盖）与归档内资源冲突；点击行/卡片即可定位。
- MOD 详情新增「冲突关系」行：直接列出「我覆盖 X ×N」「被 Y 覆盖 ×M」可点击跳转；
  「依赖」行补充「被依赖」列表，知道谁依赖当前 MOD。
- 依赖/冲突都可以从详情一键打开统一弹窗，不再藏在部署中心的「依赖体检」里。

---

## 10.12 分类与覆盖选项独立成列（v0.4.1）

- MOD 列表表头与行改为 10 列：拖动 | 封面 | MOD | 分类 | 标签 | 覆盖 | 冲突 | 上移 | 下移 | 启用。
- 「分类」独立一列，纯文本显示（未分类弱化），不再做成名称下方的标签胶囊；名称下方元信息只留版本与作者。
- 「覆盖选项」独立一列：显示 ⇄ 图标与 `覆盖/被覆盖` 计数（无规则时显示 —），点击该格直接打开当前 MOD 的覆盖选项，不再追加在名称后面。
- 响应式：≤1200px 收窄各列；≤1040px 隐藏「标签」「MOD组」「冲突」列，保留分类与覆盖列。（v0.4.5 新增「MOD组」列后为 11 列：拖动 | 封面 | MOD | 分类 | 标签 | MOD组 | 覆盖 | 冲突 | 上移 | 下移 | 启用。）

---

## 10.13 侧栏标签管理（v0.4.2）

- 左侧栏在分类下方新增 **TAGS · 标签** 区域，对应列表的「标签」列：
  - 「全部标签」清空筛选；每个标签显示吊牌图标（按组色相着色）与 MOD 数，点击按该标签筛选（再点取消）。
  - 行尾 ✎ 打开该标签的管理弹窗：改名、搜索/勾选成员、删除。
  - 标题右侧「＋ 新建」直接打开新建标签弹窗；底部输入框输入名称回车创建，新建后同样进入成员勾选弹窗。
- 原列表上方的 MOD 组快捷条保留不变。

---

## 10.14 侧栏分类/标签页签与列头管理入口（v0.4.3）

- 左侧栏不再把分类与标签上下堆叠：统计区下方改为「分类 / 标签」两个页签，各带数量徽标，共用同一管理区域，避免长列表把标签区挤出视野。
  - 分类页签保留全部 / 未分类 / 新增 / 行内重命名 / 删除与拖放归类。
  - 标签页签保留全部标签 / 标签筛选 / ＋ 新建 / 行尾 ✎ 管理（改名、成员勾选、删除）/ 回车新建。
- 列表表头「标签」列新增齿轮按钮作为**管理入口**：点击后左侧栏自动切到「标签」页并滚回顶部，不必再猜标签在哪管理。

---

## 10.15 N 网下载稳定性与代理诊断（v0.4.4）

### 下载中断重试 + 断点续传
- 症状：CDN / 代理链路中途断开时 ureq 报 `unexpected end of file`，旧实现直接失败并残留损坏文件。
- 现在下载写入 `downloads/<name>.part`：
  - 读循环遇 `UnexpectedEof` / 网络错误 / 连接失败 / 429 / 5xx 时最多重试 **5 次**（300ms、600ms、900ms、1200ms 退避）。
  - 保留 `.part`，下一轮带 `Range: bytes=<已下载>-`；服务器回 `206 Partial Content` 则续写（校验 `Content-Range` 起点），回 `200` 则清空重下；`416` 删除残留从头下。
  - 读完用 `Content-Length` / `Content-Range` 校验总长度，`have < total` 视为未完成继续续传；`have > total` 或空文件重下。
  - 完整写入后才原子改名成最终文件，再从磁盘统一算 MD5（续传路径也一致）。
  - 最终失败时保留 `.part`，下次重试可继续断点续传；错误信息写明已重试次数与已保存字节。
  - 请求带 `Accept-Encoding: identity`，避免中间层改写字节日志 / 压缩导致长度对不上；read timeout 放宽到 120s。

### 并发入队：一条失败不再挡后面的链接
- 深链/路由 `query.nxm` 支持数组；App 侧把同一批深链合并进 query，`consumeDeepLink` 一次消费全部，且读取 query 后立刻释放锁、**不 await 下载本身**。
- `startNxmDownload` 独立启动并发下载；队列条目用不可变替换更新状态（修复直接改 raw 对象导致 Vue 不重渲染、状态卡住的问题），同链接正在下载时不重复触发。
- 下载成功但 `addPaths` 入安装队列失败时不再把已成功的下载标成失败。

### 网络出口诊断（是否为系统代理）
- 新增后端命令 `nexus_network_info`，返回 `source: windows-system | env | direct | local`、实际代理地址与可读 `label`。
- 「从 N 网下载」弹窗与 MOD 设置页显示 **下载网络**，可点「重新检测」：
  - `系统代理 · 127.0.0.1:7890`（Windows HKCU `ProxyEnable=1` + `ProxyServer`，与浏览器同源）
  - `环境变量代理（HTTPS_PROXY）· …`
  - `直连（未检测到系统代理）`
- `agent_for` 统一按该检测结果配置 ureq：Windows 系统代理优先（与浏览器 / MO2 一致），其次环境变量代理，本地回环永远直连；不再出现两套判断不一致。

---

## 10.16 标签与 MOD 组分离、MOD 组列、显式部署（v0.4.5）

### 标签与 MOD 组是两套独立数据

此前「标签」和「MOD 组」共用 `mods_tag` / `mods_item_tag`，左侧栏「标签」页管理的其实是 MOD 组。现在彻底拆开：

- **MOD 组**（`mods_tag` / `mods_item_tag`，接口 `tag_*` / `group_set_enabled` / `mod_set_tags` / `mod_bulk_add_group`）：
  仍有整组启用 / 停用语义（停用组 = 组员各自 `enabled=0`）；左侧栏「MOD组」页 + 列表上方 MOD组快捷条 + 列表「MOD组」列展示。
- **标签**（新表 `mods_label` / `mods_item_label`，接口 `label_list` / `label_save` / `label_remove` / `mod_set_labels` / `label_set_members`）：
  纯归类 / 展示 / 筛选，**没有开关语义，也不参与部署**；左侧栏「标签」页 + 列表「标签」列展示。
- `mod_list` 每条 MOD 同时返回 `tags`（MOD 组）与 `labels`（标签）；清单导出/导入也分 `groups` / `labels` 两个字段。
- 左侧栏三个页签：分类 / 标签 / MOD组，各自独立筛选（分类 + 标签 + MOD组 可叠加 AND）；「全部标签」「全部 MOD 组」分别清空自己的筛选。
- 列表为 11 列：拖动 | 封面 | MOD | 分类 | 标签 | MOD组 | 覆盖 | 冲突 | 上移 | 下移 | 启用；
  「标签」「MOD组」列头各有齿轮入口，点击自动切到左侧栏对应页签。

### MOD 详情不再支持新建 MOD 组

- 详情「MOD组」行只保留已有组的选择/取消，**移除新建输入框**；新建 MOD 组统一在左侧栏「MOD组」页、列表上方「＋ 组」或 MOD 组管理弹窗里完成。
- 详情新增「标签」行（同样只选已有标签，不提供新建输入框）；新建标签在左侧栏「标签」页或列表「标签」列头齿轮进入。

### 部署只由用户点「部署」触发

- `install_zip`、`mod_set_enabled`、`mod_bulk_set_enabled`、`group_set_enabled`、`override_set`、`profile_apply`、
  `framework_download` 等只改库状态，并写入 `mods_deploy_dirty` 标记；**不再自动调用 sync_deploy**（该函数已移除）。
- 只有 `deploy` 成功（未取消且无失败文件）才清除待部署标记；`deploy_rollback` 仍按回滚语义重新部署一次。
- `uninstall` 只立即清理该 MOD 自己已落盘的 `mods_deployed` 文件并还原备份，不重部署其它 MOD；剩余接替/差异标记为待部署。
- `status` 新增 `deployPending` / `deployReason`：`deployStatus` 为 `deployed` 仅在无待部署改动且文件数一致时成立；
  页头新增状态徽标 + 状态条继续显示「部署状态：已全部部署 n/n / 有改动待部署 / 未部署 / 部分部署 / 待清除部署」。
- 前端安装完成、启停、批量启停、组启停、覆盖规则、应用 Profile、自动下载前置等操作后的提示统一改为「待部署，点「部署」生效」。

## 分类与分割线统一、二级分类、分组底框（2026-12-29）

- **分割线 = 分类**：新增分割线（`divider_add`）会同时新建同名分类并把分割线行绑定到该分类（`mods_item.category_id`）；
  左侧栏新建分类（`category_save`）也会自动补一条分割线。删除分割线 = 删除分类（含其二级分类），MOD 不连带删除。
  改名分割线（`mod_update` 或 `category_save`）会同步分类名与二级显示名。
- **按位置自动归类**：`resync_categories_by_order()` 按列表顺序重算——MOD 归属于它上方最近一条分割线对应的分类（最前面无分割线则未分类）。
  拖动（`mod_move`）、新建空 MOD、安装、收编目录、批量归类、清单导入后都会同步；指定分类的 MOD 会被放到该分类分割线下方。
- **二级分类 / 二级分割线**：`mods_category.parent_id` 支持两级（最多两级）。分割线行只显示分类自己的名称（不拼父级前缀），
  通过标题前的层级图标区分一级（层叠图标）/二级（折线箭头图标），列表不做缩进错位；
  `divider_add` 可传 `parentId`（省略 `afterId` 时插到父级区段末尾），`category_list` 返回 `parentId` 与 `fullName`（父级>子级，供分类列/提示展示）。
- **分组底框与折叠**：默认分组视图（手动顺序、无筛选）下，分割线之间按分类 `color` 映射色相渲染底框（首尾圆角、左侧色条、二级缩进）；
  分割线可折叠（按游戏持久化到 localStorage），折叠后隐藏本段 MOD 与下级分割线。虚拟滚动在分组视图下关闭（行高不固定）。
- **界面**：MOD 模块去掉最外层黑底卡片（`.mods-page` 透明、无边框阴影，三栏改淡玻璃底），全模块字号整体上调约 1.5px；
  弹窗正文/标题字号对齐。
- 数据迁移 v17：旧分割线转分类、旧分类补分割线，按分类重建列表段落并给全同色分类分配不同色相。

## 侧栏可调宽与多选筛选（2026-12-29）

- **左侧分类栏可拖动调宽**：三栏网格首列改为 `var(--cat-w)`，默认 208px，范围 168–440px；分类栏右边缘有拖柄（`.cat-resizer`，双击恢复默认），宽度按 `ck.mods.leftPaneWidth` 存 localStorage；响应式断点同样使用该变量。
- **分类 / 标签 / MOD 组多选筛选**：三套筛选各用数组（`activeCats` / `labelFilters` / `tagFilters`），点击一次选中、再点一次取消，「全部」/「全部标签」/「全部 MOD 组」清空对应筛选。
  - 同一维度内多选取并集（OR）；不同维度之间取交集（AND）；
  - 选中一级分类时自动包含其下的二级分类；支持与「未分类」一起多选；
  - 有任何筛选/搜索时列表回到平铺模式（不显示分割线分组）；删除分类/标签/组时同步清理失效的筛选项。

## 磁盘重扫：孤儿目录支持删除（2026-12-29）

- 后端新增 `orphan_delete` 命令：只允许删除 MOD 库 `mods/` 根目录下的直接子目录（canonicalize 后校验父目录，防路径穿越/符号链接越界），
  且该目录不能被库里任何 `mods_item.staging_dir` 引用；删除成功返回删除的文件数与字节数。
- 前端「部署中心 → 库维护 → 磁盘重扫」弹窗：每个孤儿目录行尾新增「删除」按钮，并提供「全部删除」；
  删除前弹 `ConfirmDialog` 二次确认（标注文件数与大小、不可恢复）；成功后从当前扫描结果移除，
  失败项以 Toast 汇总（已删 n 个 / 失败 m 个及原因）。

## N 网 API 请求重试（2026-12-30）

- 症状：`download_link.json` 在 TLS 握手阶段偶发 `tls connection init failed: unexpected end of file`，
  此前 `get_json` 只请求一次，瞬时抖动会直接报给用户（下载记录里可见该错误，尚未进入文件名/下载阶段）。
- 现在 `get_json` 对连接失败 / TLS 握手 EOF / 响应体截断最多退避重试 **3 次**（300ms、600ms）；
  401 / 403 / 429 等确定性错误不重试，保留原有提示。新增单测 `get_json_retries_transient_eof`。
- 说明：v0.4.11 的文件名修复只作用于成功换回直链之后，不会引发该 TLS 错误。

## 下载队列、真实进度与体验修复（v0.4.21）

- **安装进度改为真实解压进度**：`engine::extract_zip` / `extract_sevenz` / `extract_archive` 增加进度回调，按实际落地文件数回报
  done/total；`install_zip` 以 80ms 节流发 `mods.install.progress { done, total }`（首尾必发）。前端安装弹窗按
  「第 i/N 个包 + 当前包解压文件数」计算总进度，按钮显示 `安装中… xx%`，不再是用计时器估的假进度条。
- **下载队列与下载列表合并**：`nxm_enqueue` 把 nxm 链接直接写入 `mods_download`（status=queued）并交给后台单线程下载；
  事件 `mods.download.changed` / `mods.download.progress { id, done, total }` / `mods.download.done { ok, ... }`。
  `download_list` 返回 `{ items, active }`，每项带 `installed`（按当前游戏 MOD 的 `nexus_mod_id` 或同名匹配），
  前端只保留「下载列表」一个入口，按 `queued / downloading / done / error` 状态区分；应用重启后残留的未完成记录显示为
  「下载已中断」并在错误提示里说明需要重新从网页加入。「从 N 网下载」弹窗改名为「从 N 网链接下载」，只用于人工粘贴 nxm 链接。
  列表里已安装的 MOD 显示「已安装」徽标和「MOD 库已有，可直接启用」，安装按钮文案改为「重新安装」。
- **移除下载记录可选是否删文件**：`download_remove` 支持 `deleteFile`（拒绝移除进行中的任务；删文件时一并清 `.part`），
  前端移除前弹确认框提供「只移除记录」「删除记录和文件」两个按钮；「清空记录」只清非活跃记录。
- **打开下载的压缩包报「拒绝访问压缩文件夹」**：Windows 上 `shell_reveal` 之前把 zip 文件路径直接交给 `explorer`，
  explorer 会把 zip 当「压缩文件夹」挂载打开并拒绝访问。现在文件路径改用 `explorer /select,"<路径>"`（`raw_arg` 保证
  `/select,` 和路径同参数、路径用反斜杠）定位选中；目录才直接打开。
- **详情里「从 N 网获取依赖」时有时无**：安装时若没有携带 nexus 参数，会按 `mods_download.path == 压缩包路径` 回查补齐
  `nexus_game/nexus_mod_id/nexus_file_id`；迁移 v18 后还会执行 `backfill_nexus_from_downloads`，把历史上
  「MOD 名 == 下载文件名去扩展名（不区分大小写）」的记录回填到 `mods_item`。现在凡是从下载列表安装的 MOD 都有来源信息。
- **二级分类名称**：列表分类列只显示分类自身名称，不再拼成「一级 > 二级」。
- **表头字号**：列表表头由 10px 调到 32px 行高、11px 加粗等宽字体。
- **MOD 设置里的 N 网 Key 输入框**：加高到 36px，加「已保存 / 未设置」状态胶囊徽标，说明文字独立成块并与主体区分，
  支持回车保存、空值禁用保存。

## 并发下载、依赖页一键下载与前置识别（v0.4.22）

- **下载队列并发化**：`DownloadState` 由单工作线程改为线程池（`workers` 计数），并发上限读全局设置
  `downloadConcurrency`（默认 5，范围 1–10，保存在应用设置里）；「MOD 设置」新增「同时下载数量」下拉，
  `settings_set` 改完立即 `kick_downloads()` 生效。队列仍统一由 `active`/`queue` 管理，状态与事件不变。
- **下载列表「安装」按钮看不清**：弹窗被 Teleport 到 `body`，拿不到 `.mods-page` 上的 `--m-*` 令牌，
  `.dl-mini.primary` 的 `var(--m-gold)` 失效退成透明背景 + 深色文字，和暗底几乎一样。
  在 `html[data-ck-shell][data-module='mods']` 补齐整套 `--m-*` 令牌，并给 `.dl-mini.primary` 固定金底/深字/描边与 hover。
- **N 网依赖页可直接加入下载列表**：后端新增 `nxm_enqueue_mod { game, modId }`：用 API key 调 `files.json` 取最新 MAIN
  文件后入队；`nexus::download_with_progress` 在 link 没有 `key/expires` 时不再拼查询参数（应用内直接下载，需 Premium；
  免费账号 403 时给出「回网页点 Mod Manager Download」提示）。依赖列表每行未安装的站内依赖增加「加入下载列表」，
  已下载/下载中显示状态；对应本游戏前置框架的 GitHub 外链依赖增加「下载前置」按钮（走 `framework_download`）。
- **GitHub 前置框架识别为已安装**：`frameworks()` 的 `present` 改为「游戏目录已有文件 **或** 库里有同名框架 MOD 且已启用」，
  并返回 `deployed` / `inLibrary` / `enabled`（未部署时界面显示「已安装 · 待部署」）。
  `require_list` / `mods_check_requires` / `nexus_requirements` 统一按「精确名 → 归一化名（忽略空格/横线）→
  框架别名/仓库映射」匹配库中 MOD；别名覆盖 CET↔Cyber Engine Tweaks、Input Loader、REDmod、Archive XL 等，
  N 网外链 URL 命中框架 GitHub 仓库也能映射（返回 `framework` / `canDownload` 供前端一键安装）。

## 冲突对比、覆盖过滤、RAR、N 网跳转与别名（v0.4.23）

- **覆盖选项只看冲突**：弹窗顶部显示「共 N 个 MOD，其中 M 个有同路径冲突」，新增「只看有冲突项」开关过滤掉
  `sharedFiles == 0` 的候选（已勾选的规则与「它覆盖本 MOD」的阻断项始终保留，避免保存时被隐形清掉）。
- **依赖与冲突页面放大**：`Modal` 新增 `xl` 档（最大宽度 1180px / 正文最小高度 56vh），依赖与冲突总览改用 `xl`；
  覆盖关系按「胜出 · 生效 → 被覆盖」一行一对展示，带冲突文件数、规则标记与「查看冲突」按钮，不再和长路径列表挤在一起。
- **冲突对比弹窗**：冲突页不再直接铺「同路径文件」清单；点某一对的「查看冲突」打开左右双栏对比弹窗：
  左栏 MOD A（胜出、生效，橙色）、右栏 MOD B（被覆盖，红色），按同一文件逐行对齐，冲突文件高亮，
  默认「只看冲突文件」，可取消勾选查看两边全部文件；归档内资源冲突收进可折叠 `<details>`。
- **列表冲突列语义修正**：`engine::Plan::mod_counts()` 之前把 `i > 0` 的候选也计入「覆盖」，导致被覆盖的 MOD
  同时显示「覆盖」和「被覆盖」。现在只有胜者（第 0 个）计 `overwrites`，其余候选只计 `overwrittenBy`；
  列表列分别显示绿色「覆盖 N」、红色「被覆盖 N」；只有当 `overwrittenBy >= fileCount`（所有文件都被覆盖）时才额外标「全被覆盖」。
- **RAR 安装**：`ArchiveKind` 新增 `Rar`，按魔数 `Rar!\x1A\x07` 与 `.rar` 识别；`engine` 通过系统工具解压，按优先级尝试
  7-Zip / UnRAR / bsdtar（Windows 固定用 `%SystemRoot%\System32\tar.exe`，避免 PATH 里的 GNU tar 先命中；macOS 用 `/usr/bin/tar`）；
  列表、预览、剥离 wraper、解压哈希与进度走与 zip/7z 相同的 `inspect_archive` / `extract_archive` 流程；
  N 网下载补扩展名也识别 rar 魔数；前端文件选择与拖拽提示更新为 zip / 7z / rar。
- **详情页跳 N 网下载页**：`mod_list` 多返回解析后的 `nexusGame` / `nexusModId`（`nexus_source_of` 兼容只填了来源链接的老数据）；
  详情头部增加「N 网下载页 ↗」按钮，右键菜单增加「打开 N 网下载页」，打开 `https://www.nexusmods.com/<game>/mods/<id>?tab=files`。
- **MOD 别名**：迁移 v19 给 `mods_item` 加 `alias` 列；`mod_update` 接受 `alias`（空串 = 取消别名）；`mod_list` 返回 `alias`。
  编辑弹窗新增「别名」字段；列表、搜索、按名称排序用别名（无别名回退原名），详情标题显示别名并保留「原名：xxx」。

## 拖拽排序、MOD 版本号与前置改走 N 网（v0.4.24）

- **拖拽排序不卡顿、不再误跳末尾**：根因有三处：① 落回自己身上时 `rest.indexOf` 返回 -1，被当成「放到最后」→ 直接跳列表末尾；
  ② 落点用列表下标记录，排序视图切成「手动顺序」或多选刷新后下标错位；③ 每次拖完都在 `moveMod` 里 `await store.load()` 跑整包 8 个 IPC。
  现在拖动状态全面改为按行 `id`（`data-id` / `dragId` / `dropTarget.id`），拖回自己 = no-op；`pointermove` 用 `requestAnimationFrame`
  节流并用 `elementFromPoint` 命中行，拖到容器上下边缘自动滚动；松手时 `moveMod` 先乐观重排本地列表（`store.items` 立即更新），
  后端 `mod_move` 成功后只后台轻量刷新 `mod_list + category_list`（`refreshModsLight`，带请求序号防旧响应覆盖新拖动）；
  拖动结束 300ms 内抑制 click 防误选中。
- **MOD 版本号自动显示（像 GitHub 前置一样）**：
  - 迁移 v20 给 `mods_download` 加 `version` 列；`nexus::Downloaded` 读取文件元数据里的 `mod_version` / `version`；
    `nxm_enqueue_mod` 入队时即保存 `latest_main` 返回的版本，下载完成后 `run_download_job` 用文件元数据补齐；`download_list` 返回 `version`。
  - `install_zip` 接受 `nexus.version` 或按下载记录路径回查版本写入 `mods_item.version`，并同步写入 N 网来源链接；
    本地 zip 没有 N 网元数据时用 `guess_version_from_name` 从文件名提取（如 `ArchiveXL 1.19.0` → `1.19.0`，不误抓纯数字/日期）。
  - 新增 `nexus_fill_versions` 命令：对库里已有 N 网来源但 `version` 为空的旧 MOD，按 `nexus_file_id` 查
    `files/{id}.json`（缺 file_id 回退 `latest_main`）回填版本号，只补空值不覆盖手填；前端进入 MOD 页且已填 N 网 Key 时静默执行一次。
- **前置框架改从 N 网下载 + 页面跳转**：`Framework` 增加 `nexus_mod`（RED4ext 2380 / redscript 1511 / ArchiveXL 4198 /
  TweakXL 4197 / Codeware 7780 / CET 107 / Input Loader 4575）；`framework_download` 改为 `latest_main` + `download_with_progress`，
  不再依赖 GitHub；`frameworks` 返回 `nexusModId / pageUrl`（N 网页面）。部署中心与「N 网依赖列表」弹窗中，缺失前置提供
  「N 网下载」与「N 网页面 ↗」两个入口（Premium 可应用内直连；免费账号 403 时提示并跳转 N 网页面用 Mod Manager Download）；
  依赖列表项新增 `pageUrl`，外部依赖也可直接打开页面。`frameworks / framework_library_row / find_lib_match / nexus_requirements`
  统一支持按 N 网 modId 与别名识别手动从 N 网安装的前置；手动安装的框架自动统一命名并归入「基础前置」。
