/**
 * 截图模块内联 SVG 图标（静态可信字符串，仅用于 v-html 渲染到按钮里）。
 * 工具栏用图标代替文字，按钮语义靠 title / aria-label 保留。
 */
const PATHS: Record<string, string> = {
  // 标注工具
  select: '<path d="M5 3l13.5 7.2-5.7 1.7-2.2 5.6z"/>',
  crop: '<path d="M6 2v14a2 2 0 0 0 2 2h14"/><path d="M2 6h14a2 2 0 0 1 2 2v14"/>',
  text: '<path d="M5 5h14M12 5v14M9 19h6"/>',
  number: '<circle cx="12" cy="12" r="9"/><path d="M10.2 9.5 12.4 8v8"/>',
  arrow: '<path d="M5 19 19 5M11 5h8v8"/>',
  rect: '<rect x="4" y="6" width="16" height="12" rx="1"/>',
  mosaic:
    '<path d="M4 4h5v5H4zM10 4h10v5h-5v5h-5zM4 10h5v10H4zM10 15h5v5h-5zM16 10h4v4h-4zM16 16h4v4h-4z"/>',
  brush: '<path d="M14.5 4.5l5 5L9 20H4v-5z"/><path d="M12.5 6.5l5 5"/>',
  // 动作
  undo: '<path d="M9 14 4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>',
  redo: '<path d="M15 14l5-5-5-5"/><path d="M20 9H10a6 6 0 0 0 0 12h3"/>',
  numberStart: '<path d="M10 6h10M10 12h10M10 18h10"/><path d="M4 6h1M4 12h1M4 18h1"/>',
  copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>',
  pin: '<path d="M12 17v4"/><path d="M7 3h10l-1.4 7 2.4 3v2H6v-2l2.4-3z"/>',
  check: '<path d="M5 12.5l4.5 4.5L19 7"/>',
  x: '<path d="M6 6l12 12M18 6 6 18"/>',
  window: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18"/>',
  sparkle:
    '<path d="M11 3l1.7 5 5 1.7-5 1.7L11 16.4l-1.7-5-5-1.7 5-1.7z"/><path d="M18.5 14.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z"/>',
  maximize: '<path d="M8 3H3v5M16 3h5v5M21 16v5h-5M3 16v5h5"/>',
  trash: '<path d="M4 7h16M9 7V4h6v3M7 7l1 13h8l1-13M10 11v6M14 11v6"/>',
  eraser: '<path d="M4 20h16"/><path d="M7 15l9-9 3 3-9 9H7z"/>',
  zoomOut: '<circle cx="11" cy="11" r="7"/><path d="M8 11h6M20 20l-3.5-3.5"/>',
  zoomIn: '<circle cx="11" cy="11" r="7"/><path d="M8 11h6M11 8v6M20 20l-3.5-3.5"/>',
  fit: '<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>',
  download: '<path d="M12 3v12M7 10l5 5 5-5M4 20h16"/>',
  saveAs:
    '<path d="M4 7a2 2 0 0 1 2-2h8l4 4v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2z"/><path d="M9 13h6M12 10v6"/>',
  save: '<path d="M5 3h11l3 3v15H5z"/><path d="M8 3v6h7V3M8 21v-7h8v7"/>',
  stroke: '<path d="M4 12h16"/><path d="M4 8h16M4 16h16" opacity=".35"/>',
  fontSize: '<path d="M4 19 9 5l5 14M6 14h6"/><path d="M15 19l3-8 3 8M16 16.5h4"/>',
}

export function shotIcon(name: string, size = 18): string {
  const body = PATHS[name] ?? ''
  return `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${body}</svg>`
}
