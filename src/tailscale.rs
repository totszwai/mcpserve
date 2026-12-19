//! Starts the Tailscale tray app (`tailscale-ipn.exe`) on Windows if it isn't running, so the
//! `*.ts.net` endpoint is reachable. Best effort: problems are logged, never fatal.
#[cfg(windows)]
pub fn launch_if_needed() {
    // Off the startup path: tasklist can take a moment.
    std::thread::spawn(check_and_launch);
}

#[cfg(windows)]
fn check_and_launch() {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    match Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq tailscale-ipn.exe", "/NH", "/FO", "CSV"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        Ok(out) if is_running(&String::from_utf8_lossy(&out.stdout)) => return,
        Ok(_) => {}
        Err(e) => tracing::warn!("tailscale: could not run tasklist: {e}"),
    }
    let dirs = ["ProgramFiles", "ProgramFiles(x86)"]
        .map(|v| std::env::var_os(v).map(std::path::PathBuf::from));
    let Some(exe) = find_exe(
        dirs.into_iter().flatten(),
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ) else {
        return; // Tailscale isn't installed.
    };
    // Detached and not in any job object, so the tray app outlives mcpserve.
    match Command::new(&exe)
        .creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => tracing::info!("tailscale: launched {}", exe.display()),
        Err(e) => tracing::warn!("tailscale: could not launch {}: {e}", exe.display()),
    }
}

/// Whether `tasklist /NH /FO CSV` output lists tailscale-ipn.exe. When nothing matches, tasklist
/// prints an INFO line (localized) that doesn't name the exe.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_running(tasklist_output: &str) -> bool {
    tasklist_output
        .to_ascii_lowercase()
        .contains("\"tailscale-ipn.exe\"")
}

/// First existing `tailscale-ipn.exe` under the install dirs, then on PATH.
#[cfg_attr(not(windows), allow(dead_code))]
fn find_exe(
    install_dirs: impl IntoIterator<Item = std::path::PathBuf>,
    path_dirs: impl IntoIterator<Item = std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    install_dirs
        .into_iter()
        .map(|d| d.join("Tailscale"))
        .chain(path_dirs)
        .map(|d| d.join("tailscale-ipn.exe"))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn detects_running() {
        assert!(is_running(
            "\"tailscale-ipn.exe\",\"4321\",\"Console\",\"1\",\"80,000 K\"\r\n"
        ));
        assert!(is_running(
            "\"Tailscale-IPN.exe\",\"1\",\"Console\",\"1\",\"1 K\""
        ));
        assert!(!is_running(
            "INFO: No tasks are running which match the specified criteria.\r\n"
        ));
        assert!(!is_running("INFO: Aucune tâche en cours d'exécution.\r\n"));
        assert!(!is_running(""));
        assert!(!is_running(
            "\"tailscaled.exe\",\"9\",\"Services\",\"0\",\"1 K\""
        ));
    }

    #[test]
    fn finds_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let pf = tmp.path().join("Program Files");
        let x86 = tmp.path().join("Program Files (x86)");
        let bin = tmp.path().join("bin");
        let dirs = || [pf.clone(), x86.clone()];
        let path = || [bin.clone()];
        assert_eq!(find_exe(dirs(), path()), None);

        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("tailscale-ipn.exe"), "").unwrap();
        assert_eq!(
            find_exe(dirs(), path()),
            Some(bin.join("tailscale-ipn.exe"))
        );

        std::fs::create_dir_all(x86.join("Tailscale")).unwrap();
        std::fs::write(x86.join("Tailscale/tailscale-ipn.exe"), "").unwrap();
        assert_eq!(
            find_exe(dirs(), path()),
            Some(x86.join("Tailscale/tailscale-ipn.exe"))
        );

        std::fs::create_dir_all(pf.join("Tailscale")).unwrap();
        std::fs::write(pf.join("Tailscale/tailscale-ipn.exe"), "").unwrap();
        assert_eq!(
            find_exe(dirs(), path()),
            Some(pf.join("Tailscale/tailscale-ipn.exe"))
        );
        assert_eq!(find_exe(Vec::<PathBuf>::new(), Vec::<PathBuf>::new()), None);
    }
}
