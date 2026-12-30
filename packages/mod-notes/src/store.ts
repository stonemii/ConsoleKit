import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { ipc } from '@ck/kernel'

/** 「全部笔记」伪分类 id；空字符串 '' 表示「未分类」 */
export const ALL_CAT = '__all__'

export interface CategoryRow {
  id: string
  name: string
  parentId: string
  sort: number
  count: number
  total: number
}

export interface CategoryTreeNode extends CategoryRow {
  depth: number
  children: CategoryTreeNode[]
}

export interface NoteRow {
  id: string
  title: string
  content: string
  categoryId: string
  sort: number
  createdAt: number
  updatedAt: number
}

/** 源码模式 / 实时预览（左右分栏）/ 阅读模式（纯渲染） */
export type ViewMode = 'source' | 'split' | 'read'

export const useNotesStore = defineStore('notes', () => {
  const categories = ref<CategoryRow[]>([])
  const notes = ref<NoteRow[]>([])
  const loading = ref(false)
  const activeCategoryId = ref<string>(ALL_CAT)
  const activeNoteId = ref<string>('')
  const viewMode = ref<ViewMode>('split')
  const search = ref('')
  const collapsed = ref<Record<string, boolean>>({})

  /** 选中的分类及其所有下级分类 id（用于列表筛选） */
  const selectedCatTree = computed(() => {
    const sel = activeCategoryId.value
    if (sel === ALL_CAT || !sel) return null
    const ids = new Set<string>([sel])
    let changed = true
    while (changed) {
      changed = false
      for (const c of categories.value) {
        if (c.parentId && ids.has(c.parentId) && !ids.has(c.id)) {
          ids.add(c.id)
          changed = true
        }
      }
    }
    return ids
  })

  const visibleNotes = computed(() => {
    const q = search.value.trim().toLowerCase()
    const tree = selectedCatTree.value
    return notes.value.filter((n) => {
      if (tree) {
        if (!tree.has(n.categoryId)) return false
      } else if (activeCategoryId.value === '' && n.categoryId !== '') {
        return false
      }
      if (!q) return true
      return n.title.toLowerCase().includes(q) || n.content.toLowerCase().includes(q)
    })
  })

  const activeNote = computed(() => notes.value.find((n) => n.id === activeNoteId.value) ?? null)

  async function load() {
    loading.value = true
    try {
      const [cats, items] = await Promise.all([
        ipc<{ items: CategoryRow[] }>('notes', 'category_list'),
        ipc<{ items: NoteRow[] }>('notes', 'note_list'),
      ])
      categories.value = cats.items ?? []
      notes.value = items.items ?? []
      if (!activeNoteId.value || !notes.value.some((n) => n.id === activeNoteId.value)) {
        activeNoteId.value = visibleNotes.value[0]?.id ?? ''
      }
    } finally {
      loading.value = false
    }
  }

  async function selectCategory(id: string) {
    activeCategoryId.value = id
    const first = visibleNotes.value[0]
    activeNoteId.value = first?.id ?? ''
  }

  async function selectNote(id: string) {
    activeNoteId.value = id
  }

  async function createNote(categoryId?: string) {
    const cat = categoryId === undefined
      ? (activeCategoryId.value === ALL_CAT ? '' : activeCategoryId.value)
      : categoryId
    const res = await ipc<{ item: NoteRow }>('notes', 'note_create', {
      title: '',
      content: '# 新笔记\n\n',
      categoryId: cat,
    })
    notes.value = [res.item, ...notes.value]
    activeNoteId.value = res.item.id
    return res.item
  }

  async function updateNote(id: string, patch: Partial<Pick<NoteRow, 'title' | 'content' | 'categoryId'>>) {
    const res = await ipc<{ item: NoteRow }>('notes', 'note_update', { id, ...patch })
    const idx = notes.value.findIndex((n) => n.id === id)
    if (idx >= 0) notes.value[idx] = res.item
    return res.item
  }

  async function deleteNote(id: string) {
    await ipc('notes', 'note_delete', { id })
    notes.value = notes.value.filter((n) => n.id !== id)
    if (activeNoteId.value === id) {
      activeNoteId.value = visibleNotes.value[0]?.id ?? ''
    }
  }

  async function saveCategory(payload: {
    id?: string
    name: string
    parentId?: string
    sort?: number
  }) {
    const res = await ipc<CategoryRow>('notes', 'category_save', payload)
    await load()
    return res
  }

  async function deleteCategory(id: string) {
    const res = await ipc<{ moved: number; deleted: number }>('notes', 'category_delete', { id })
    await load()
    if (activeCategoryId.value === id) activeCategoryId.value = ALL_CAT
    return res
  }

  /** 构造分类树（按 sort / 名称排序），供侧栏递归渲染 */
  const categoryTree = computed(() => {
    const byParent = new Map<string, CategoryRow[]>()
    for (const c of categories.value) {
      const key = c.parentId || ''
      const arr = byParent.get(key) ?? []
      arr.push(c)
      byParent.set(key, arr)
    }
    for (const arr of byParent.values()) {
      arr.sort((a, b) => a.sort - b.sort || a.name.localeCompare(b.name, 'zh-CN'))
    }
    const build = (parent: string, depth: number): CategoryTreeNode[] =>
      (byParent.get(parent) ?? []).map((c) => ({
        ...c,
        depth,
        children: depth < 16 ? build(c.id, depth + 1) : [],
      }))
    return build('', 0)
  })

  function isCollapsed(id: string) {
    return !!collapsed.value[id]
  }

  function toggleCollapse(id: string) {
    collapsed.value[id] = !collapsed.value[id]
  }

  return {
    categories,
    notes,
    loading,
    activeCategoryId,
    activeNoteId,
    activeNote,
    visibleNotes,
    categoryTree,
    viewMode,
    search,
    collapsed,
    isCollapsed,
    toggleCollapse,
    load,
    selectCategory,
    selectNote,
    createNote,
    updateNote,
    deleteNote,
    saveCategory,
    deleteCategory,
  }
})
