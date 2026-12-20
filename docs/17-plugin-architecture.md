# 17 · plugin 目录即加载：调研与改造方案

> 目标形态：插件放进 `plugin/` 目录即被发现、被加载、出现在首页与路由中，不改壳代码。
> 调研日期：2026-12-20。

## 1. 先把「插件化效果」拆成四个可验收动作

| 动作 | 含义 | 当前状态 |
|---|---|---|
| 发现 | 扫描目录 + 读 manifest，得到域清单 | ✗ 靠 `Cargo.toml` / `registry.ts` 硬编码 |
| 装配 | 后端注册 `DomainModule`、前端注册 `DomainModule`（路由/首页卡/面板/统计） | ✗ 编译期 `#[cfg(feature)]` + 静态 `import` |
| 运行 | `domain_call` 路由到模块；前端拿到组件与 store | ✓ 契约已就绪，只差动态发现 |
| 隔离/授权 | 表前缀、配置键空间、系统能力按清单授权 | 部分 ✓（R5/R6 已有），系统能力 ✗（写死在壳） |

**关键优势**：全仓库 147 个前端调用已收敛到 `domain_call(domain, command, args)` 一个 Tauri 命令，且 `capabilities/default.json` 只列窗口能力、不含业务命令。因此运行期新增后端模块**不需要新增 Tauri 命令，也不需要改 capability ACL**——现有 `domain_call` 天然就是插件网关。这是本次改造成本能压下来的根本原因。

## 2. 调研结论（含证据）

1. **Tauri 2 没有运行期插件机制**。官方 `tauri-plugin-*` 是编译期 `.plugin(...)` 的 Rust crate；capability 由 `tauri_build` 在构建期生成 ACL manifest，运行时 `RuntimeAuthority::resolve_access` 按它逐命令校验。社区关于「运行时配置 Context」的 PR（tauri-apps/tauri#13553）仍在讨论拆分 build-time / runtime config，尚未给出动态插件加载能力。
2. **原生动态库（dylib/DLL）是四条路里最贵的**。Rust ABI 不稳定，`dyn DomainModule` 不能直接跨 `.so/.dylib`；`abi_stable 0.11.3` 发布于 2023-10、近三年无新版本，但仍被 `eov-plugin-api`（2026-09 仍在发版）等项目用于生产，说明技术可行但生态偏冷。macOS 侧并非「绝对禁止」：Hardened Runtime 默认启用 Library Validation，要求 Apple 签名或同 Team ID；`com.apple.security.cs.disable-library-validation` entitlement 才能加载第三方库，且库本身至少要 ad-hoc 签名并以 macOS 10.9+ SDK 构建。对 ad-hoc 签名的发行包（本项目当前 CI 就是 `codesign --sign -`），这等于必须主动放宽安全例外。
3. **WASM 组件模型是当前事实标准**。Zed 的 `extension.toml` + `wasm32-wasip2` + WIT 版本化契约（`since_vX.Y.Z`）、ZeroClaw 的 ADR-009（从 Extism 迁到 WIT + 直连 wasmtime）、Cognia ADR-0013 均采用此路线。WASM 模块是数据而非动态库，加载不触发 dyld 库验证；能力由宿主显式导入（零信任），可用 StoreLimits / Fuel / epoch_interruption 防死循环。代价：`wasm32-wasip2` 为 32 位地址空间，`rusqlite` / `xcap` 无法在 guest 内直接用，必须经 Host 函数；壳需引入 wasmtime，体积上升。
4. **已有可直接借鉴的 Tauri 运行期插件运行时**：`tauri-cordis`（从 Fuyu 抽出，生产运行 22 个内置功能 + 12 个官方插件）。做法是 Rust 监管一个无头 Node 宿主，stdio JSON-RPC 通信，窗口侧经 127.0.0.1 WebSocket 挂 React slot，manifest 即 `package.json`，配套 Ed25519 签名、市场索引与吊销列表。明确代价：随包带 Node（~25MB 空闲）、插件无沙箱（靠安装前签名与审核）、UI 绑定 React、0.x 阶段接口不稳定。
5. **前端运行期加载已非常成熟**：manifest（`index.json`）+ 原生 `import()` 加载 ESM 包 + importmap 共享 Vue/Pinia/`@ck/ui` 单例；Tauri 侧用 `assetProtocol.scope` 指向 `$APPDATA/plugins/**/*`（或 `tauri-plugin-localhost`）把插件目录暴露给 WebView，CSP 配套放行。Zed 的「声明式轨道 + 过程式轨道」分离尤其值得借鉴：能用 manifest 声明的（路由、卡片、命令、表前缀）就不写插件代码。

## 3. 四条改造路径横评

| 路径 | 机制 | 真实「放目录即加载」 | 改动量 | 主要风险 | 适用 |
|---|---|---|---|---|---|
| **P1 构建期发现** | `plugin/*/manifest.json` → 代码生成补齐 `DomainId` / `build_registry` / `registry.ts` / `TABLE_PREFIXES` | 放目录后跑一次构建即生效，不改壳源码 | 1–2 天 | 无 ABI/签名/安全风险 | **基线，必做** |
| **P2 前端运行期加载** | 壳扫描 `data/plugins/*/web/index.js`，`import()` + 动态路由/首页卡 | 前端 UI 即放即加载（重启应用，不重编主程序） | 3–5 天 | importmap 共享依赖、CSP/assetProtocol 配置 | **推荐叠加** |
| **P3 后端运行期（Node/sidecar）** | 借鉴 tauri-cordis：Rust 起无头宿主 + JSON-RPC，经现有 `domain_call` 网关分发 | 前后端均可运行期装卸 | 1–2 周 | 带 Node、无沙箱、窗口 UI 框架绑定 | 纯 IO/业务类域 |
| **P4 后端运行期（WASM）** | wasmtime + WASI p2 + WIT，Host 函数提供 DB/HTTP/窗口能力，Ed25519 清单签名 | 前后端均可运行期装卸，强沙箱跨平台 | 3–6 周 | 32 位限制、外围能力全要 Host 导入、体积 | 第三方/不可信插件 |
| ~~原生 dylib~~ | `abi_stable` / C ABI + `dlopen` | 理论可行 | 2–4 周 | macOS entitlement、ABI 演进、panics 跨边界 | **不推荐** |

**推荐组合：P1 → P2 → P3（或 P4，视是否需要沙箱）。** P1 把所有静态锚点收敛成一次目录扫描，是后面所有路径的地基；P2 以极低成本兑现「前端即放即加载」；P3/P4 才是后端逻辑真正脱离壳二进制。

## 4. ConsoleKit 目标架构：双轨 + 能力宿主

```
plugin/<domain>/
  manifest.json        # id / title / tablePrefix / hostCapabilities / routes / shortcuts / deepLinks
  crates/...           # 可选：构建期发现（P1）或编译为 wasm32-wasip2（P4）
  web/                 # 可选：预构建 ESM 包，运行期 import()（P2）
```

**分域落位建议**（按当前实测耦合）：

| 域 | P1 构建期 | P2 前端运行期 | P3/P4 后端运行期 | 说明 |
|---|---|---|---|---|
| `command` | ✓ | ✓ | ✓ | 零壳依赖，最适合做第一个样板 |
| `app` / `skill` / `bookmark` | ✓ | ✓ | ✓（P3） | 仅需文件选择/保存等通用 Host 能力 |
| `clippings` | ✓ | ✓ | △ | 依赖 `ck-kernel::remote` 与 `shell.remote`，需把 RemoteRepo 提升为 Host 服务 |
| `mods` | ✓ | △ | △ | `nxm://` 深链队列在壳里，需先抽象 `HostDeepLink` |
| `screenshot` | ✓ | ✗ | ✗（除非先重构） | `xcap`/`objc2`/覆盖层/钉图/全局热键/高 DPI 必须在 Rust 壳内；先抽 `HostOverlay`、`HostPin`、`HostShortcut` |

**核心前置抽象（无论选哪条路径都绕不开）**：
- `HostCapability` trait：文件选择/保存、`openUrl`、`reveal`、钉图、覆盖层、深链、全局热键、Http/RemoteRepo。壳按 manifest 声明的 `hostCapabilities` 白名单注入，`ModuleRegistry` 不再直连 `main.rs` 的全局状态。
- 截图域先在壳内抽成 `HostOverlay` / `HostPin` 两个通用能力（对应现有 `main.rs:339–599` 约 260 行 + 4 个全局 State + `on_window_event` 的 `pin_`/`shot_overlay_` 分支 + macOS `objc2` + Windows DPI 分支 + `App.vue::isOverlay`）。

## 5. 按阶段实施与验收

| 阶段 | 具体改动 | 验收标准 |
|---|---|---|
| **P0 去枚举化** | `DomainId` 枚举 → `String` 新类型；`main.rs` 的 `domain_call`/`domain_stats` match 删除；`KernelDb::TABLE_PREFIXES` 改动态前缀注册；`DomainId` TS 联合类型放宽 | `cargo test --workspace` + `pnpm typecheck` + `check-commands.mjs` 全通过 |
| **P1 构建期扫描** | 新增 `scripts/gen-plugins.mjs` 扫描 `plugin/*/manifest.json`，生成 `registry.ts`、`build_registry.rs`、`capabilities`、命令清单；把 `command` 域迁到 `plugin/command/` | 删除 `command` 在 `registry.ts`/`Cargo.toml`/`main.rs` 的全部硬编码后，仅靠 plugin 目录跑通全链路出包 |
| **P2 前端运行期** | 开启 `assetProtocol.scope: ["$APPDATA/plugins/**/*"]`；壳启动读取 `manifest.json` 数组，动态 `import()` ESM 包并注册路由/首页卡/面板；importmap 共享 `vue`/`pinia`/`@ck/kernel`/`@ck/ui` | 向 `data/plugins/demo/web/` 拷贝一个预构建 Vue 插件包，重启应用即出现新域，无需重编壳 |
| **P3 后端运行期** | 二选一：① Node sidecar + JSON-RPC，复用 `domain_call` 网关；② wasmtime 组件 + WIT + Host 函数 + Ed25519 清单签名 | 插件目录新增一个 `plugin/demo/` 即可通过 `domain_call('demo', ...)` 完成 CRUD，且不影响其余 7 域 |
| **P4 截图能力外置** | `HostOverlay`/`HostPin`/`HostShortcut` 能力化，评估截图域能否整体迁入 plugin 目录 | 截图冻结帧/选区/标注/Esc 等既有行为零回归（CI + 真机验证） |

## 6. 明确不建议的做法

- **直接 `dlopen` 编译进壳的 `ck-mod-*` crate**：Rust ABI 随版本变，`dyn DomainModule` 跨库是 UB；需整套 `abi_stable` 改写所有类型与回调，收益与风险不成比例。
- **为了插件化一次性重写全部 7 个域**：先拿 `command`（零壳依赖）跑通 P0→P1 的「丢目录即装配」闭环，再决定是否上 P2/P3。
- **把 `screenshot` 的覆盖层/钉图整体下放给运行期插件**：涉及 macOS 窗口级别、`Focused` 重聚焦、Windows 物理 DPI 对齐与 capability 窗口白名单，必须由壳持有一套稳定 Host 能力，插件只消费。

## 7. 权威参考

- Tauri v2 Capabilities（编译期 ACL 与 `AppManifest::commands`）：https://v2.tauri.app/security/capabilities/
- Tauri Asset Protocol（运行期加载外部插件资源）：https://v2.tauri.app/security/asset-protocol/
- Tauri PR #13553 · support patch context at runtime：https://github.com/tauri-apps/tauri/pull/13553
- Apple · Disable Library Validation Entitlement：https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.disable-library-validation
- abi_stable 文档：https://docs.rs/abi_stable/ ；生产案例 eov-plugin-api：https://lib.rs/crates/eov-plugin-api
- tauri-cordis（Tauri 运行期插件运行时，Node host + 签名市场）：https://github.com/TixXin/tauri-cordis
- Zed · Developing Extensions（`extension.toml` + `wasm32-wasip2`）：https://zed.dev/docs/extensions/developing-extensions
- Zed WASM 宿主与版本化 WIT API：https://opendeep.wiki/zed-industries/zed/extension-system.wasm-host-wit-api
- ZeroClaw ADR-009（WIT + wasmtime 替换 Extism）：https://docs.zeroclaw.com/stable/zh-CN/architecture/decisions/ADR-009-wit-wasmtime-plugin-execution.html
- Cognia ADR-0013（WASM 组件模型插件 + Ed25519）：https://docs.cognia.cn/zh/docs/adr/0013-wasm-plugins
- 最小端到端 WASM 组件插件示例：https://github.com/wilbyang/rs-wasmtime-it/blob/main/README.zh-CN.md
- Vue 3 外部 ESM 模块运行期加载器：https://pkgstats.com/pkg:@stratton-cologne/remote-modules
- Vite importmap（共享依赖单例）：https://github.com/adamdehaven/vite-import-maps
