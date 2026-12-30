/**
 * 零依赖 Markdown → HTML 渲染器（安全优先）。
 *
 * 不引入第三方库的原因：① 保持模块零运行时依赖、离线可用；② 原始 HTML 先整体转义，
 * 只放行白名单协议（http/https/mailto/相对路径/锚点），从根上避免 XSS；
 * ③ 输出带 .md-* 类名，样式跟随当前模块主题。
 *
 * 支持：ATX 标题、围栏代码、引用、有序/无序列表（含嵌套与任务列表）、
 * GFM 表格、分割线、粗体/斜体/删除线/行内代码/链接/图片、换行。
 */

function esc(s: string): string {
  return s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
}

/** 传入的字符串已经过 esc，这里只校验协议白名单 */
function safeHref(u: string): string | null {
  const t = u.trim()
  if (!t) return null
  if (/^(https?:|mailto:|\/|#|\.\/|\.\.\/)/i.test(t)) return t
  if (/^[a-zA-Z0-9._-]+(\/|$)/.test(t) && !t.includes(':')) return t
  return null
}

function inline(text: string): string {
  const codes: string[] = []
  // 先抽出行内代码，避免代码里的 * / _ 被当成强调
  let s = text.replace(/`([^`]+)`/g, (_m, c: string) => {
    codes.push(`<code>${esc(c)}</code>`)
    return `\u0000C${codes.length - 1}\u0000`
  })
  s = esc(s)
  s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)(?:\s+&quot;[^&]*&quot;)?\)/g, (_m, alt: string, url: string) => {
    const u = safeHref(url)
    return u ? `<img src="${u}" alt="${alt}" loading="lazy" />` : alt
  })
  s = s.replace(/\[([^\]]+)\]\(([^)\s]+)(?:\s+&quot;[^&]*&quot;)?\)/g, (_m, label: string, url: string) => {
    const u = safeHref(url)
    return u ? `<a href="${u}" target="_blank" rel="noopener noreferrer">${label}</a>` : label
  })
  s = s.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
  s = s.replace(/__([^_]+)__/g, '<strong>$1</strong>')
  s = s.replace(/(^|[^*])\*([^*]+)\*/g, '$1<em>$2</em>')
  s = s.replace(/(^|[^_])_([^_]+)_/g, '$1<em>$2</em>')
  s = s.replace(/~~([^~]+)~~/g, '<del>$1</del>')
  return s.replace(/\u0000C(\d+)\u0000/g, (_m, i: string) => codes[Number(i)] ?? '')
}

const LIST_RE = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/
const FENCE_RE = /^\s*(`{3,}|~{3,})\s*([^\s`]*)/
const HEADING_RE = /^(#{1,6})\s+(.*)$/
const HR_RE = /^\s*([-*_])\s*(?:\1\s*){2,}$/
const QUOTE_RE = /^\s*>/

function isBlockStart(line: string): boolean {
  return (
    !line.trim() ||
    LIST_RE.test(line) ||
    FENCE_RE.test(line) ||
    HEADING_RE.test(line) ||
    HR_RE.test(line) ||
    QUOTE_RE.test(line)
  )
}

function splitRow(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, '')
    .replace(/\|$/, '')
    .split('|')
    .map((c) => c.trim())
}

interface ListItem {
  text: string
  children: string
  task?: string
}

function parseList(lines: string[], start: number): { html: string; next: number } {
  const first = LIST_RE.exec(lines[start])
  if (!first) return { html: '', next: start }
  const ordered = /\d/.test(first[2])
  const baseIndent = first[1].length
  const items: ListItem[] = []
  let i = start
  while (i < lines.length) {
    const m = LIST_RE.exec(lines[i])
    if (!m) break
    const indent = m[1].length
    if (indent < baseIndent) break
    if (indent > baseIndent) {
      const sub = parseList(lines, i)
      if (items.length) items[items.length - 1].children += sub.html
      i = sub.next
      continue
    }
    if (/\d/.test(m[2]) !== ordered) break
    let text = m[3]
    let task: string | undefined
    const tm = /^\[([ xX])\]\s+(.*)$/.exec(text)
    if (tm) {
      task = tm[1].toLowerCase() === 'x' ? 'checked' : ''
      text = tm[2]
    }
    items.push({ text, children: '', task })
    i++
    while (
      i < lines.length &&
      lines[i].trim() &&
      /^\s{2,}/.test(lines[i]) &&
      !LIST_RE.test(lines[i])
    ) {
      items[items.length - 1].text += ' ' + lines[i].trim()
      i++
    }
  }
  const tag = ordered ? 'ol' : 'ul'
  const body = items
    .map((it) => {
      const box = it.task === undefined ? '' : `<input type="checkbox" disabled ${it.task} /> `
      return `<li>${box}${inline(it.text)}${it.children}</li>`
    })
    .join('')
  return { html: `<${tag}>${body}</${tag}>`, next: i }
}

export function renderMarkdown(src: string): string {
  const lines = src.replace(/\r\n?/g, '\n').split('\n')
  const out: string[] = []
  let i = 0
  while (i < lines.length) {
    const line = lines[i]
    if (!line.trim()) {
      i++
      continue
    }
    const fence = FENCE_RE.exec(line)
    if (fence) {
      const mark = fence[1][0]
      const len = fence[1].length
      const lang = fence[2] || ''
      const close = new RegExp(`^\\s*${mark === '`' ? '`' : '~'}{${len},}\\s*$`)
      const code: string[] = []
      i++
      while (i < lines.length && !close.test(lines[i])) {
        code.push(lines[i])
        i++
      }
      if (i < lines.length) i++
      out.push(
        `<pre class="md-code"><code${lang ? ` data-lang="${esc(lang)}"` : ''}>${esc(code.join('\n'))}</code></pre>`
      )
      continue
    }
    const h = HEADING_RE.exec(line)
    if (h) {
      const lv = h[1].length
      const text = h[2].replace(/\s+#+\s*$/, '')
      out.push(`<h${lv}>${inline(text)}</h${lv}>`)
      i++
      continue
    }
    if (HR_RE.test(line)) {
      out.push('<hr />')
      i++
      continue
    }
    // GFM 表格：表头行 + 分隔行（含 --- 与 : 对齐标记）
    if (
      line.includes('|') &&
      i + 1 < lines.length &&
      lines[i + 1].includes('-') &&
      /^\s*\|?[\s:|-]+\|[\s:|-]*$/.test(lines[i + 1])
    ) {
      const heads = splitRow(line)
      const aligns = splitRow(lines[i + 1]).map((c) =>
        /^:-+:$/.test(c) ? 'center' : /^-+:$/.test(c) ? 'right' : /^:-+$/.test(c) ? 'left' : ''
      )
      i += 2
      const rows: string[][] = []
      while (i < lines.length && lines[i].trim() && lines[i].includes('|')) {
        rows.push(splitRow(lines[i]))
        i++
      }
      const th = heads
        .map((c, idx) => `<th${aligns[idx] ? ` style="text-align:${aligns[idx]}"` : ''}>${inline(c)}</th>`)
        .join('')
      const tb = rows
        .map(
          (r) =>
            '<tr>' +
            heads
              .map((_, idx) => `<td${aligns[idx] ? ` style="text-align:${aligns[idx]}"` : ''}>${inline(r[idx] ?? '')}</td>`)
              .join('') +
            '</tr>'
        )
        .join('')
      out.push(`<table class="md-table"><thead><tr>${th}</tr></thead><tbody>${tb}</tbody></table>`)
      continue
    }
    if (QUOTE_RE.test(line)) {
      const buf: string[] = []
      while (i < lines.length && QUOTE_RE.test(lines[i])) {
        buf.push(lines[i].replace(QUOTE_RE, ''))
        i++
      }
      out.push(`<blockquote>${renderMarkdown(buf.join('\n'))}</blockquote>`)
      continue
    }
    if (LIST_RE.test(line)) {
      const list = parseList(lines, i)
      out.push(list.html)
      i = list.next
      continue
    }
    const para: string[] = []
    while (i < lines.length && lines[i].trim() && !isBlockStart(lines[i])) {
      para.push(lines[i])
      i++
    }
    if (para.length) out.push(`<p>${para.map(inline).join('<br />')}</p>`)
    else i++
  }
  return out.join('\n')
}

/** 列表摘要：去掉 Markdown 标记，供笔记列表显示 */
export function excerptOf(content: string, max = 90): string {
  const plain = content
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/[*_~`>#|]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
  return plain.length > max ? plain.slice(0, max) + '…' : plain
}
