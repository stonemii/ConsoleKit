import { describe, expect, it } from 'vitest'
import { looksLikeNexusUrl, toNmmDownloadEntry } from './nexusUrl'

describe('toNmmDownloadEntry', () => {
  it('文件页链接：规范成 tab=files&file_id&nmm=1', () => {
    const e = toNmmDownloadEntry(
      'https://www.nexusmods.com/cyberpunk2077/mods/41666?tab=files&file_id=735025&nmm=1'
    )
    expect(e).toEqual({
      url: 'https://www.nexusmods.com/cyberpunk2077/mods/41666?tab=files&file_id=735025&nmm=1',
      game: 'cyberpunk2077',
      modId: '41666',
      fileId: '735025',
    })
  })

  it('省略协议和 www 也能识别', () => {
    const e = toNmmDownloadEntry('nexusmods.com/skyrimspecialedition/mods/12604?file_id=735025')
    expect(e?.url).toBe(
      'https://www.nexusmods.com/skyrimspecialedition/mods/12604?tab=files&file_id=735025&nmm=1'
    )
  })

  it('只有 MOD 页：打开 Files 页，不带 nmm', () => {
    const e = toNmmDownloadEntry('https://www.nexusmods.com/cyberpunk2077/mods/41666?tab=description')
    expect(e).toEqual({
      url: 'https://www.nexusmods.com/cyberpunk2077/mods/41666?tab=files',
      game: 'cyberpunk2077',
      modId: '41666',
      fileId: '',
    })
  })

  it('非数字 file_id 视为没有', () => {
    expect(toNmmDownloadEntry('https://www.nexusmods.com/cyberpunk2077/mods/1?file_id=abc')?.fileId).toBe('')
  })

  it('丢弃无关查询参数，链接保持可控', () => {
    const e = toNmmDownloadEntry(
      'https://www.nexusmods.com/cyberpunk2077/mods/1?tab=files&file_id=2&version_history=3'
    )
    expect(e?.url).toBe('https://www.nexusmods.com/cyberpunk2077/mods/1?tab=files&file_id=2&nmm=1')
  })

  it('拒绝 nxm 链接、非 N 网域名和非法路径', () => {
    expect(toNmmDownloadEntry('nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1')).toBeNull()
    expect(toNmmDownloadEntry('https://evil.com/cyberpunk2077/mods/1')).toBeNull()
    expect(toNmmDownloadEntry('https://nexusmods.com.evil.com/cyberpunk2077/mods/1')).toBeNull()
    expect(toNmmDownloadEntry('https://www.nexusmods.com/cyberpunk2077/mods/abc')).toBeNull()
    expect(toNmmDownloadEntry('')).toBeNull()
  })

  it('looksLikeNexusUrl 与转换结果一致', () => {
    expect(looksLikeNexusUrl('https://www.nexusmods.com/cyberpunk2077/mods/41666')).toBe(true)
    expect(looksLikeNexusUrl('nxm://cyberpunk2077/mods/1/files/2')).toBe(false)
  })
})
