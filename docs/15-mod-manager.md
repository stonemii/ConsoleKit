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
  staging_dir TEXT NOT NULL,    -- 相对 MOD 库的路径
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

### 顺序的三种设置入口（都要有，别只留拖拽）

| 入口 | 适合 | 实现 |
|---|---|---|
| 列表里点**顺序列的数字** | "我就要它排第 3" | `mod_set_priority`：插到第 N 位，其余顺延，优先级重写成连续 1..N |
| 行首把手**拖动** | "大致挪一下" | 指针事件，写回整份顺序 |
| 行尾 **↑ ↓** | 精确一格 / 键盘党 | 相邻交换 |
| 详情区**加载顺序行** | 选中某条时直接改 | 同第一个 |

优先级是**全局**的（不是每个分类各排一套），因为游戏只认一份 `modlist.txt`；
列表里显示的是全局序号，筛选不影响它。

## 7. 前置框架体检

按标志文件存在与否判断（只读，不猜版本）：

| 框架 | 标志路径 |
|---|---|
| RED4ext | `red4ext/RED4ext.dll` |
| redscript | `engine/tools/scc.exe` |
| ArchiveXL | `red4ext/plugins/ArchiveXL/ArchiveXL.dll` |
| TweakXL | `red4ext/plugins/TweakXL/TweakXL.dll` |
| Codeware | `red4ext/plugins/Codeware/Codeware.dll` |
| CET | `bin/x64/plugins/cyber_engine_tweaks.asi` |
| Input Loader | `r6/input` |
| REDmod | `tools/redmod/bin/redMod.exe` |

依赖链预警：缺 RED4ext → ArchiveXL / TweakXL / Codeware 全部静默失效。
MOD 可在元数据里声明所需前置（v1 手填，v2 从模组页自动识别）。

## 8. Profile

- 一个 Profile = 启用集合 + 优先级快照 + 名字
- 切换 = 落库 → 重新部署（只做增量 diff：算出文件集合差异，只删/加变化部分）
- v1 不做"每个 Profile 独立存档目录"（CP 存档路径固定），只做 MOD 集合隔离

## 9. UI

- **游戏画廊（模块首屏）**：每款游戏一张封面卡（MOD 数 / 是否可排序 / 前置检测项数 / 「上次打开」）。
  封面由用户自选图片，本机读成 data URL 显示；**不带任何游戏官方素材**（版权）。
  首次进入停在这里；选过游戏后再次进模块自动进上次那款；
  从游戏页点「画廊」回来时带 `?stay=1`，避免被自动跳转弹回去。
- **主界面**：左分类 / 中优先级列表（行内显示 `覆盖 N` `被覆盖 M`）/ 右详情（文件树 + 冲突摘要 + 预览/冲突/卸载）
- **冲突中心**：按目标路径聚合，覆盖链可视化，行内可"交换/置顶"；顶部分开"同路径文件"与"归档内资源"
- **部署中心**：安装方式、跨盘警告、部署预览（新增/覆盖/冲突/降级计数）、清除部署、备份区占用、漂移修复
- **设置**：游戏目录、MOD 库、安装方式默认、哈希库路径（可选）

## 10. 里程碑

| 阶段 | 内容 | 依赖 |
|---|---|---|
| M1 | 模块骨架 + 表 + 分类 + 列表 UI | ✅ v0.3.20 |
| M2 | 安装/卸载/部署/漂移（两种方式） | ✅ v0.3.21（真实包验证通过） |
| M3 | archive 解析（哈希集合）+ 冲突引擎 | ✅ v0.3.21（样本 `ImmersiveDoorOpening.archive` 解析出 17 个资源） |
| M4 | 加载顺序 + modlist.txt + REDmod 顺序 | ✅ v0.3.22（modlist 写入/还原；REDmod 只读展示） |
| M5 | Profile + 前置体检 + 部署中心 UI | ✅ v0.3.22 |
| M6 | 打磨（归类/拖拽/搜索/卸载确认/冲突可读性）、测试、发布 | ✅ v0.3.23 |
| M7 | 多游戏抽象（game profile）+ 游戏切换 | ✅ v0.3.24 |
| M8 | 游戏画廊（首屏）+ 记住上次游戏 + 自定义封面 | ✅ v0.3.27 |
| M9 | 拖动排序重写 / 标记与批量启停 / 分类按游戏隔离 | ✅ v0.3.29 |

M1/M2/M4 可在没有游戏文件的机器上开发与自测；M3 必须有样本，M6 需要 Windows 实机验证。

## 10.5 单条 MOD 开关（生效/失效）

每条 MOD 都有自己的开关，且**拨开关必须真的动文件**——只改数据库、游戏里没变化的开关是骗人的。

实现上不重跑全量 `deploy()`（那会「全清再全写」），而是 `sync_deploy()` 做差量：

1. 算出期望（每个目标路径的胜者）与现状（`mods_deployed`）
2. **先删**：不再需要、或换了主人的路径（换主人必须重写，否则新胜者的文件进不去）
3. **再补**：期望里有、现状没有的路径（写之前若目标已存在则先备份）
4. 重写 `modlist.txt`

好处：一次开关只影响这条 MOD 那几十个文件；被它压住的 MOD 会自动接回（因为胜者变了）。
UI 上：列表每行可见「被覆盖 N」/「全被覆盖」，详情显示「游戏目录 N / 总文件数」，
拨动后提示 `+added / -removed`。

## 10.6 包（bundle）：把若干 MOD 打成一个整体

「包」不是标签，而是**外层总闸**：一组 MOD 打成一个包，包有一个自己的开关，
一关就整组不生效，不必逐条去关。

| 概念 | 语义 | 数据 |
|---|---|---|
| 分类 | **单选归属**（一个 MOD 属于一个分类） | `mods_item.category_id` |
| 包 | **多选分组 + 外层开关**（一个 MOD 可进多个包） | `mods_tag.enabled` + `mods_item_tag` |

生效判定（部署计划里的一条 SQL 条件）：

```
MOD 生效 ⇔ mod.enabled = 1  AND  它所属的每个包都 enabled = 1
```

要点：
- **包停用不改成员的 `enabled`**。成员的独立开关状态必须保住——包只是外层闸门，
  重新打开包时成员原来开着的还是开着。
- 包停用后，成员即使自身开着也**不落盘**；UI 上标「包已停用」并置灰，避免"看着开着其实没生效"。
- 变更时**只做一次** `sync_deploy`（差量），不是每个成员同步一次。
- 同一个 MOD 进多个包时，任一包停用即可拦住它——这是"整体"语义最直观的解释。

## 10.7 拖动排序

`<button>` 上挂 HTML5 `draggable` 不可靠（没有 dataTransfer 时部分浏览器不起拖，
且没有落点提示）。改成**指针事件**：按下把手记录起点 → `pointermove` 用行中点算目标索引 →
松开把「整份全局顺序」写回（在全局数组里把拖动的 id 挪到目标 id 的位置，因此在分类/标记
筛选下拖动也不会把顺序搞乱）。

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
