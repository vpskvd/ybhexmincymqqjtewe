//! Bootstrap supported Windows runtimes from Microsoft's signed installers.
use crate::error::LauncherError;

#[cfg(windows)]
fn install_microsoft_runtime(url: &str, filename: &str, arguments: &[&str]) -> Result<(), LauncherError> {
    use std::{os::windows::process::CommandExt, process::Command};
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| LauncherError::System(e.to_string()))?.as_nanos();
    let directory = std::env::temp_dir().join(format!("neverlose-runtime-{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let path = directory.join(filename);
    let bytes = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(180)).build()?
        .get(url).send()?.error_for_status()?.bytes()?;
    if bytes.is_empty() { return Err(LauncherError::Validation("Microsoft runtime download was empty".into())); }
    let mut file = std::fs::OpenOptions::new().create_new(true).write(true).open(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    // Deny writes/deletes between signature verification and execution.
    let installer_lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path)?;
    let powershell = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let verified = Command::new(powershell).env("NL_RUNTIME_INSTALLER", &path)
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command",
            "$s=Get-AuthenticodeSignature -LiteralPath $env:NL_RUNTIME_INSTALLER; if($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -match '(^|,\\s*)O=Microsoft Corporation(,|$)'){exit 0}; exit 1"])
        .creation_flags(0x08000000).status()?.success();
    if !verified {
        drop(installer_lock);
        let _ = std::fs::remove_file(&path);
        return Err(LauncherError::Validation("Microsoft runtime signature could not be verified; installer was not run".into()));
    }
    let status = Command::new(&path).args(arguments).creation_flags(0x08000000).status()?;
    drop(installer_lock);
    let _ = std::fs::remove_file(&path);
    if !status.success() && status.code() != Some(3010) {
        return Err(LauncherError::System(format!("Microsoft runtime installer failed: {status}")));
    }
    Ok(())
}

pub fn ensure_webview() -> Result<(), LauncherError> {
    #[cfg(windows)] {
        if tauri::webview_version().is_err() {
            install_microsoft_runtime("https://go.microsoft.com/fwlink/p/?LinkId=2124703", "MicrosoftEdgeWebview2Setup.exe", &["/silent", "/install"])?;
            tauri::webview_version().map_err(|error| LauncherError::System(format!("WebView2 is still unavailable after setup: {error}")))?;
        }
    }
    Ok(())
}

pub async fn ensure_helper_runtime(architecture: &'static str) -> Result<(), LauncherError> {
    #[cfg(windows)] {
        let windows = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()));
        let (folder, url, filename) = if architecture == "x86" {
            ("SysWOW64", "https://aka.ms/vs/17/release/vc_redist.x86.exe", "vc_redist.x86.exe")
        } else {
            ("System32", "https://aka.ms/vs/17/release/vc_redist.x64.exe", "vc_redist.x64.exe")
        };
        if ["vcruntime140.dll", "msvcp140.dll"].iter().any(|name| !windows.join(folder).join(name).is_file()) {
            tokio::task::spawn_blocking(move || install_microsoft_runtime(url, filename, &["/install", "/quiet", "/norestart"]))
                .await.map_err(|error| LauncherError::System(error.to_string()))??;
        }
    }
    Ok(())
}

pub fn show_startup_error(error: &LauncherError) {
    #[cfg(windows)] unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let title: Vec<u16> = "Neverlose\0".encode_utf16().collect();
        let message: Vec<u16> = format!("Could not prepare the application runtime. Check your internet connection and try again.\n\n{error}\0").encode_utf16().collect();
        MessageBoxW(std::ptr::null_mut(), message.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}
