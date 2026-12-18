# ConsoleKit

桌面端个人工作台：启动应用（应用域）· 管理技能资产（技能域）· 运行命令与监管进程（命令域）· 整理浏览器书签（书签域）· 看剪藏（剪藏域）· 截图与标注（截图域）。

- 设计简报与 80 张画板：`design/brief.md`（画布 <https://ardot.tencent.com/file/752167863684987>）
- 实现方案（插件式多域模块架构）：`docs/实现方案.md`
- 截图模块（截屏 / 标注 / 按日期归档 / 钉图）：`docs/16-screenshot.md`
- 书签桥扩展（MV3，`chrome.bookmarks` 双向同步）：`extensions/bookmark-bridge/README.md`
- 书签导入支持浏览器导出的 HTML / JSON（Netscape 格式），**保留文件夹层级**；
  没连扩展也能先排队，扩展连上后自动写入

## 开发

```bash
pnpm install          # 前端依赖
pnpm typecheck        # 全仓 TS 类型检查
npx eslint packages apps --ext .ts,.vue   # 隔离红线（R1–R3，含 SFC 的 <script setup>）

cargo check -p ck-kernel -p ck-mod-app -p ck-mod-skill -p ck-mod-command -p ck-mod-bookmark
cargo test -p ck-kernel    # 拔模块 / 迁移幂等 / R5 / R6 守门测试

cargo tauri dev       # 需 @tauri-apps/cli（apps/desktop devDeps）
```

## 结构

```
packages/kernel      前端内核：模块契约、EventBus、IPC、Esc 栈、平台分支
packages/ui          设计系统：tokens + PageHeader / FilterBar / ConfirmDialog / ToastStack
packages/mod-app     应用域（A 屏）
packages/mod-skill   技能域（S 屏）
packages/mod-command 命令域（C/R 屏）
packages/mod-bookmark 书签域（B 屏）
packages/mod-clippings 剪藏域（C 屏）：Gitee / GitHub 上的剪藏镜像（可改标签 + 回写）
                     （与书签备份共用「设置 → 云端仓库」这份配置）
packages/mod-screenshot 截图域：xcap 截屏 + Canvas 标注 + 按日期归档 + 钉图
apps/desktop         组合根：壳 + 窗口 chrome + hub 首页 + tauri 壳 crate
crates/ck-kernel     后端内核：模块 trait、SQLite 迁移命名空间、配置、事件
crates/ck-mod-*      各域后端（含 bookmark：本地桥 / 快照 / 操作队列 / 导出 / GitHub 备份；
                     clippings：Contents API 拉取 + 本地镜像表）
extensions/          MV3 扩展（bookmark-bridge：chrome.bookmarks 双向同步）
```

**隔离规则**：模块之间禁止互相依赖（eslint/cargo 双侧强制）；跨域只走 kernel 的 EventBus；
IPC 命令强制 `domain__action` 前缀；数据表前缀 `app_ / skill_ / cmd_ / bm_ / clip_ / shot_`；
拔掉任一模块（`cargo build --no-default-features` 或注释一行 register）壳照常启动。

## 剪藏域

把 **ClippingsAPP**（手机端）同步到 Gitee / GitHub 的剪藏镜像读进桌面端；可改标签并回写。
数据契约与手机端 `lib/store.dart::buildSyncPayload` 一致——远端是**一个 JSON 文件**（默认
`clippings/backup.json`），经 Contents API 以 base64 存放：

```json
{ "app": "clippings", "formatVersion": 1, "exportedAt": "…",
  "clips": [{ "id","type","title","summary","source","url","domain","tags":[],"createdAt","imageFileName","readCount" }],
  "tags": [{ "name","color","sort" }], "settings": {…}, "images": ["x.jpg"] }
```

- **读 + 回写**：默认只读；本地改过标签后可「回写云端」整份覆盖远端（Contents API 无合并语义，
  所以刷新与回写都会二次确认）。固定标签 `已完成` 用来标记已处理
- **对比远端**：回写前先看清楚差在哪——远端新增 / 远端已删 / 内容被远端改过 / 标签冲突 /
  远端改了标签，五类分开列；「智能合并」= 内容取远端 + 本地改过的标签保留（仍是未回写状态）
- 详情里可直接：复制链接 / 复制文本 / 标记完成；正文可选中复制
- 平台：Gitee（`gitee.com/api/v5`）/ GitHub（`api.github.com`）都支持；`apiBase` 可指向自建实例
- 令牌：只存本机数据目录，**不进 git、不上传**
- 首次使用：`<数据目录>/clippings.json` 存在时会自动灌入设置（装好即用）
- 远端还没有文件时不会报错，而是提示「先在 ClippingsAPP 里同步一次」
- 图片：云端只存文件名，二进制不在仓库里，所以详情里只标注、不渲染

### 配置（与书签备份共用）

**设置 → 云端仓库**，一份配置两个模块共用（平台 / 用户名 / 仓库 / 分支 / 令牌 +
书签备份路径 + 剪藏文件路径）。也可直接写 `<数据目录>/config.json`：

```json
{ "shell": { "remote": {
  "platform": "gitee", "owner": "milay", "repo": "clippings-storage",
  "branch": "master", "token": "<personal access token>",
  "bookmarksPath": "consolekit/bookmarks.json",
  "clippingsPath": "clippings/backup.json", "apiBase": ""
} } }
```

`<数据目录>`：Windows 是 `%APPDATA%/com.risomi.consolekit`，macOS 是
`~/Library/Application Support/com.risomi.consolekit`。

## 下载与安装

发版页面：<https://github.com/stonemii/ConsoleKit/releases>（Windows 与 macOS 由同一条 workflow 并行构建）

| 平台 | 产物 | 说明 |
|---|---|---|
| Windows | `*_x64-setup.exe` | NSIS 安装器，装到用户目录 |
| Windows | `*_x64_en-US.msi` | MSI（企业分发 / 静默安装） |
| Windows | `*_x64-portable.zip` | 便携版，解压即用，数据在旁边的 `data/` |
| macOS | `*_universal.dmg` | 通用二进制（Intel + Apple Silicon），拖到 Applications |

### Windows 便携版

```
ConsoleKit.exe          # 放任意目录，双击即用
└─ data/                # 首次运行自动生成（索引 / 设置 / 备份 / 回收站都在这里）
```

整个文件夹拷到别处 = 完整迁移。

### macOS

未签名发行（没有 Apple 开发者证书），首次打开会被 Gatekeeper 拦。任选一种：

1. 在「应用程序」里**右键** ConsoleKit → 打开 → 再点「打开」；
2. 终端执行 `xattr -dr com.apple.quarantine /Applications/ConsoleKit.app`。

数据位置与 Windows 不同——**不在 .app 里**，在 `~/Library/Application Support/com.risomi.consolekit/`。
原因：往已签名的 bundle 里写文件会让签名失效（codesign 报 `a sealed resource is missing`），
Gatekeeper 会把「未验证开发者」升级成「已损坏」；而且覆盖升级时旧数据会被一起丢掉。

应用图标在 macOS 上走 `Contents/Resources/*.icns → sips → PNG`（Windows 走 PE 资源）。
拖进来的普通文件（`.html` / `.pdf` / `.md`…）显示**系统默认打开它的程序**的图标：
macOS 用 LaunchServices（`LSCopyDefaultApplicationURLForURL`），Windows 用 `AssocQueryStringW`，
拿到应用后再走上面同一套取图；图标右下角带扩展名角标，用来区分同一程序打开的多种文件类型。
构建：`pnpm --filter @ck/desktop tauri build`（macOS 加 `--target universal-apple-darwin --bundles app`）。
