# 19. 记事本模块（v0.4.14）

## 域接入

- 新增域 `notes`（`DomainId::Notes`），表前缀 `note_`（R5），后端 crate `ck-mod-notes`、前端包 `@ck/mod-notes`。
- 壳接入：`registry.ts` 注册 `notesModule`、`moduleThemes.ts` 增加暖陶色皮肤与记事本图标、`HubPage.vue` 卡片顺序、`apps/desktop/src-tauri` 依赖与 `notes` feature（默认开启，支持 `--no-default-features` 拔除）。
- 前端模块零运行时依赖（只依赖 `@ck/kernel` 与 `@ck/ui`），Markdown 渲染器自包含，离线可用。

## 数据模型

迁移 `notes` v1：

- `note_categories(id, name, parent_id, sort, created_at)`：`parent_id` 自引用，支持任意多级分类；后端 `check_parent` 防自引用/循环并限制 16 级。
- `note_items(id, title, content, category_id, sort, created_at, updated_at)`：正文以原始 Markdown 文本保存。

后端命令：`category_list`、`category_save`（新建/改名/换上级/排序）、`category_delete`、`note_list`、`note_get`、`note_create`、`note_update`、`note_delete`，并接入 `stats` 与 `palette`。

- 删除分类时收集整棵子树，**把子树内所有笔记移到最近的存活上级（或「未分类」）**，绝不连带删笔记。
- 分类列表返回 `count`（直属笔记数）与 `total`（含所有下级的笔记总数），侧栏选择父分类时自动包含全部下级笔记。

## 界面与三种视图

三栏布局：左「多级分类树」+ 中「笔记列表（搜索 / 摘要 / 时间）」+ 右「编辑器」。

- **源码模式**：纯 Markdown 源码编辑。
- **实时预览**：左右分栏，输入即时渲染。
- **阅读模式**：纯渲染视图，适合长文阅读。

编辑交互：标题与正文 500ms 自动保存、`Ctrl/Cmd+S` 立即保存、切换笔记/分类/删除前先落盘；分类下拉直接改所属分类；删除笔记与删除分类均带 `ConfirmDialog` 二次确认。

## Markdown 渲染器（`packages/mod-notes/src/markdown.ts`）

- 原始 HTML 先整体转义，链接/图片仅放行 `http(s):`、`mailto:`、相对路径与锚点，杜绝 XSS。
- 支持 ATX 标题、围栏代码、引用、有序/无序列表（含嵌套与任务清单）、GFM 表格、分割线、粗体/斜体/删除线/行内代码/链接/图片/换行。
- 输出带 `.md-*` 类名，配色跟随 `--ck-*` 令牌与当前模块强调色。
