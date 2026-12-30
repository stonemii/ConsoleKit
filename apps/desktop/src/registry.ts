/**
 * 组合根（方案 §2 / R3）：全仓库唯一能同时见到三个模块的代码。
 * 拔掉任一 register(...)，壳照常启动、其余域完整可用（CI 硬测试的 TS 侧镜像，Rust 侧见 ck-kernel tests）。
 */
import { DomainRegistry } from '@ck/kernel'
import { appModule } from '@ck/mod-app'
import { skillModule } from '@ck/mod-skill'
import { commandModule } from '@ck/mod-command'
import { bookmarkModule } from '@ck/mod-bookmark'
import { clippingsModule } from '@ck/mod-clippings'
import { modsModule } from '@ck/mod-mods'
import { screenshotModule } from '@ck/mod-screenshot'
import { notesModule } from '@ck/mod-notes'

export const registry = new DomainRegistry()

registry.register(appModule)
registry.register(skillModule)
registry.register(commandModule)
registry.register(bookmarkModule)
registry.register(clippingsModule)
registry.register(modsModule)
registry.register(screenshotModule)
registry.register(notesModule)
