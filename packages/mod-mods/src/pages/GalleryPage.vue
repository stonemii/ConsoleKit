<script setup lang="ts">
/**
 * M-00 游戏画廊：进入 MOD 模块的第一屏。
 *
 * 首次进入停在这里；选过游戏之后自动跳到上一次那款（由本页 onMounted 里的 replace 完成，
 * 而不是在路由守卫里做——那样用户点「返回画廊」又会被弹回去）。
 */
import { computed, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader, Skeleton } from '@ck/ui'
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
    <PageHeader
      title="MOD 管理"
      :count="`${games.length} 款游戏`"
      back-label="工作台"
      @back="router.push('/')"
    />

    <Skeleton v-if="jumping && !games.length" :rows="4" />

    <div v-else class="gallery-body">
      <p class="gallery-lead">选一款游戏进入它的 MOD 管理。下次进来会直接到上次选的那款。</p>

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
.gallery-page {
  display: flex;
  flex-direction: column;
  gap: 14px;
  height: 100%;
  padding: 0 24px 24px;
  overflow-y: auto;
}
.gallery-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.gallery-lead {
  margin: 0;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(210px, 250px));
  gap: 14px;
}
.card {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 8px;
  padding: 0;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  cursor: pointer;
  text-align: left;
  overflow: hidden;
  transition: border-color var(--ck-dur) var(--ck-ease), transform var(--ck-dur) var(--ck-ease);
}
.card:hover {
  border-color: var(--ck-line-strong);
  transform: translateY(-1px);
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
.cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.cover-mark {
  font-size: 40px;
  font-weight: 600;
  color: rgba(255, 255, 255, 0.82);
  line-height: 1;
}
.cover-name {
  max-width: 88%;
  text-align: center;
  overflow: hidden;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  font-size: 11px;
  color: rgba(255, 255, 255, 0.72);
  letter-spacing: 0.04em;
}
.cover-flag {
  position: absolute;
  top: 8px;
  left: 8px;
  font-size: 9px;
  padding: 2px 7px;
  border-radius: 999px;
  background: rgba(0, 0, 0, 0.42);
  color: #fff;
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
  color: var(--ck-on-surface);
}
.sub {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 10px;
  color: var(--ck-on-surface-3);
  flex-wrap: wrap;
}
.dot {
  width: 3px;
  height: 3px;
  border-radius: 50%;
  background: var(--ck-line-strong);
}
.ops {
  display: flex;
  gap: 8px;
  padding: 6px 12px 12px;
}
.op {
  font-size: 10px;
  color: var(--ck-on-surface-3);
  border-bottom: 1px dashed transparent;
}
.op:hover {
  color: var(--ck-accent);
  border-bottom-color: var(--ck-accent);
}
.gallery-hint {
  margin: 2px 0 0;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
</style>
