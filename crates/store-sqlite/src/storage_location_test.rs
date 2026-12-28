use super::*;
use crate::standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection};
use zeroize::Zeroizing;

fn blocked(path: &Path, expected: i32) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        StorageSafetyGate::check(path, true)
            .err()
            .ok_or("expected storage rejection")?
            .ffi_status_code(),
        expected
    );
    for read_only in [false, true] {
        let err = open_hardened_connection(
            path,
            &Zeroizing::new([7; 32]),
            read_only,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .err()
        .ok_or("expected storage rejection")?;
        let SqliteOpenError::UnsafeFs(message) = err else {
            return Err(err.into());
        };
        let details: serde_json::Value = serde_json::from_str(&message)?;
        assert_eq!(details["statusCode"], expected);
        assert_eq!(details["code"], "axioma.infra.storage_unsafe_fs");
        assert_eq!(details["action"]["id"], "moveToLocalFolder");
        assert_eq!(
            details["action"]["sidecars"],
            serde_json::json!(["-wal", "-shm"])
        );
    }
    Ok(())
}

#[test]
fn unsafe_storage_stops_before_lock_or_database_creation() -> Result<(), Box<dyn std::error::Error>>
{
    for name in [
        r"\\server\share\db",
        r"\\?\UNC\server\share\db",
        "//server/share/db",
        "SMB://host/books",
        "cifs://host/db",
        "file://host/db",
    ] {
        blocked(Path::new(name), 10)?;
    }
    let dir = tempfile::tempdir()?;
    for cloud in [
        "OneDrive - Business",
        "DROPBOX",
        "iCloud Drive",
        "Yandex.Disk",
        "Яндекс.Диск",
        "Library/Mobile Documents/com~apple~CloudDocs",
    ] {
        let root = dir.path().join(cloud);
        std::fs::create_dir_all(&root)?;
        blocked(&root.join("books.sqlite3mc"), 11)?;
        assert_eq!(std::fs::read_dir(root)?.count(), 0);
    }
    #[cfg(unix)]
    {
        let alias = dir.path().join("local");
        std::os::unix::fs::symlink(dir.path().join("Library/Mobile Documents"), &alias)?;
        blocked(&alias.join("books.sqlite3mc"), 11)?;
        assert!(!alias.join("books.sqlite3mc").exists());
    }
    std::fs::write(dir.path().join(".dropbox"), [])?;
    blocked(&dir.path().join("books.sqlite3mc"), 11)?;
    for magic in [0x6969, 0xff53_4d42, 0xfe53_4d42] {
        assert!(sdk::blocked_linux_fs_magic_name(magic).is_some());
    }
    Ok(())
}
