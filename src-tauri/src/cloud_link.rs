//! Use the same data directory even when the helper is started manually.
use crate::error::LauncherError;
use std::path::Path;

pub async fn prepare(install_dir: &Path, cloud: &Path) -> Result<(), LauncherError> {
    tokio::fs::create_dir_all(cloud).await?;
    let source = install_dir.join("nl_cloud");
    let canonical = tokio::fs::canonicalize(cloud).await?;
    if let Ok(existing) = tokio::fs::canonicalize(&source).await {
        if existing == canonical { return Ok(()); }
        let metadata = tokio::fs::symlink_metadata(&source).await?;
        #[cfg(windows)] {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(LauncherError::Validation(format!("{} points to another data directory; existing link preserved", source.display())));
            }
        }
        if !metadata.is_dir() {
            return Err(LauncherError::Validation(format!("{} is not a directory", source.display())));
        }
        // Never discard a second cloud with content/metadata. It must be imported
        // with its IDs intact, rather than overwriting canonical state.json.
        let state = source.join("state.json");
        if tokio::fs::try_exists(&state).await? {
            let value: serde_json::Value = serde_json::from_slice(&tokio::fs::read(&state).await?)?;
            if value.get("log").and_then(serde_json::Value::as_array).is_some_and(|log| !log.is_empty()) {
                return Err(LauncherError::Validation(format!("{} contains separate saved entries; import them before linking. Existing files preserved", source.display())));
            }
        }
        for name in ["configs", "scripts", "styles", "languages", ".trash"] {
            if let Ok(mut files) = tokio::fs::read_dir(source.join(name)).await {
                if files.next_entry().await?.is_some() {
                    return Err(LauncherError::Validation(format!("{} contains separate files; import them before linking. Existing files preserved", source.display())));
                }
            }
        }
        let backup = install_dir.join(format!("nl_cloud.before-link-{}", crate::subscription::now()?));
        tokio::fs::rename(&source, &backup).await?;
        if let Err(error) = create_link(&source, &canonical).await {
            tokio::fs::rename(&backup, &source).await?;
            return Err(error);
        }
        return Ok(());
    }
    create_link(&source, &canonical).await
}

async fn create_link(link: &Path, target: &Path) -> Result<(), LauncherError> {
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        let link = link.to_owned();
        // canonicalize() returns Win32 verbatim paths. Windows PowerShell 5
        // New-Item can create an invalid junction when given that spelling.
        let text = target.to_str().ok_or_else(|| LauncherError::Validation("cloud path is not valid Unicode".into()))?;
        let target = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            std::path::PathBuf::from(format!(r"\\{unc}"))
        } else {
            std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
        };
        tokio::task::spawn_blocking(move || {
            let powershell = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
                .join("System32/WindowsPowerShell/v1.0/powershell.exe");
            let output = std::process::Command::new(powershell)
                .args(["-NoProfile", "-NonInteractive", "-Command",
                    "New-Item -ItemType Junction -Path $env:NL_LINK_SOURCE -Target $env:NL_LINK_TARGET -ErrorAction Stop | Out-Null"])
                .env("NL_LINK_SOURCE", &link).env("NL_LINK_TARGET", &target)
                .creation_flags(0x08000000).output()?;
            if !output.status.success() {
                return Err(LauncherError::Io(format!("could not link {} to {}: {}", link.display(), target.display(), String::from_utf8_lossy(&output.stderr))));
            }
            let verified = std::fs::canonicalize(&link)
                .and_then(|linked| std::fs::canonicalize(&target).map(|target| linked == target));
            if !matches!(verified, Ok(true)) {
                // Remove the junction itself, never its destination contents.
                std::fs::remove_dir(&link)?;
                return Err(LauncherError::Validation(format!("cloud junction target verification failed: {verified:?}")));
            }
            Ok(())
        }).await.map_err(|error| LauncherError::System(error.to_string()))??;
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(target, link)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_secondary_cloud_becomes_shared_storage_and_keeps_backup() {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("nl-link-test-{}-{nonce}", std::process::id()));
            let install = root.join("install");
            let cloud = root.join("cloud");
            std::fs::create_dir_all(install.join("nl_cloud/scripts")).unwrap();
            std::fs::write(install.join("nl_cloud/state.json"), b"{\"log\":[]}").unwrap();
            prepare(&install, &cloud).await.unwrap();
            std::fs::write(cloud.join("shared.txt"), b"canonical").unwrap();
            assert_eq!(std::fs::read(install.join("nl_cloud/shared.txt")).unwrap(), b"canonical");
            prepare(&install, &cloud).await.unwrap();
            assert!(std::fs::read_dir(&install).unwrap().any(|item| item.unwrap().file_name().to_string_lossy().starts_with("nl_cloud.before-link-")));
            // Remove only the link; never recursively delete through a junction.
            #[cfg(windows)] std::fs::remove_dir(install.join("nl_cloud")).unwrap();
            #[cfg(not(windows))] std::fs::remove_file(install.join("nl_cloud")).unwrap();
            assert!(cloud.join("shared.txt").exists());
            let resolved = root.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with("nl-link-test-"));
            std::fs::remove_dir_all(resolved).unwrap();
        });
    }
}
