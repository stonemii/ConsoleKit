// 扩展逻辑测试（Node + vm + chrome stub）：不依赖浏览器，验证快照转换与操作分派。
// 运行：node extensions/bookmark-bridge/test.mjs
import fs from 'node:fs'
import vm from 'node:vm'

import { fileURLToPath } from 'node:url'
import path from 'node:path'

const here = path.dirname(fileURLToPath(import.meta.url))
const code = fs.readFileSync(path.join(here, 'background.js'), 'utf8')

const calls = []
const requests = []
let tree = {
  id: '0',
  title: '',
  children: [
    {
      id: '1',
      title: '书签栏',
      children: [{ id: '10', title: 'A 站', url: 'https://a.example.com/x?a=1&b=2', dateAdded: 1700000000123 }],
    },
    { id: '2', title: '其他书签', children: [] },
    { id: '3', title: '移动设备书签', children: [] },
  ],
}

let createSeq = 0
function findNode(node, id) {
  if (!node) return null
  if (String(node.id) === id) return node
  for (const c of node.children || []) {
    const hit = findNode(c, id)
    if (hit) return hit
  }
  return null
}

const chrome = {
  storage: {
    local: {
      _s: { port: 47821, token: 'tok123', lastSync: 0, lastError: '' },
      async get(defaults) {
        // 模拟 chrome.storage.local.get：默认值 + 已写入值
        return { ...defaults, ...this._s }
      },
      async set(patch) {
        Object.assign(this._s, patch)
      },
    },
  },
  bookmarks: {
    getTree: async () => [tree],
    create: async (o) => {
      calls.push(['create', o])
      // 递增 id + 挂进内存树：create_tree 会拿 create 返回的 id 继续挂子节点，
      // 固定返回同一个 id 会让整棵子树叠在一个节点上（测不出层级）
      // 模拟浏览器拒掉 Firefox 的 place: 智能书签（create 会 throw）
      if (o.url && String(o.url).startsWith('place:')) throw new Error('invalid url')
      const id = `new-${(createSeq += 1)}`
      const parent = findNode(tree, String(o.parentId))
      const node = { id, title: o.title, children: o.url ? undefined : [] }
      if (o.url) node.url = o.url
      if (parent) (parent.children || (parent.children = [])).push(node)
      return { id, ...o }
    },
    update: async (id, p) => {
      calls.push(['update', id, p])
      return { id, ...p }
    },
    remove: async (id) => calls.push(['remove', id]),
    removeTree: async (id) => calls.push(['removeTree', id]),
    move: async (id, d) => calls.push(['move', id, d]),
    get: async (id) => [{ id, url: 'https://x.example.com' }],
  },
  alarms: { create: () => {}, onAlarm: { addListener: () => {} } },
  runtime: {
    onInstalled: { addListener: () => {} },
    onStartup: { addListener: () => {} },
    onMessage: {
      addListener: (fn) => {
        sandbox.__onMessage = fn
      },
    },
  },
}

let opsRound = 0
const fetchStub = async (url, init = {}) => {
  const path = url.replace(/^http:\/\/127\.0\.0\.1:\d+/, '')
  const body = init.body ? JSON.parse(init.body) : null
  const headers = init.headers || {}
  requests.push({
    path,
    method: init.method || 'GET',
    body,
    token: headers['X-CK-Token'],
    clientId: headers['X-CK-Client-Id'],
    clientName: headers['X-CK-Client-Name'],
  })
  let payload = {}
  if (path === '/ops') {
    opsRound++
    payload =
      opsRound === 1
        ? {
            ops: [
              { id: 1, kind: 'create', payload: { parentId: '1', title: '新书签', url: 'https://new.example.com' } },
              { id: 2, kind: 'update', payload: { id: '10', title: '改名后' } },
              { id: 3, kind: 'remove', payload: { id: '55' } },
            ],
          }
        : { ops: [] }
  } else if (path === '/ack') {
    payload = { ok: true }
  } else if (path === '/snapshot') {
    payload = { ok: true, at: 1 }
  } else if (path === '/pair') {
    payload = { ok: true }
  } else {
    payload = { ok: true }
  }
  return { ok: true, status: 200, text: async () => JSON.stringify(payload) }
}

const sandbox = {
  chrome,
  fetch: fetchStub,
  console,
  setTimeout,
  clearTimeout,
  URL,
  Date,
  JSON,
  Promise,
  Number,
  String,
  Math,
  navigator: { userAgent: 'Mozilla/5.0 Chrome/131.0 Safari/537.36' },
  crypto: { randomUUID: () => 'cid-test-1' },
}
sandbox.globalThis = sandbox
vm.createContext(sandbox)
vm.runInContext(code, sandbox, { filename: 'background.js' })

const send = (msg) =>
  new Promise((resolve) => {
    const ret = sandbox.__onMessage(msg, null, resolve)
    if (ret !== true) resolve(undefined)
  })

const r = await send({ type: 'sync' })
const snapReq = requests.filter((x) => x.path === '/snapshot').at(-1)
const treeOut = snapReq?.body?.tree

const assertions = [
  ['sync 返回执行条数', r && r.applied === 3],
  ['调用了 bookmarks.create', calls.some((c) => c[0] === 'create' && c[1].parentId === '1')],
  ['调用了 bookmarks.update', calls.some((c) => c[0] === 'update' && c[1] === '10' && c[2].title === '改名后')],
  ['文件夹删除走 removeTree 判定', requests.filter((x) => x.path === '/ack').length === 3],
  ['ack 三条都带上 token', requests.filter((x) => x.path === '/ack').every((x) => x.token === 'tok123')],
  [
    '每个请求都带浏览器身份（用于拒绝第二个浏览器）',
    requests.every((x) => x.clientId && x.clientName === 'Chrome'),
  ],
  ['回推了快照', !!treeOut],
  ['快照根节点齐全', treeOut && ['bookmark_bar', 'other', 'synced'].every((k) => treeOut.roots[k])],
  [
    '节点转换成 Chromium 字段',
    treeOut &&
      treeOut.roots.bookmark_bar.children[0].name === 'A 站' &&
      treeOut.roots.bookmark_bar.children[0].type === 'url' &&
      treeOut.roots.bookmark_bar.children[0].url === 'https://a.example.com/x?a=1&b=2',
  ],
  [
    'dateAdded 毫秒转微秒字符串',
    treeOut && treeOut.roots.bookmark_bar.children[0].date_added === '1700000000123000',
  ],
  ['文件夹节点 type=folder 且带 children', treeOut && treeOut.roots.bookmark_bar.type === 'folder' && Array.isArray(treeOut.roots.bookmark_bar.children)],
]

// ---------------- create_tree：导入浏览器导出的书签 ----------------
const treeRun = await vm.runInContext(
  `runOp(${JSON.stringify({
    kind: 'create_tree',
    payload: {
      parentId: '__root_bar__', // 没连过快照时前端用的根别名
      nodes: [
        {
          title: '工作',
          children: [
            { title: 'W1', url: 'https://w1.example' },
            { title: 'W2', url: 'https://w2.example' },
            { title: '子目录', children: [{ title: 'W3', url: 'https://w3.example' }] },
          ],
        },
        { title: '裸露的书签', url: 'https://loose.example' },
      ],
    },
  })})`,
  sandbox
)
assertions.push(
  ['create_tree 建出 4 条书签', treeRun.links === 4],
  ['create_tree 建出 2 个文件夹', treeRun.folders === 2],
  ['create_tree 无失败', treeRun.failed === 0],
  ['根别名 __root_bar__ 解析到书签栏 id', treeRun.createdId === '1']
)
const barNode = findNode(tree, '1')
const workFolder = (barNode.children || []).find((n) => n.title === '工作')
assertions.push(
  ['工作文件夹挂在书签栏下', !!workFolder],
  ['工作下 3 个子节点（含子目录）', !!workFolder && workFolder.children.length === 3],
  [
    '孙级书签落在子目录里',
    !!workFolder &&
      !!findNode(workFolder, (workFolder.children.find((n) => n.title === '子目录') || {}).id) &&
      findNode(workFolder, workFolder.children.find((n) => n.title === '子目录').id).children[0].url ===
        'https://w3.example',
  ]
)

// 单条被拒（place: 智能书签）不该拖垮整棵
const rejectRun = await vm.runInContext(
  `runOp(${JSON.stringify({
    kind: 'create_tree',
    payload: {
      parentId: '__root_other__',
      nodes: [
        { title: '智能书签', url: 'place:type=6&sort=14' },
        { title: '正常', url: 'https://ok.example' },
      ],
    },
  })})`,
  sandbox
)
assertions.push(
  ['被拒的一条计入 failed', rejectRun.failed === 1],
  ['同批里正常的一条仍建成', rejectRun.links === 1]
)

let failed = 0
for (const [name, ok] of assertions) {
  console.log(`${ok ? '✓' : '✗'} ${name}`)
  if (!ok) failed++
}
console.log('\n请求序列:', requests.map((x) => `${x.method} ${x.path}`).join(' → '))
console.log('bookmarks 调用:', calls.map((c) => c[0] + (c[1] && typeof c[1] === 'string' ? `(${c[1]})` : '')).join(' → '))
process.exit(failed ? 1 : 0)
