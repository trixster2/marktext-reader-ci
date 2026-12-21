//! 原子写文件（BUG17）：同目录临时文件 + fsync + rename。
//! 直接 `fs::write` 在断电/崩溃/写满时会把原文件截断成半成品；
//! rename 在同一文件系统内是原子的，读者要么看到旧版要么看到新版。
//! 临时文件必须与目标同目录，否则跨文件系统 rename 会失败/退化为拷贝。

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// 把 `data` 原子地写到 `path`（覆盖已有文件，保留其权限位）。
/// 失败时尽量删掉临时文件，原文件保持不变。
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "untitled".into());
    // create_new + 唯一后缀：并发保存同一文件不互相踩临时文件
    let mut tmp = None;
    for _ in 0..16 {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let cand = dir.join(format!(".{name}.tmp-{}-{seq}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cand)
        {
            Ok(f) => {
                tmp = Some((cand, f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let (tmp_path, mut file) = tmp.ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AlreadyExists, "临时文件创建冲突")
    })?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(data)?;
        // 保留原文件权限（只读/可执行位等）；新文件用默认权限
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = file.set_permissions(meta.permissions());
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        // fsync 目录，让 rename 本身落盘（Unix；Windows 无此语义，跳过）
        #[cfg(unix)]
        {
            if let Ok(d) = std::fs::File::open(&dir) {
                let _ = d.sync_all();
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("mt-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("note.md");
        write_atomic(&p, b"v1").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "v1");
        write_atomic(&p, "第二版".as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "第二版");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "临时文件应已 rename 走: {leftovers:?}"
        );
        // 目标目录不存在时报错且不产生文件
        assert!(write_atomic(&dir.join("nope/x.md"), b"x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mt-atomic-perm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ro.md");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&p, b"new").unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
