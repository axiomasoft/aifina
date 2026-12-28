//! Desktop runtime expectations. Only the real vault operation can confirm access.
use crate::api::ProblemDetailsDto;
use std::{env, fs, io::Write, path::Path};

#[derive(Debug, PartialEq, Eq)]
enum Status {
    Ok,
    Warning,
    Error,
}

#[derive(Debug)]
struct Check {
    status: Status,
    code: &'static str,
    hint: &'static str,
}

#[derive(Debug)]
struct Report {
    os: &'static str,
    keystore: Check,
    webview: Check,
    directories: [Check; 2],
}

fn runtime(os: &str, vault_available: bool) -> (Check, Check) {
    let (vault, webview) = match os {
        "linux" => (
            "Запустите AiFina в сеансе рабочего стола с D-Bus. Включите Secret Service и разблокируйте GNOME Keyring или KWallet.",
            "Для встроенных страниц установите WPE WebKit 2.0 и его библиотеки времени выполнения.",
        ),
        "macos" => (
            "Разблокируйте связку ключей macOS (Keychain) и разрешите доступ AiFina.",
            "Для работы WKWebView обновите macOS.",
        ),
        "windows" => (
            "Войдите в Windows под своим профилем и проверьте доступ к DPAPI.",
            "Установите или восстановите Microsoft Edge WebView2 Runtime.",
        ),
        _ => (
            "Разблокируйте системное хранилище ключей.",
            "Проверьте системный WebView.",
        ),
    };
    (
        Check {
            status: if !vault_available {
                Status::Warning
            } else {
                Status::Ok
            },
            code: "aifina.runtime.keystore",
            hint: vault,
        },
        Check {
            // WKWebView ships with macOS. Separately installed runtimes are advisory.
            status: if os == "macos" {
                Status::Ok
            } else {
                Status::Warning
            },
            code: "aifina.runtime.webview",
            hint: webview,
        },
    )
}

// Check session prerequisites without prompting for credentials or modifying the vault.
fn vault_session_available() -> bool {
    match env::consts::OS {
        "linux" => env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()),
        "macos" => env::home_dir().is_some_and(|home| home.join("Library/Keychains").is_dir()),
        "windows" => env::var_os("LOCALAPPDATA").is_some_and(|dir| Path::new(&dir).is_dir()),
        _ => false,
    }
}

pub(super) fn vault_hint() -> String {
    runtime(env::consts::OS, vault_session_available())
        .0
        .hint
        .to_owned()
}

pub(super) const DATA_HINT: &str =
    "Проверьте права на запись в папку данных AiFina и свободное место на диске.";
const SEAL_HINT: &str =
    "Проверьте права на запись в папку печати полномочий вне папки данных AiFina.";

fn writable(dir: &Path) -> bool {
    !dir.as_os_str().is_empty()
        && fs::create_dir_all(dir)
            .and_then(|()| tempfile::NamedTempFile::new_in(dir))
            .and_then(|mut file| {
                file.write_all(b"1")?;
                file.close()
            })
            .is_ok()
}

fn report(os: &'static str, vault_available: bool, data: bool, seal: bool) -> Report {
    let (keystore, webview) = runtime(os, vault_available);
    let directory = |ok, code, hint| Check {
        status: if ok { Status::Ok } else { Status::Error },
        code,
        hint,
    };
    Report {
        os,
        keystore,
        webview,
        directories: [
            directory(data, "aifina.storage.data_dir_unwritable", DATA_HINT),
            directory(
                seal,
                "aifina.storage.authority_seal_dir_unwritable",
                SEAL_HINT,
            ),
        ],
    }
}

/// Call only after validating seal placement and confirming writer mode.
pub(super) fn check_writer(data: &Path, seal: &Path) -> Result<(), ProblemDetailsDto> {
    if !matches!(env::consts::OS, "linux" | "macos" | "windows") {
        return Ok(());
    }
    let report = report(
        env::consts::OS,
        vault_session_available(),
        writable(data),
        writable(seal),
    );
    tracing::debug!(os = report.os, keystore = ?report.keystore, webview = ?report.webview, "Desktop preflight");
    if let Some(issue) = report
        .directories
        .into_iter()
        .find(|c| c.status == Status::Error)
    {
        return Err(ProblemDetailsDto::from_parts(
            500,
            "urn:aifina:problem:infra:storage-io",
            issue.code,
            "Directory Not Writable",
            issue.hint.to_owned(),
            Some(issue.hint.to_owned()),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_requirements_and_session_warnings() {
        for (os, vault, web, status) in [
            ("linux", "Secret Service", "WPE WebKit 2.0", Status::Warning),
            ("macos", "Keychain", "WKWebView", Status::Ok),
            ("windows", "DPAPI", "WebView2", Status::Warning),
        ] {
            let result = report(os, false, true, true);
            assert_eq!(result.os, os);
            assert!(result.keystore.hint.contains(vault));
            assert!(result.webview.hint.contains(web));
            assert_eq!(result.webview.status, status);
            assert_eq!(result.keystore.status, Status::Warning);
            assert_eq!(report(os, true, true, true).keystore.status, Status::Ok);
        }
    }

    #[test]
    fn writer_probes_clean_up_and_identify_each_blocked_path() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("data");
        let seal = root.path().join("seal");
        assert!(check_writer(&data, &seal).is_ok());
        assert_eq!(fs::read_dir(&data)?.count(), 0);
        assert_eq!(fs::read_dir(&seal)?.count(), 0);
        let file = root.path().join("existing");
        fs::write(&file, b"keep")?;
        let data_error = check_writer(&file, &seal).unwrap_err();
        assert_eq!(data_error.code, "aifina.storage.data_dir_unwritable");
        assert_eq!(data_error.hint.as_deref(), Some(DATA_HINT));
        let seal_error = check_writer(&data, &file).unwrap_err();
        assert_eq!(
            seal_error.code,
            "aifina.storage.authority_seal_dir_unwritable"
        );
        assert_eq!(seal_error.hint.as_deref(), Some(SEAL_HINT));
        assert_eq!(fs::read(file)?, b"keep");
        Ok(())
    }
}
