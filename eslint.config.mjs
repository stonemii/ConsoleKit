// R1–R3 + R9：依赖红线，机器强制（方案 §5）
// - mod-* 只准依赖 @ck/kernel 与 @ck/ui
// - kernel 不依赖 ui 与任何模块
// - apps/desktop 是唯一组合根，不受限
// 覆盖范围：.ts 与 .vue（SFC 的 <script setup> 同样受红线约束）
import tseslint from 'typescript-eslint'
import pluginVue from 'eslint-plugin-vue'
import vueParser from 'vue-eslint-parser'

// 域的目录名（R2 逐个模块配「禁其他模块」）。
// 自动发现 packages/mod-*：新增一个模块不用再回来改这份名单，隔离规则自动覆盖到它。
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const DOMAINS = readdirSync(join(dirname(fileURLToPath(import.meta.url)), 'packages'), {
  withFileTypes: true,
})
  .filter((d) => d.isDirectory() && d.name.startsWith('mod-'))
  .map((d) => d.name)

export default tseslint.config(
  ...tseslint.configs.recommended,
  // 只用 essential：抓真错误（重复 key / 解析失败 / 保留字 / v-for 缺 key 等），
  // 不引 max-attributes-per-line 之类格式规则——本仓库模板本来就是紧凑单行属性写法。
  ...pluginVue.configs['flat/essential'],
  {
    ignores: ['**/node_modules/**', '**/dist/**', '**/target/**', '**/*.d.ts'],
  },
  {
    // SFC：模板用 vue-eslint-parser，<script setup lang="ts"> 交给 typescript-eslint
    files: ['**/*.vue'],
    languageOptions: {
      parser: vueParser,
      parserOptions: {
        parser: tseslint.parser,
        ecmaVersion: 'latest',
        sourceType: 'module',
        extraFileExtensions: ['.vue'],
      },
    },
    rules: {
      // 组件名沿用生态约定（App.vue / HubPage.vue），不强制多词
      'vue/multi-word-component-names': 'off',
    },
  },
  {
    // R1：kernel 是最底层
    files: ['packages/kernel/src/**/*.{ts,vue}'],
    rules: {
      'no-restricted-imports': [
        'error',
        {
          patterns: [
            {
              group: ['@ck/ui', '@ck/mod-*'],
              message: 'kernel 是最底层，禁止依赖 ui 与任何模块（R1）',
            },
          ],
        },
      ],
    },
  },
  // R2/R3：模块之间禁止互相依赖、禁止依赖组合根。
  // 注意：不能写成 group: ['@ck/mod-*', '!@ck/mod-xxx']——正负抵消会让规则永不触发，
  // 所以每个模块单独一条，只禁「另外两个」。
  ...DOMAINS.map((self) => ({
    files: [`packages/${self}/src/**/*.{ts,vue}`],
    rules: {
      'no-restricted-imports': [
        'error',
        {
          patterns: [
            {
              group: DOMAINS.filter((d) => d !== self).map((d) => `@ck/${d}`),
              message: '模块之间禁止互相依赖（R2），跨域只准走 @ck/kernel 的 EventBus',
            },
            {
              group: ['**/apps/desktop/**'],
              message: '模块禁止依赖组合根（R3）',
            },
          ],
        },
      ],
    },
  }))
)
