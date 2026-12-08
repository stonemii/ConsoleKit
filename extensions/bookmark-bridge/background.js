/**
 * ConsoleKit 书签桥 —— service worker。
 *
 * 职责：
 * 1. 把浏览器书签全树推给 ConsoleKit（`POST /snapshot`）；
 * 2. 拉取 ConsoleKit 排的操作队列（`GET /ops`），用书签 API 执行，逐个 ack；
 * 3. 执行完立刻回推快照，保证 UI 看到的是浏览器真实状态。
 *
 * 为什么走扩展：Chromium 书签默认加密存储（kEncryptBookmarks），外部改文件会被忽略/覆盖；
 * 书签 API 的改动由浏览器自己打标记，云同步不会回滚。
 */

/**
 * 跨浏览器：Firefox 的 chrome.* 是回调式，browser.* 才是 Promise；
 * Chrome 没有 browser 全局。统一取 browser ?? chrome。
 */
const ext = globalThis.browser ?? globalThis.chrome

const DEFAULTS = { port: 47821, token: '', lastSync: 0, lastError: '' }

/**
 * 根文件夹 → 我们的键名。
 * Chrome：children 是 [书签栏, 其他书签, 移动设备书签]，id 为 "1"/"2"/"3"，按索引映射；
 * Firefox：children 是 [书签菜单, 书签工具栏, 其他书签, 移动设备书签]，id 为
 * menu________ / toolbar_____ / unfiled_____ / mobile______，按 id 前缀映射（多出「书签菜单」）。
 */
const CHROME_ROOT_KEYS = ['bookmark_bar', 'other', 'synced']

function rootKeyOf(node, index) {
  const id = String((node && node.id) || '')
  if (id.startsWith('toolbar')) return 'bookmark_bar'
  if (id.startsWith('menu')) return 'menu'
  if (id.startsWith('unfiled')) return 'other'
  if (id.startsWith('mobile')) return 'synced'
  return CHROME_ROOT_KEYS[index] || 'other'
}

async function cfg() {
  return ext.storage.local.get(DEFAULTS)
}

/**
 * 浏览器身份：ConsoleKit 一次只绑一个浏览器（两个扩展同时连会互相覆盖快照、抢操作队列）。
 * clientId 首次生成后存下来；名字只用于提示。
 */
async function clientInfo() {
  const c = await ext.storage.local.get({ clientId: '', clientName: '' })
  if (c.clientId) return c
  const ua = navigator.userAgent
  const name = /Firefox\//.test(ua)
    ? 'Firefox'
    : /Edg\//.test(ua)
      ? 'Edge'
      : /Brave/.test(ua)
        ? 'Brave'
        : /Vivaldi/.test(ua)
          ? 'Vivaldi'
          : /OPR\//.test(ua)
            ? 'Opera'
            : 'Chrome'
  const id = crypto.randomUUID ? crypto.randomUUID() : `c-${Date.now()}-${Math.random()}`
  await ext.storage.local.set({ clientId: id, clientName: name })
  return { clientId: id, clientName: name }
}

function baseUrl(c) {
  return `http://127.0.0.1:${c.port}`
}

async function api(path, init = {}) {
  const c = await cfg()
  if (!c.token) throw new Error('还没填配对码')
  const who = await clientInfo()
  const res = await fetch(baseUrl(c) + path, {
    ...init,
    headers: {
      'Content-Type': 'application/json',
      'X-CK-Token': c.token,
      'X-CK-Client-Id': who.clientId,
      'X-CK-Client-Name': who.clientName,
      ...(init.headers || {}),
    },
  })
  const text = await res.text()
  let body = null
  try {
    body = text ? JSON.parse(text) : null
  } catch {
    body = { raw: text }
  }
  if (!res.ok) throw new Error((body && body.error) || `${path} → HTTP ${res.status}`)
  return body
}

/**
 * BookmarkTreeNode → 内部结构（Rust 侧按 name/type/date_added 读）。
 * Firefox 会带 type: bookmark / folder / separator；分隔线直接丢掉。
 */
function toChromium(node) {
  if (node && node.type === 'separator') return null
  const isUrl = typeof node.url === 'string' && node.url.length > 0
  const out = { id: String(node.id), name: node.title || '', type: isUrl ? 'url' : 'folder' }
  if (node.url) out.url = node.url
  if (typeof node.dateAdded === 'number') out.date_added = String(Math.round(node.dateAdded * 1000))
  if (typeof node.dateGroupModified === 'number') {
    out.date_modified = String(Math.round(node.dateGroupModified * 1000))
  }
  if (Array.isArray(node.children)) {
    out.children = node.children.map(toChromium).filter(Boolean)
  }
  return out
}

async function pushSnapshot() {
  const [root] = await ext.bookmarks.getTree()
  const tree = { roots: {} }
  for (const [i, child] of (root.children || []).entries()) {
    const mapped = toChromium(child)
    if (mapped) tree.roots[rootKeyOf(child, i)] = mapped
  }
  await api('/snapshot', { method: 'POST', body: JSON.stringify({ tree }) })
}

/**
 * 根别名 → 浏览器真实根 id。
 *
 * 为什么需要：ConsoleKit 在「还没连过扩展」时也要允许导入浏览器导出的 HTML，
 * 那时它拿不到 bookmark_bar / other 的真实 id，就用 `__root_bar__` 占位。
 * 扩展执行时再把别名解析成当前浏览器的真实根文件夹。
 */
async function resolveParentId(parentId) {
  const p = String(parentId || '')
  if (p !== '__root_bar__' && p !== '__root_other__') return p
  const [root] = await ext.bookmarks.getTree()
  const kids = root.children || []
  const want = p === '__root_bar__' ? 'bookmark_bar' : 'other'
  for (const [i, child] of kids.entries()) {
    if (rootKeyOf(child, i) === want) return String(child.id)
  }
  const fallback = kids.find((c) => Array.isArray(c.children)) || kids[0]
  return fallback ? String(fallback.id) : p
}

/**
 * 递归建子树。单条失败不拖垮整棵——不同浏览器的 URL 校验宽严不一
 * （比如某些版本拒 `javascript:` 之外还拒 `data:`），失败计数回报即可。
 */
async function createSubtree(parentId, node, stats) {
  try {
    const created = await ext.bookmarks.create({
      parentId,
      title: node.title || '未命名',
      ...(node.url ? { url: node.url } : {}),
    })
    if (node.url) stats.links += 1
    else stats.folders += 1
    for (const child of node.children || []) {
      await createSubtree(String(created.id), child, stats)
    }
  } catch (e) {
    stats.failed += 1
    if (stats.errors.length < 5) {
      stats.errors.push(`${node.title || node.url || '(空)'}：${e.message || e}`)
    }
  }
}

/** 执行一条操作；返回 chrome 产生的节点（create 用得到，便于前端选中新建项） */
async function runOp(op) {
  const p = op.payload || {}
  switch (op.kind) {
    case 'create': {
      const created = await ext.bookmarks.create({
        parentId: String(p.parentId),
        title: p.title || '新建书签',
        ...(p.url ? { url: p.url } : {}),
      })
      return { createdId: String(created.id) }
    }
    case 'update': {
      const patch = {}
      if (typeof p.title === 'string') patch.title = p.title
      if (typeof p.url === 'string') patch.url = p.url
      const updated = await ext.bookmarks.update(String(p.id), patch)
      return { updatedId: String(updated.id) }
    }
    case 'remove': {
      const id = String(p.id)
      const [node] = await ext.bookmarks.get(id)
      if (node && node.url) await ext.bookmarks.remove(id)
      else await ext.bookmarks.removeTree(id)
      return {}
    }
    case 'move': {
      const dest = { parentId: String(p.parentId) }
      if (typeof p.index === 'number') dest.index = p.index
      await ext.bookmarks.move(String(p.id), dest)
      return {}
    }
    case 'create_tree': {
      // 导入 HTML / JSON 用：一次建整棵子树（含文件夹层级）
      const parentId = await resolveParentId(p.parentId)
      const stats = { folders: 0, links: 0, failed: 0, errors: [] }
      for (const node of p.nodes || []) {
        await createSubtree(parentId, node, stats)
      }
      return { createdId: parentId, ...stats }
    }
    default:
      throw new Error(`未知操作：${op.kind}`)
  }
}

let running = false

async function syncOnce() {
  if (running) return { skipped: true }
  running = true
  try {
    const { ops = [] } = (await api('/ops')) || {}
    let changed = false
    for (const op of ops) {
      let result = { id: op.id, ok: true }
      try {
        const extra = await runOp(op)
        result = { ...result, ...extra }
        changed = true
      } catch (e) {
        result = { id: op.id, ok: false, error: String((e && e.message) || e) }
      }
      await api('/ack', { method: 'POST', body: JSON.stringify(result) })
    }
    if (changed || ops.length === 0) {
      // 没有操作时也推一次：让 ConsoleKit 能判断「已连接 + 数据新鲜」
      await pushSnapshot()
    }
    await ext.storage.local.set({ lastSync: Date.now(), lastError: '' })
    return { applied: ops.length }
  } catch (e) {
    await ext.storage.local.set({ lastError: String((e && e.message) || e) })
    return { error: String((e && e.message) || e) }
  } finally {
    running = false
  }
}

ext.runtime.onInstalled.addListener(() => {
  ext.alarms.create('ck-tick', { periodInMinutes: 1 })
})

ext.runtime.onStartup.addListener(() => {
  ext.alarms.create('ck-tick', { periodInMinutes: 1 })
})

ext.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === 'ck-tick') void syncOnce()
})

ext.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.type === 'sync') {
    syncOnce().then(sendResponse)
    return true
  }
  if (msg && msg.type === 'pair') {
    ;(async () => {
      try {
        await api('/pair', { method: 'POST', body: '{}' })
        await pushSnapshot()
        await ext.storage.local.set({ lastError: '', lastSync: Date.now() })
        sendResponse({ ok: true })
      } catch (e) {
        const error = String((e && e.message) || e)
        await ext.storage.local.set({ lastError: error })
        sendResponse({ ok: false, error })
      }
    })()
    return true
  }
  return false
})
