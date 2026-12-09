/**
 * 前后端命令名一致性检查。
 *
 * 为什么需要：命令名是字符串，写错了**编译期查不出来**，只有用户点下那个按钮才会看到
 * `unknown command "xxx" for domain "yyy"`。历史上就发生过一次：
 * 后端注册 `backup_github`，前端调 `backup_remote`，直到用户点「云端备份」才暴露。
 *
 * 规则：
 * - 前端 `ipc('<domain>', '<cmd>')` 的 cmd 必须在后端该模块的 `wrap("<cmd>")` 里
 * - `stats` 由内核特判（`ModuleRegistry::call` 里直接走 `module.stats()`），白名单放行
 * - 后端多注册的命令不报错（可能给命令面板 / 其它模块用），只打印提示
 */
import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

// ⚠ 不能用 URL.pathname：Windows 上会得到 /D:/a/... ，再 join 就成了 D:\D:\a\...
const ROOT = fileURLToPath(new URL('..', import.meta.url))
const KERNEL_SPECIAL = new Set(['stats'])

/** 递归收集某后缀的文件 */
function walk(dir, exts, out = []) {
  if (!existsSync(dir)) return out
  for (const name of readdirSync(dir)) {
    if (name === 'node_modules' || name.startsWith('.')) continue
    const p = join(dir, name)
    const st = statSync(p)
    if (st.isDirectory()) walk(p, exts, out)
    else if (exts.some((e) => name.endsWith(e))) out.push(p)
  }
  return out
}

// 前端：ipc('domain', 'cmd') 与 ipc<T>('domain', 'cmd')
const frontend = new Map()
for (const file of [...walk(join(ROOT, 'packages'), ['.ts', '.vue'])]) {
  if (file.includes('/dist/')) continue
  const src = readFileSync(file, 'utf8')
  const re = /ipc\s*(?:<[^>]*>)?\s*\(\s*'([a-z]+)'\s*,\s*'([a-z_0-9]+)'/g
  let m
  while ((m = re.exec(src))) {
    const [, domain, cmd] = m
    if (!frontend.has(domain)) frontend.set(domain, new Map())
    frontend.get(domain).set(cmd, file.replace(ROOT, ''))
  }
}

// 后端：各 crate 的 wrap("cmd")
const backend = new Map()
for (const dir of readdirSync(join(ROOT, 'crates'))) {
  const lib = join(ROOT, 'crates', dir, 'src', 'lib.rs')
  let src
  try {
    src = readFileSync(lib, 'utf8')
  } catch {
    continue
  }
  const domain = dir.replace(/^ck-mod-/, '')
  const set = new Set()
  const re = /wrap\s*\(\s*"([a-z_0-9]+)"/g
  let m
  while ((m = re.exec(src))) set.add(m[1])
  if (set.size) backend.set(domain, set)
}

let bad = 0
const report = []
for (const [domain, cmds] of [...frontend].sort()) {
  const have = backend.get(domain)
  if (!have) {
    report.push(`  ✗ 域 ${domain} 在后端没有对应 crate（前端却在调用）`)
    bad++
    continue
  }
  for (const [cmd, where] of [...cmds].sort()) {
    if (have.has(cmd) || KERNEL_SPECIAL.has(cmd)) continue
    report.push(`  ✗ ${domain}__${cmd} 未注册（调用处 ${where}）`)
    bad++
  }
}

const notes = []
for (const [domain, cmds] of [...backend].sort()) {
  const used = frontend.get(domain) ?? new Map()
  const unused = [...cmds].filter((c) => !used.has(c)).sort()
  if (unused.length) notes.push(`  · ${domain}: ${unused.join(', ')}（后端注册但前端未直接调用）`)
}

if (bad) {
  console.error('命令名不一致：\n' + report.join('\n'))
  if (notes.length) console.error('\n另外：\n' + notes.join('\n'))
  process.exit(1)
}
console.log(`命令名一致：${frontend.size} 个域、${[...frontend.values()].reduce((n, m) => n + m.size, 0)} 个前端调用全部有对应注册`)
if (notes.length) console.log('提示：\n' + notes.join('\n'))
