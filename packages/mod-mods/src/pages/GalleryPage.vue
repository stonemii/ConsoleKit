<script setup lang="ts">
/**
 * M-00 游戏画廊：进入 MOD 模块的第一屏。
 *
 * 首次进入停在这里；选过游戏之后自动跳到上一次那款（由本页 onMounted 里的 replace 完成，
 * 而不是在路由守卫里做——那样用户点「返回画廊」又会被弹回去）。
 */
import { computed, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { Skeleton } from '@ck/ui'
import { shellPickFile } from '@ck/kernel'
import { useModsStore, type GameRow } from '../store'

const router = useRouter()
const route = useRoute()
const store = useModsStore()

const covers = ref<Record<string, string>>({})
const jumping = ref(true)
const pickingFor = ref('')

/** 没有封面时的兜底配色：按名字取一个稳定的色相，两三个游戏也不会撞成一样 */
function hue(name: string): number {
  let h = 0
  for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) % 360
  return h
}

const games = computed<GameRow[]>(() => store.games)

onMounted(async () => {
  await store.load()
  // 上次选过游戏 → 直接进；但用户主动点「画廊」回来时要留在这一屏（?stay=1）
  const stay = route.query.stay === '1'
  if (!stay && store.chosen && store.activeGameId) {
    await router.replace(`/mods/games/${store.activeGameId}`)
    return
  }
  jumping.value = false
  await loadCovers()
})

async function loadCovers() {
  for (const g of games.value) {
    if (!g.hasCover) continue
    const data = await store.gameCover(g.id)
    if (data) covers.value = { ...covers.value, [g.id]: data }
  }
}

async function enter(g: GameRow) {
  await store.chooseGame(g.id)
  await router.push(`/mods/games/${g.id}`)
}

async function pickCover(g: GameRow, e: Event) {
  e.stopPropagation()
  pickingFor.value = g.id
  try {
    const path = await shellPickFile('选择封面图片', 'png,jpg,jpeg,webp')
    if (!path) return
    await store.setGameCover(g.id, path)
    await loadCovers()
  } finally {
    pickingFor.value = ''
  }
}

async function clearCover(g: GameRow, e: Event) {
  e.stopPropagation()
  await store.setGameCover(g.id, null)
  const next = { ...covers.value }
  delete next[g.id]
  covers.value = next
}
</script>

<template>
  <div class="gallery-page">
    <header class="gallery-head">
      <div class="gh-left">
        <div class="gh-eyebrow">
          <span class="sig">◆</span> MOD LIBRARY
          <span class="gh-slash">//</span>
          GAME SELECT
        </div>
        <h1>切换游戏</h1>
        <p class="gallery-lead">选一款游戏进入它的 MOD 管理。下次进来会直接到上次选的那款。</p>
      </div>
      <div class="gh-actions">
        <span class="gh-count"><b>{{ games.length }}</b> 款游戏</span>
        <button
          v-if="store.activeGameId"
          class="gh-back"
          type="button"
          title="回到当前游戏的 MOD 列表"
          @click="router.push(`/mods/games/${store.activeGameId}`)"
        >
          返回当前游戏
        </button>
      </div>
    </header>

    <Skeleton v-if="jumping && !games.length" :rows="4" />

    <div v-else class="gallery-body">

      <div class="grid">
        <button
          v-for="g in games"
          :key="g.id"
          class="card"
          type="button"
          @click="enter(g)"
        >
          <div class="cover" :style="{ background: `hsl(${hue(g.name)} 42% 22%)` }">
            <img v-if="covers[g.id]" :src="covers[g.id]" :alt="g.name" />
            <template v-else>
              <span class="cover-mark">{{ g.name.slice(0, 1) }}</span>
              <span class="cover-name">{{ g.name }}</span>
            </template>
            <span v-if="g.active" class="cover-flag">上次打开</span>
          </div>

          <div class="meta">
            <div class="name">{{ g.name }}</div>
            <div class="sub">
              <span>{{ g.modCount }} 个 MOD</span>
              <span class="dot" />
              <span>{{ g.loadOrderKind === 'modlist' ? '可排序' : '仅覆盖' }}</span>
              <span v-if="g.frameworkCount" class="dot" />
              <span v-if="g.frameworkCount">{{ g.frameworkCount }} 项前置检测</span>
            </div>
          </div>

          <div class="ops">
            <span class="op" @click="pickCover(g, $event)">
              {{ pickingFor === g.id ? '选择中…' : g.hasCover ? '换封面' : '设封面' }}
            </span>
            <span v-if="g.hasCover" class="op" @click="clearCover(g, $event)">清除</span>
          </div>
        </button>
      </div>

      <p class="gallery-hint">
        封面只存在本机（读成 data URL 显示），不上传、不打包进程序——避免带着别人的版权图。
      </p>
    </div>
  </div>
</template>

<style scoped>
/* 游戏切换页与 MOD 工作区同款：暖黑暗底 + 模块金色（--m-accent = 橄榄金） */
.gallery-page {
  --g-gold: var(--m-accent, #ffd75e);
  --g-mono: ui-monospace, 'Cascadia Code', 'JetBrains Mono', 'SF Mono', Consolas, monospace;
  display: flex;
  flex-direction: column;
  gap: 16px;
  height: 100%;
  padding: 18px 22px 22px;
  overflow-y: auto;
  color-scheme: dark;
  border-radius: 16px;
  border: 1px solid rgba(255, 215, 94, 0.16);
  background:
    radial-gradient(120% 90% at 0% 0%, rgba(255, 215, 94, 0.1), transparent 55%),
    radial-gradient(90% 80% at 100% 100%, rgba(255, 159, 67, 0.1), transparent 60%),
    linear-gradient(180deg, #121008 0%, #0a0906 100%);
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35), 0 18px 50px rgba(8, 6, 3, 0.4);
  --ck-panel: rgba(255, 255, 255, 0.04);
  --ck-panel-hover: rgba(255, 255, 255, 0.08);
  --ck-line: rgba(255, 215, 94, 0.14);
  --ck-line-strong: rgba(255, 224, 130, 0.32);
  --ck-on-surface: #f5f1e6;
  --ck-on-surface-3: #8f8873;
  --ck-accent: var(--g-gold);
}
.gallery-page::-webkit-scrollbar {
  width: 8px;
}
.gallery-page::-webkit-scrollbar-thumb {
  background: linear-gradient(180deg, rgba(255, 215, 94, 0.5), rgba(255, 159, 67, 0.5));
  border-radius: 999px;
  border: 2px solid transparent;
  background-clip: padding-box;
}
.gallery-head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 16px;
  flex: none;
  padding: 2px 2px 0;
}
.gh-eyebrow {
  display: flex;
  align-items: center;
  gap: 6px;
  font-family: var(--g-mono);
  font-size: 9.5px;
  font-weight: 600;
  letter-spacing: 0.16em;
  color: var(--g-gold);
}
.gh-eyebrow .sig {
  font-size: 9px;
  text-shadow: 0 0 8px rgba(255, 215, 94, 0.7);
}
.gh-slash {
  color: #5c5441;
  letter-spacing: 0;
}
.gallery-head h1 {
  margin: 8px 0 0;
  font-size: 23px;
  line-height: 1.15;
  font-weight: 800;
  letter-spacing: 0.01em;
  background: linear-gradient(92deg, #ffffff 0%, #fff0b8 58%, var(--g-gold) 100%);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.gallery-lead {
  margin: 8px 0 0;
  font-size: 11.5px;
  color: #8f8873;
}
.gh-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: none;
}
.gh-count {
  font-family: var(--g-mono);
  font-size: 10px;
  color: #8f8873;
  padding: 4px 9px;
  border-radius: 999px;
  border: 1px solid rgba(255, 215, 94, 0.14);
  background: rgba(255, 255, 255, 0.03);
}
.gh-count b {
  color: var(--g-gold);
  font-weight: 700;
}
.gh-back {
  height: 30px;
  padding: 0 11px;
  border-radius: 8px;
  border: 1px solid color-mix(in srgb, var(--g-gold) 36%, transparent);
  background: color-mix(in srgb, var(--g-gold) 10%, transparent);
  color: #fff3c9;
  font-family: var(--ck-font);
  font-size: 11px;
  font-weight: 600;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, color 140ms ease;
}
.gh-back:hover {
  background: color-mix(in srgb, var(--g-gold) 18%, transparent);
  border-color: color-mix(in srgb, var(--g-gold) 58%, transparent);
  color: #fff;
}
.gallery-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(210px, 250px));
  gap: 14px;
}
.card {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 8px;
  padding: 0;
  border: 1px solid rgba(255, 215, 94, 0.13);
  border-radius: 14px;
  background: linear-gradient(165deg, rgba(255, 255, 255, 0.06) 0%, rgba(255, 255, 255, 0.025) 100%);
  cursor: pointer;
  text-align: left;
  overflow: hidden;
  transition: border-color 180ms ease, transform 180ms cubic-bezier(0.16, 1, 0.3, 1), box-shadow 180ms ease;
}
.card:hover {
  border-color: color-mix(in srgb, var(--g-gold) 52%, transparent);
  transform: translateY(-2px);
  box-shadow: 0 14px 32px rgba(0, 0, 0, 0.32), 0 0 0 1px color-mix(in srgb, var(--g-gold) 22%, transparent);
}
.cover {
  position: relative;
  width: 100%;
  aspect-ratio: 3 / 4;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  overflow: hidden;
}
.cover::after {
  content: '';
  position: absolute;
  inset: 0;
  background:
    linear-gradient(180deg, transparent 55%, rgba(5, 4, 2, 0.55) 100%),
    repeating-linear-gradient(0deg, rgba(255, 255, 255, 0.03) 0 1px, transparent 1px 3px);
  pointer-events: none;
}
.cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.cover-mark {
  font-family: var(--g-mono);
  font-size: 44px;
  font-weight: 800;
  color: rgba(255, 250, 235, 0.9);
  text-shadow: 0 2px 18px rgba(0, 0, 0, 0.45);
  line-height: 1;
}
.cover-name {
  max-width: 86%;
  text-align: center;
  overflow: hidden;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  font-size: 11px;
  color: rgba(255, 244, 214, 0.8);
  letter-spacing: 0.04em;
}
.cover-flag {
  position: absolute;
  top: 8px;
  left: 8px;
  z-index: 1;
  font-family: var(--g-mono);
  font-size: 9px;
  padding: 2px 7px;
  border-radius: 999px;
  border: 1px solid rgba(255, 215, 94, 0.45);
  background: rgba(10, 8, 4, 0.72);
  color: var(--g-gold);
}
.meta {
  padding: 0 12px;
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.name {
  font-size: 13px;
  font-weight: 600;
  color: #f5f1e6;
}
.sub {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 10px;
  color: #8f8873;
  flex-wrap: wrap;
}
.dot {
  width: 3px;
  height: 3px;
  border-radius: 50%;
  background: rgba(255, 215, 94, 0.4);
}
.ops {
  display: flex;
  gap: 8px;
  padding: 6px 12px 12px;
}
.op {
  font-size: 10px;
  color: #8f8873;
  border-bottom: 1px dashed transparent;
}
.op:hover {
  color: var(--g-gold);
  border-bottom-color: var(--g-gold);
}
.gallery-hint {
  margin: 2px 0 0;
  font-size: 10px;
  color: #6f6958;
}
@media (max-width: 900px) {
  .gallery-head {
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
  }
}
</style>
