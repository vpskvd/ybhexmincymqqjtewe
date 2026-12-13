use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use crate::error::LauncherError;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
use winreg::RegKey;
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND},
    System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_TERMINATE},
    UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE},
};

#[allow(dead_code)]
const CSGO_WINDOW_CLASS: &str = "Valve001";
#[allow(dead_code)]
const SYNCHRONIZE_ACCESS: u32 = 0x00100000;
#[allow(dead_code)]
const WAIT_OBJECT_0: u32 = 0;

#[derive(serde::Serialize)]
pub struct InstalledGames {
    pub cs2_legacy_branch: bool,
    pub csgo_standalone: bool,
    pub csgo_running: bool,
    pub cs2: bool,
    pub cs2_running: bool,
}

#[cfg(windows)]
pub fn get_steam_install_path() -> Option<PathBuf> {
    let hkcu = RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey("Software\\Valve\\Steam") {
        if let Ok(steam_path) = key.get_value::<String, _>("SteamPath") {
            return Some(PathBuf::from(steam_path));
        }
    }
    let hklm = RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE);
    if let Ok(key) = hklm.open_subkey("SOFTWARE\\Wow6432Node\\Valve\\Steam") {
        if let Ok(steam_path) = key.get_value::<String, _>("InstallPath") {
            return Some(PathBuf::from(steam_path));
        }
    }
    if let Ok(key) = hklm.open_subkey("SOFTWARE\\Valve\\Steam") {
        if let Ok(steam_path) = key.get_value::<String, _>("InstallPath") {
            return Some(PathBuf::from(steam_path));
        }
    }
    None
}

#[cfg(not(windows))]
pub fn get_steam_install_path() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub fn steam_install_dir() -> Option<PathBuf> {
    let path = get_steam_install_path()?;
    path.join("steam.exe").exists().then_some(path)
}

#[cfg(not(windows))]
pub fn steam_install_dir() -> Option<PathBuf> {
    None
}

pub fn read_steam_last_played(appid: u32) -> Option<u64> {
    let steam_dir = get_steam_install_path()?;
    let manifest_name = format!("appmanifest_{appid}.acf");
    let acf_path = steam_dir.join("steamapps").join(&manifest_name);

    if let Some(ts) = parse_last_played_from_acf(&acf_path) {
        return Some(ts);
    }

    let lib_vdf = steam_dir.join("steamapps").join("libraryfolders.vdf");
    if let Ok(content) = fs::read_to_string(lib_vdf) {
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with("\"path\"") {
                let parts: Vec<&str> = line.split('"').collect();
                if parts.len() >= 4 {
                    let clean_path = parts[3].replace("\\\\", "\\");
                    let lib_path = PathBuf::from(clean_path);
                    let acf_in_lib = lib_path.join("steamapps").join(&manifest_name);
                    if let Some(ts) = parse_last_played_from_acf(&acf_in_lib) {
                        return Some(ts);
                    }
                }
            }
        }
    }

    None
}

fn parse_last_played_from_acf(path: &Path) -> Option<u64> {
    if !path.exists() {
        return None;
    }
    let content = fs::read_to_string(path).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if line.contains("\"LastPlayed\"") {
            let parts: Vec<&str> = line.split('"').collect();
            if parts.len() >= 4 {
                if let Ok(ts) = parts[3].parse::<u64>() {
                    if ts > 0 {
                        return Some(ts);
                    }
                }
            }
        }
    }
    None
}

pub fn find_game_install_path(game_name: &str) -> Option<PathBuf> {
    if let Ok(cur) = std::env::current_dir() {
        let exe_check = cur.join("csgo.exe");
        if exe_check.exists() {
            return Some(cur);
        }
    }

    let steam_path = get_steam_install_path()?;

    let check_path = |lib: &Path, name: &str| -> Option<PathBuf> {
        let full_path = lib.join("steamapps").join("common").join(name);
        let exe_check = full_path.join("csgo.exe");
        if exe_check.exists() {
            Some(full_path)
        } else {
            None
        }
    };

    let check_all_libs = |name: &str| -> Option<PathBuf> {
        if let Some(path) = check_path(&steam_path, name) {
            return Some(path);
        }

        let vdf_path = steam_path.join("steamapps").join("libraryfolders.vdf");
        if let Ok(content) = fs::read_to_string(&vdf_path) {
            if let Some(library_paths) = extract_library_paths(&content) {
                for lib_path in library_paths {
                    if let Some(path) = check_path(&lib_path, name) {
                        return Some(path);
                    }
                }
            }
        }
        None
    };

    if let Some(path) = check_all_libs(game_name) {
        return Some(path);
    }

    if game_name == "Counter-Strike Global Offensive" {
        if let Some(path) = check_all_libs("Counter-Strike Global Offensive 730") {
            return Some(path);
        }
    }

    // Direct fallbacks for standard installation directories
    if let Some(ref steam_dir) = steam_path.as_path().into() {
        let direct = steam_dir.join("steamapps").join("common").join(game_name);
        if direct.join("csgo.exe").exists() {
            return Some(direct);
        }
    }

    let default_x86 = PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common").join(game_name);
    if default_x86.join("csgo.exe").exists() {
        return Some(default_x86);
    }

    None
}

fn extract_library_paths(content: &str) -> Option<Vec<PathBuf>> {
    let vdf = keyvalues_parser::parse(content).map(keyvalues_parser::Vdf::from).ok()?;
    let mut paths = Vec::new();
    
    if let keyvalues_parser::Value::Obj(root_obj) = &vdf.value {
        for (_key, values) in root_obj.iter() {
            for val in values {
                if let keyvalues_parser::Value::Obj(folder_obj) = val {
                    for (folder_key, folder_values) in folder_obj.iter() {
                        if folder_key.eq_ignore_ascii_case("path") {
                            for path_val in folder_values {
                                if let keyvalues_parser::Value::Str(path_str) = path_val {
                                    let clean_path = path_str.replace("\\\\", "\\");
                                    paths.push(PathBuf::from(clean_path));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    
    if paths.is_empty() { None } else { Some(paths) }
}

#[allow(dead_code)]
#[cfg(windows)]
pub fn restart_csgo(appid: i32) -> Result<(), LauncherError> {
    close_csgo_if_running()?;

    let steam_dir =
        steam_install_dir().ok_or_else(|| LauncherError::Registry("failed to find Steam install path".to_string()))?;
    let steam = steam_dir.join("steam.exe");
    
    let protocol_string = match appid {
        730 => "steam://launch/730/option2".to_string(),
        _ => format!("steam://launch/{}/dialog", appid),
    };

    let mut cmd = Command::new(&steam);
    cmd.args([&protocol_string, "-steam", "-insecure", "-novid"]);
    cmd.current_dir(&steam_dir);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.spawn()
        .map(|_| ())
        .map_err(|error| LauncherError::System(format!("failed to launch {}: {error}", steam.display())))
}

#[allow(dead_code)]
#[cfg(not(windows))]
pub fn restart_csgo(_appid: i32) -> Result<(), LauncherError> {
    Ok(())
}

#[allow(dead_code)]
#[cfg(windows)]
pub fn close_csgo_if_running() -> Result<(), LauncherError> {
    let Some(window) = find_csgo_window() else {
        return Ok(());
    };

    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(window, &mut process_id);
    }

    unsafe {
        let _ = PostMessageW(window, WM_CLOSE, 0, 0);
    }

    if process_id == 0 {
        std::thread::sleep(std::time::Duration::from_millis(1400));
        return Ok(());
    }

    let process = unsafe { OpenProcess(SYNCHRONIZE_ACCESS | PROCESS_TERMINATE, 0, process_id) };
    if process.is_null() {
        std::thread::sleep(std::time::Duration::from_millis(1400));
        return Ok(());
    }

    let closed = unsafe { WaitForSingleObject(process, 3500) == WAIT_OBJECT_0 };
    if !closed {
        unsafe {
            TerminateProcess(process, 0);
            let _ = WaitForSingleObject(process, 2000);
        }
    }

    unsafe {
        CloseHandle(process);
    }

    std::thread::sleep(std::time::Duration::from_millis(700));
    Ok(())
}

#[allow(dead_code)]
#[cfg(not(windows))]
pub fn close_csgo_if_running() -> Result<(), LauncherError> {
    Ok(())
}

#[cfg(windows)]
pub fn find_csgo_window() -> Option<HWND> {
    let class_name = wide_null(CSGO_WINDOW_CLASS);
    let window = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
    (!window.is_null()).then_some(window)
}

#[cfg(windows)]
pub fn is_csgo_running() -> bool {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    if find_csgo_window().is_some() {
        return true;
    }

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            cntUsage: 0,
            th32ProcessID: 0,
            th32DefaultHeapID: 0,
            th32ModuleID: 0,
            cntThreads: 0,
            th32ParentProcessID: 0,
            pcPriClassBase: 0,
            dwFlags: 0,
            szExeFile: [0; 260],
        };

        let mut found = false;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let null_pos = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..null_pos]);
                if name.eq_ignore_ascii_case("csgo.exe") {
                    found = true;
                    break;
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snapshot);
        found
    }
}

#[cfg(not(windows))]
pub fn is_csgo_running() -> bool {
    false
}

#[cfg(windows)]
pub fn find_cs2_exe_path() -> Option<PathBuf> {
    let check_exe = |lib: &Path| -> Option<PathBuf> {
        let cs2_exe = lib
            .join("steamapps")
            .join("common")
            .join("Counter-Strike Global Offensive")
            .join("game")
            .join("bin")
            .join("win64")
            .join("cs2.exe");
        if cs2_exe.exists() {
            Some(cs2_exe)
        } else {
            None
        }
    };

    if let Some(steam_path) = get_steam_install_path() {
        if let Some(path) = check_exe(&steam_path) {
            return Some(path);
        }

        let vdf_path = steam_path.join("steamapps").join("libraryfolders.vdf");
        if let Ok(content) = fs::read_to_string(&vdf_path) {
            if let Some(library_paths) = extract_library_paths(&content) {
                for lib_path in library_paths {
                    if let Some(path) = check_exe(&lib_path) {
                        return Some(path);
                    }
                }
            }
        }
    }

    let default_cs2 = PathBuf::from("C:\\Program Files (x86)\\Steam\\steamapps\\common\\Counter-Strike Global Offensive\\game\\bin\\win64\\cs2.exe");
    if default_cs2.exists() {
        return Some(default_cs2);
    }

    None
}

#[cfg(not(windows))]
pub fn find_cs2_exe_path() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub fn find_cs2_pid() -> Option<u32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            cntUsage: 0,
            th32ProcessID: 0,
            th32DefaultHeapID: 0,
            th32ModuleID: 0,
            cntThreads: 0,
            th32ParentProcessID: 0,
            pcPriClassBase: 0,
            dwFlags: 0,
            szExeFile: [0; 260],
        };

        let mut pid = None;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let null_pos = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..null_pos]);
                if name.eq_ignore_ascii_case("cs2.exe") {
                    pid = Some(entry.th32ProcessID);
                    break;
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snapshot);
        pid
    }
}

pub fn is_cs2_running() -> bool {
    #[cfg(windows)]
    {
        find_cs2_pid().is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn process_module_base(pid: u32, module_name: &str) -> Result<Option<usize>, LauncherError> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
        TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(LauncherError::System(format!("could not enumerate modules in PID {pid}: {}", std::io::Error::last_os_error())));
        }

        let mut entry = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            th32ModuleID: 0,
            th32ProcessID: pid,
            GlblcntUsage: 0,
            ProccntUsage: 0,
            modBaseAddr: std::ptr::null_mut(),
            modBaseSize: 0,
            hModule: std::ptr::null_mut(),
            szModule: [0; 256],
            szExePath: [0; 260],
        };

        let mut base = None;
        if Module32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let null_pos = entry.szModule.iter().position(|&c| c == 0).unwrap_or(entry.szModule.len());
                let mod_name = String::from_utf16_lossy(&entry.szModule[..null_pos]);
                if mod_name.eq_ignore_ascii_case(module_name) {
                    base = Some(entry.modBaseAddr as usize);
                    break;
                }
                if Module32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snapshot);
        Ok(base)
    }
}

#[cfg(windows)]
pub fn is_cs2_modules_ready(pid: u32) -> bool {
    process_module_base(pid, "client.dll").is_ok_and(|base| base.is_some())
}

#[cfg(not(windows))]
pub fn is_cs2_modules_ready(_pid: u32) -> bool {
    true
}

#[cfg(windows)]
pub fn launch_cs2() -> Result<(), LauncherError> {
    if let Some(steam_dir) = steam_install_dir() {
        let steam = steam_dir.join("steam.exe");
        let mut cmd = Command::new(&steam);
        cmd.args(["-applaunch", "730", "-insecure", "-novid"]);
        cmd.current_dir(&steam_dir);
        cmd.creation_flags(0x08000000);
        if let Ok(_) = cmd.spawn() {
            return Ok(());
        }
    }

    if let Some(cs2_exe) = find_cs2_exe_path() {
        if let Some(parent) = cs2_exe.parent() {
            let mut cmd = Command::new(&cs2_exe);
            cmd.args(["-insecure", "-novid"]);
            cmd.current_dir(parent);
            cmd.creation_flags(0x08000000);
            cmd.spawn()
                .map(|_| ())
                .map_err(|e| LauncherError::System(format!("failed to start cs2.exe: {e}")))?;
            return Ok(());
        }
    }

    Err(LauncherError::System("could not find Steam or cs2.exe to launch CS2".to_string()))
}

#[cfg(not(windows))]
pub fn launch_cs2() -> Result<(), LauncherError> {
    Ok(())
}

#[cfg(windows)]
pub fn inject_dll_into_process(pid: u32, dll_path: &Path) -> Result<(), LauncherError> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_TIMEOUT},
        System::{
            Threading::{
                OpenProcess, WaitForSingleObject, GetExitCodeThread,
                PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION,
                PROCESS_VM_WRITE, PROCESS_VM_READ,
            },
            Memory::{
                VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RESERVE, MEM_RELEASE, PAGE_READWRITE,
            },
            Diagnostics::Debug::WriteProcessMemory,
            LibraryLoader::{GetModuleHandleW, GetModuleHandleExW, GetModuleFileNameW, GetProcAddress,
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT},
        },
    };

    if !dll_path.exists() {
        return Err(LauncherError::Io(format!("dll not found: {}", dll_path.display())));
    }
    if let Some(name) = dll_path.file_name().and_then(|name| name.to_str()) {
        if process_module_base(pid, name)?.is_some() {
            return Err(LauncherError::Validation("CS2 payload is already loaded; close CS2 completely before loading again".into()));
        }
    }

    let dll_str = dll_path
        .to_str()
        .ok_or_else(|| LauncherError::Validation("invalid dll path string".to_string()))?;
    let wide_path = wide_null(dll_str);
    let buffer_size = wide_path.len() * std::mem::size_of::<u16>();

    type CreateRemoteThreadFn = unsafe extern "system" fn(
        HANDLE,
        *const std::ffi::c_void,
        usize,
        Option<unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>,
        *mut std::ffi::c_void,
        u32,
        *mut u32,
    ) -> HANDLE;

    unsafe {
        let process = OpenProcess(
            PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ,
            0,
            pid,
        );
        if process.is_null() {
            return Err(LauncherError::System(format!("failed to open cs2.exe (PID {pid}): {}", std::io::Error::last_os_error())));
        }

        let remote_mem = VirtualAllocEx(
            process,
            std::ptr::null_mut(),
            buffer_size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_mem.is_null() {
            let error = std::io::Error::last_os_error();
            CloseHandle(process);
            return Err(LauncherError::System(format!("VirtualAllocEx failed in cs2.exe: {error}")));
        }

        let mut written = 0;
        let write_ok = WriteProcessMemory(
            process,
            remote_mem,
            wide_path.as_ptr() as *const _,
            buffer_size,
            &mut written,
        );
        if write_ok == 0 || written != buffer_size {
            let error = std::io::Error::last_os_error();
            VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(process);
            return Err(LauncherError::System(format!("WriteProcessMemory wrote {written}/{buffer_size} bytes in cs2.exe: {error}")));
        }

        let k32_name = wide_null("kernel32.dll");
        let k32 = GetModuleHandleW(k32_name.as_ptr());
        if k32.is_null() {
            VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(process);
            return Err(LauncherError::System("failed to resolve kernel32.dll".to_string()));
        }

        let load_lib = GetProcAddress(k32, b"LoadLibraryW\0".as_ptr());
        if load_lib.is_none() {
            VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(process);
            return Err(LauncherError::System("failed to resolve LoadLibraryW".to_string()));
        }

        let create_remote = GetProcAddress(k32, b"CreateRemoteThread\0".as_ptr());
        if create_remote.is_none() {
            VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(process);
            return Err(LauncherError::System("failed to resolve CreateRemoteThread".to_string()));
        }

        // GetProcAddress may resolve a kernel32 forwarder into KernelBase. Use the
        // actual owner module's RVA and target base, never a local process VA.
        let local_address = load_lib.unwrap() as *const () as usize;
        let mut owner = std::ptr::null_mut();
        let mut owner_path = [0u16; 32768];
        let owner_ok = GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            local_address as *const u16, &mut owner);
        let path_length = if owner_ok != 0 { GetModuleFileNameW(owner, owner_path.as_mut_ptr(), owner_path.len() as u32) as usize } else { 0 };
        let resolve_remote = || -> Result<usize, LauncherError> {
            if path_length == 0 || path_length >= owner_path.len() {
                return Err(LauncherError::System("could not resolve the owner module of LoadLibraryW".into()));
            }
            let path = PathBuf::from(String::from_utf16_lossy(&owner_path[..path_length]));
            let name = path.file_name().and_then(|name| name.to_str())
                .ok_or_else(|| LauncherError::System("invalid loader module filename".into()))?;
            let remote_base = process_module_base(pid, name)?
                .ok_or_else(|| LauncherError::System(format!("{name} is not loaded in cs2.exe")))?;
            let rva = local_address.checked_sub(owner as usize)
                .ok_or_else(|| LauncherError::System("invalid LoadLibraryW RVA".into()))?;
            remote_base.checked_add(rva).ok_or_else(|| LauncherError::System("loader address overflow".into()))
        };
        let remote_address = match resolve_remote() {
            Ok(address) => address,
            Err(error) => {
                VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
                CloseHandle(process);
                return Err(error);
            }
        };
        let thread_proc: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 = std::mem::transmute(remote_address);

        let create_thread_fn: CreateRemoteThreadFn =
            std::mem::transmute(create_remote.unwrap());

        let mut thread_id = 0;
        let thread = create_thread_fn(
            process,
            std::ptr::null(),
            0,
            Some(thread_proc),
            remote_mem,
            0,
            &mut thread_id,
        );
        if thread.is_null() {
            let error = std::io::Error::last_os_error();
            VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(process);
            return Err(LauncherError::System(format!("CreateRemoteThread failed in cs2.exe: {error}")));
        }

        let wait = WaitForSingleObject(thread, 15000);
        if wait != WAIT_OBJECT_0 {
            let error = std::io::Error::last_os_error();
            // The loader may still be reading its argument. Transfer ownership to
            // a cleanup worker; never free the buffer while the thread can use it.
            let (process_id, thread_id, allocation) = (process as usize, thread as usize, remote_mem as usize);
            let cleanup = std::thread::Builder::new().name("cs2-loader-cleanup".into()).spawn(move || {
                let process = process_id as HANDLE;
                let thread = thread_id as HANDLE;
                if WaitForSingleObject(thread, u32::MAX) == WAIT_OBJECT_0 {
                    VirtualFreeEx(process, allocation as *mut _, 0, MEM_RELEASE);
                }
                CloseHandle(thread);
                CloseHandle(process);
            });
            if cleanup.is_err() {
                // On worker creation failure the argument stays allocated until
                // target process exit, which is safer than a use-after-free.
                CloseHandle(thread);
                CloseHandle(process);
            }
            return Err(LauncherError::System(if wait == WAIT_TIMEOUT {
                "timed out waiting for the CS2 DLL loader; close CS2 completely before retrying".into()
            } else if wait == WAIT_FAILED {
                format!("waiting for the CS2 DLL loader failed: {error}")
            } else { format!("unexpected CS2 loader wait result: {wait:#X}") }));
        }
        let mut exit_code = 0u32;
        let exit_ok = GetExitCodeThread(thread, &mut exit_code);
        let exit_error = std::io::Error::last_os_error();
        CloseHandle(thread);
        VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
        CloseHandle(process);

        if exit_ok == 0 {
            return Err(LauncherError::System(format!("GetExitCodeThread failed: {exit_error}")));
        }
        // A thread exit code is only 32 bits; it cannot prove that an x64
        // HMODULE was returned. Confirm that the requested module was mapped.
        let loaded = dll_path.file_name().and_then(|name| name.to_str())
            .map(|name| process_module_base(pid, name)).transpose()?.flatten().is_some();
        if !loaded {
            return Err(LauncherError::System(format!(
                "LoadLibraryW returned error in cs2.exe (exit code: {exit_code:#X})"
            )));
        }
    }

    Ok(())
}

#[cfg(not(windows))]
pub fn inject_dll_into_process(_pid: u32, _dll_path: &Path) -> Result<(), LauncherError> {
    Ok(())
}

#[cfg(windows)]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
