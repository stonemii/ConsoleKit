//! `.archive` 解析（资源级冲突用）。
//!
//! 只用真实文件验证过的字段顺序实现，来源是 WolvenKit 的 `Archive/IO/ArchiveReader.cs`：
//! ```text
//! Header(40B): magic u32 | version u32 | indexPos u64 | indexSize u32 | debugPos u64 | debugSize u32 | filesize u64
//! Index     : fileTableOffset u32 | fileTableSize u32 | crc u64
//!             | fileEntryCount u32 | fileSegmentCount u32 | resourceDependencyCount u32
//! FileEntry : nameHash64 u64 | timestamp i64 | flags u32 | segStart u32 | segEnd u32
//!             | depStart u32 | depEnd u32 | sha1[20]
//! ```
//! 索引里存的是 **FNV1A64 哈希**，不是路径——这是为什么资源级冲突只能按哈希判。
//!
//! 已验证样本：`ImmersiveDoorOpening.archive`（v12，17 条资源，无 lxrs 路径表）。

use std::io::{Read, Seek, SeekFrom};

use ck_kernel::KernelError;

pub const MAGIC: u32 = 0x5241_4452; // "RDAR"
const HEADER_SIZE: u64 = 40;
const ENTRY_SIZE: usize = 56;
/// 防御：单个 archive 的资源条数不可能到这个量级，超了说明读歪了
const MAX_ENTRIES: u32 = 4_000_000;

#[derive(Debug, Clone)]
pub struct ArchiveInfo {
    pub version: u32,
    pub file_entries: u32,
    pub file_segments: u32,
    /// 去重后的资源哈希（十六进制小写，16 位定长便于比较与展示）
    pub hashes: Vec<String>,
}

fn u32_at(buf: &[u8], at: usize) -> Result<u32, KernelError> {
    buf.get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| KernelError::Module("archive 索引越界".into()))
}

fn u64_at(buf: &[u8], at: usize) -> Result<u64, KernelError> {
    buf.get(at..at + 8)
        .and_then(|b| b.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| KernelError::Module("archive 索引越界".into()))
}

/// 只读文件头 + 索引，不解包内容（vanilla 的 archive 有几十 GB）
pub fn read_info(path: &std::path::Path) -> Result<ArchiveInfo, KernelError> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| KernelError::Module(format!("打开 archive 失败：{e}")))?;
    let mut head = [0u8; HEADER_SIZE as usize];
    f.read_exact(&mut head)
        .map_err(|e| KernelError::Module(format!("archive 头部不完整：{e}")))?;

    let magic = u32_at(&head, 0)?;
    if magic != MAGIC {
        return Err(KernelError::Module(format!(
            "不是 archive（magic={magic:#x}）"
        )));
    }
    let version = u32_at(&head, 4)?;
    let index_pos = u64_at(&head, 8)?;
    let index_size = u32_at(&head, 16)?;
    if index_size == 0 || index_size > 64 * 1024 * 1024 {
        return Err(KernelError::Module(format!(
            "索引大小异常：{index_size} B（version {version}）"
        )));
    }

    f.seek(SeekFrom::Start(index_pos))
        .map_err(|e| KernelError::Module(format!("定位索引失败：{e}")))?;
    let mut idx = vec![0u8; index_size as usize];
    f.read_exact(&mut idx)
        .map_err(|e| KernelError::Module(format!("索引不完整：{e}")))?;

    // 索引头 28 字节；fileTableOffset/Size 在这里用不上（WolvenKit 也是顺序读）
    let entries = u32_at(&idx, 16)?;
    let segments = u32_at(&idx, 20)?;
    if entries > MAX_ENTRIES {
        return Err(KernelError::Module(format!(
            "资源条数异常：{entries}（索引可能读歪了）"
        )));
    }

    let mut hashes = Vec::with_capacity(entries as usize);
    let mut seen = std::collections::HashSet::with_capacity(entries as usize);
    for i in 0..entries as usize {
        let at = 28 + i * ENTRY_SIZE;
        let h = u64_at(&idx, at)?;
        if seen.insert(h) {
            hashes.push(format!("{h:016x}"));
        }
    }

    Ok(ArchiveInfo {
        version,
        file_entries: entries,
        file_segments: segments,
        hashes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个最小 archive：用来验证字段顺序，不依赖任何外部文件
    fn synth(hashes: &[u64]) -> Vec<u8> {
        let n = hashes.len() as u32;
        let idx_size = 28 + hashes.len() * ENTRY_SIZE;
        let mut buf = Vec::new();
        // header
        buf.extend_from_slice(&MAGIC.to_le_bytes());
        buf.extend_from_slice(&12u32.to_le_bytes());
        buf.extend_from_slice(&40u64.to_le_bytes()); // indexPos（紧跟头部）
        buf.extend_from_slice(&(idx_size as u32).to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        // index 头
        buf.extend_from_slice(&8u32.to_le_bytes());
        buf.extend_from_slice(&(idx_size as u32 - 8).to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&n.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        for h in hashes {
            buf.extend_from_slice(&h.to_le_bytes());
            buf.extend_from_slice(&0i64.to_le_bytes());
            for _ in 0..5 {
                buf.extend_from_slice(&0u32.to_le_bytes());
            }
            buf.extend_from_slice(&[0u8; 20]);
        }
        buf
    }

    #[test]
    fn parses_hashes_and_dedupes() {
        let dir = std::env::temp_dir().join(format!("ck-arch-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("a.archive");
        std::fs::write(&p, synth(&[0x11, 0x22, 0x11, 0x33])).unwrap();

        let info = read_info(&p).unwrap();
        assert_eq!(info.version, 12);
        assert_eq!(info.file_entries, 4);
        assert_eq!(info.hashes, vec!["0000000000000011", "0000000000000022", "0000000000000033"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_archive() {
        let dir = std::env::temp_dir().join(format!("ck-arch-bad-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("b.archive");
        std::fs::write(&p, vec![0u8; 64]).unwrap();
        let err = read_info(&p).unwrap_err();
        assert!(err.to_string().contains("不是 archive"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用真实样本校验（没有样本时自动跳过，CI 上不会失败）
    /// 运行：CK_ARCHIVE_SAMPLE=/path/to/x.archive cargo test -p ck-mod-mods real_sample -- --nocapture
    #[test]
    fn parses_real_sample_if_present() {
        let Ok(path) = std::env::var("CK_ARCHIVE_SAMPLE") else {
            return;
        };
        let info = read_info(std::path::Path::new(&path)).unwrap();
        println!(
            "version={} entries={} segments={} hashes={} 首条={:?}",
            info.version,
            info.file_entries,
            info.file_segments,
            info.hashes.len(),
            info.hashes.first()
        );
        assert!(info.file_entries > 0, "真实样本应能读出资源条目");
        assert!(!info.hashes.is_empty());
    }
}
