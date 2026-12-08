# ConsoleKit 书签桥（MV3 扩展）

让 ConsoleKit 通过浏览器自己的书签扩展 API（`browser.bookmarks` / `chrome.bookmarks`）读写收藏夹，实现**真双向同步**。

## 为什么必须用扩展

Chromium 现在默认开启书签加密存储（`kEncryptBookmarks`，阶段 `write_both_read_prefer_encrypted`）：

- 书签同时写明文 `Bookmarks` 和加密副本，**加载时优先读加密副本**；
- 浏览器运行期间按内存状态整文件回写；
- 开了账号同步时，改动/删除会被云端版本覆盖。

所以外部程序直接改 `Bookmarks` 文件会被静默丢弃。只有扩展调书签 API，浏览器才会把改动当成"本地修改"正常保存并同步。

## 支持哪些浏览器

**同一份目录直接支持 Chrome / Edge / Brave / Firefox**：manifest 同时声明 `service_worker` 与 `scripts`
（Chrome 用前者、Firefox 用后者），代码里用 `browser ?? chrome` 取 Promise 风格 API。

| 浏览器 | 支持 | 说明 |
|---|---|---|
| Chrome | ✅ | 需 121+（更早版本会拒绝含 `background.scripts` 的 MV3） |
| Edge | ✅ | 微软文档确认 MV3 `bookmarks` API 受支持，加载同一份 |
| Brave / Vivaldi / Opera | ✅ | 同属 Chromium |
| Firefox | ✅ | 需 121+；用 `about:debugging` 临时加载（见下） |
| Safari | ❌ | 不提供 bookmarks 扩展 API |

### Firefox 的差异（已在代码里处理）

| 项 | Chrome | Firefox |
|---|---|---|
| 后台形态 | service worker | event page（`background.scripts`） |
| API 命名空间 | `chrome.*`（Promise） | `browser.*`（Promise）；`chrome.*` 是回调式 |
| 根文件夹 | 书签栏 / 其他 / 移动设备（3 个） | **书签菜单 / 书签工具栏 / 其他 / 移动设备（4 个）**，id 是 `menu________` 这类 |
| 节点类型 | 无 `type`，靠 `url` 判断 | 有 `type: bookmark / folder / separator`，分隔线要丢掉 |
| 本机访问权限 | 安装即授予 | MV3 里宿主权限**按可选处理**，用户可能拒绝 → 弹窗里点按钮时才补请求 |

**一次只连一个浏览器**：ConsoleKit 的桥是单实例单快照，两个扩展同时连会互相覆盖快照、抢操作队列。
第一个连上的浏览器会被绑定，其他浏览器会收到 `409`；要换浏览器先在 ConsoleKit 状态条点「断开」。

## 安装

### Chrome / Edge / Brave

1. 打开 `chrome://extensions`（Edge 是 `edge://extensions`），打开右上角「开发者模式」；
2. 点「加载已解压的扩展程序」，选本目录（`extensions/bookmark-bridge`）；
3. 在 ConsoleKit 的「书签」页顶部状态条复制 **端口** 与 **配对码**；
4. 点浏览器工具栏的扩展图标，粘贴端口与配对码，点「连接并同步」。

### Firefox

1. 打开 `about:debugging#/runtime/this-firefox`；
2. 点「临时载入附加组件」，选本目录里的 `manifest.json`；
3. 同样在扩展弹窗里填端口与配对码，点「连接并同步」；
4. 首次连接 Firefox 会问「访问 127.0.0.1」权限，允许即可。

⚠️ Firefox 的「临时载入」**重启浏览器后失效**，重启后需要重新载入一次。
想持久安装得给扩展签名（AMO 或自签名），本地自用一般没必要。

连接成功后状态条会变绿，并显示快照时间。

## 同步机制

| 方向 | 触发 | 说明 |
|---|---|---|
| 浏览器 → ConsoleKit | 每 1 分钟（`chrome.alarms`）+ 弹窗点「立即同步」 | 全树快照 `POST /snapshot` |
| ConsoleKit → 浏览器 | 操作入队（新建/改名/删除/移动/整棵导入） | 扩展拉 `GET /ops` 执行后逐个 `POST /ack`，执行完立刻回推快照 |

本地桥只监听 `127.0.0.1`，每个请求要带 `X-CK-Token` 配对码；配对码可在 ConsoleKit 里一键更换。

## 限制

- 扩展只在浏览器启动后工作，浏览器关闭时 ConsoleKit 只能看最后一次快照；
- **导入浏览器导出的 HTML / JSON**：ConsoleKit 把整棵树作为一条 `create_tree` 操作排队，
  扩展递归创建（保留文件夹层级）；单条被浏览器拒绝只计失败，不影响其余条目
- 没连扩展也能导入：目标用根别名 `__root_bar__` / `__root_other__`，扩展连上后自动解析成真实根文件夹
- 操作延迟最多 1 分钟（想立刻生效：点扩展图标 →「立即同步」）；
- 不处理移动设备书签的特殊标记，只搬运标题/网址/层级。
