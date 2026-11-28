//! Supervise CS:GO helper startup instead of treating CreateProcess as success.
use crate::error::LauncherError;
use std::{path::Path, process::{Child, Command, Stdio}, time::{Duration, Instant}};

// Source: https://gitlab.com/luvettee/femboylose/-/raw/main/server/rust-server/src/config.rs
// Retrieved 2026-11-28. v1 asset SHA256:
// 1d74a2601192e03a023706467922e0c496078ab407d9a693e948921c159c36c9.
// Verified against the v1 server asset by observing both listening endpoints.
const PORTS: [u16; 2] = [30030, 30031];

pub fn configure_logs(command: &mut Command, directory: &Path, name: &str) -> Result<(), LauncherError> {
    let log = std::fs::File::create(directory.join(format!("{name}.log")))?;
    command.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    Ok(())
}

fn failure(directory: &Path, name: &str, message: impl std::fmt::Display) -> LauncherError {
    LauncherError::System(format!("{name}: {message}. Log: {}", directory.join(format!("{name}.log")).display()))
}

async fn listeners_ready() -> Result<bool, LauncherError> {
    tokio::task::spawn_blocking(|| {
        PORTS.into_iter().all(|port| {
            std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                Duration::from_millis(100),
            ).is_ok()
        })
    }).await.map_err(|error| LauncherError::System(error.to_string()))
}

pub async fn wait_for_server(server: &mut Child, directory: &Path) -> Result<(), LauncherError> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready_since = None;
    loop {
        if let Some(status) = server.try_wait()? {
            return Err(failure(directory, "server", format!("exited before becoming ready ({status})")));
        }
        if listeners_ready().await? {
            let since = ready_since.get_or_insert_with(Instant::now);
            // A different listener must not hide our server's immediate bind failure.
            if since.elapsed() >= Duration::from_millis(500) { return Ok(()); }
        } else {
            ready_since = None;
        }
        if Instant::now() >= deadline {
            return Err(failure(directory, "server", "did not open localhost ports 30030 and 30031 within 20 seconds"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn wait_for_injector(injector: &mut Child, server: &mut Child, directory: &Path) -> Result<(), LauncherError> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(status) = server.try_wait()? {
            return Err(failure(directory, "server", format!("exited while the game was starting ({status})")));
        }
        if let Some(status) = injector.try_wait()? {
            if !status.success() { return Err(failure(directory, "injector", format!("exited with {status}"))); }
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(failure(directory, "injector", "did not finish within 90 seconds"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    struct Fixture(Child);
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
    }
    fn process(script: &str) -> Fixture {
        let shell = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        Fixture(Command::new(shell).args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(0x08000000).spawn().unwrap())
    }
    fn run(work: impl std::future::Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(work);
    }
    #[test]
    fn early_server_exit_reports_status_and_log_path() {
        let mut server = process("exit 7");
        server.0.wait().unwrap();
        run(async {
            let error = wait_for_server(&mut server.0, Path::new("C:/fixture")).await.unwrap_err().to_string();
            assert!(error.contains("exited before becoming ready"));
            assert!(error.contains("server.log"));
        });
    }
    #[test]
    fn injector_failure_is_not_reported_as_success() {
        let mut server = process("Start-Sleep -Seconds 20");
        let mut injector = process("exit 9");
        injector.0.wait().unwrap();
        run(async {
            let error = wait_for_injector(&mut injector.0, &mut server.0, Path::new("C:/fixture")).await.unwrap_err().to_string();
            assert!(error.contains("injector.log"));
            assert!(error.contains("exited with"));
        });
    }
    #[test]
    fn server_failure_after_startup_is_not_hidden_by_injector_success() {
        let mut server = process("exit 4");
        let mut injector = process("exit 0");
        server.0.wait().unwrap();
        injector.0.wait().unwrap();
        run(async {
            let error = wait_for_injector(&mut injector.0, &mut server.0, Path::new("C:/fixture")).await.unwrap_err().to_string();
            assert!(error.contains("server.log"));
            assert!(error.contains("while the game was starting"));
        });
    }
}
