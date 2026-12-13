//! Native LoadLibrary injector adapted from FemboyLose-main/injector/main.cpp.
//! The host is x64; CS:GO is x86. Resolve exports in the actual target instead
//! of reusing the x64 host's GetProcAddress result.
//! PE layouts and forwarder rules: Microsoft PE Format specification.
//! https://learn.microsoft.com/windows/win32/debug/pe-format
//! https://learn.microsoft.com/windows/win32/api/tlhelp32/nf-tlhelp32-createtoolhelp32snapshot
use crate::error::LauncherError;
use std::{ffi::c_void, mem::{size_of, MaybeUninit}, path::Path, process::{Command, Child}};
use std::os::windows::process::CommandExt;
use crate::payload_compat::PayloadReservation;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HMODULE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Diagnostics::{
            Debug::{ReadProcessMemory, WriteProcessMemory, IMAGE_NT_HEADERS32, IMAGE_NT_OPTIONAL_HDR32_MAGIC},
            ToolHelp::{CreateToolhelp32Snapshot, Module32FirstW, Module32NextW,
                Process32FirstW, Process32NextW, MODULEENTRY32W, PROCESSENTRY32W,
                Thread32First, Thread32Next, THREADENTRY32, TH32CS_SNAPTHREAD,
                TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS},
        },
        Memory::{VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RESERVE, MEM_RELEASE, PAGE_READWRITE},
        ProcessStatus::{K32EnumProcessModulesEx, K32GetModuleBaseNameW, K32GetModuleInformation, LIST_MODULES_32BIT, MODULEINFO},
        SystemInformation::IMAGE_FILE_MACHINE_I386,
        SystemServices::{IMAGE_DOS_HEADER, IMAGE_EXPORT_DIRECTORY},
        Threading::{OpenProcess, CreateRemoteThread, GetExitCodeThread, IsWow64Process2,
            ResumeThread, TerminateThread, CREATE_SUSPENDED, OpenThread, GetProcessIdOfThread,
            THREAD_SUSPEND_RESUME, THREAD_QUERY_LIMITED_INFORMATION,
            WaitForSingleObject, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
            PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, PROCESS_SYNCHRONIZE},
    },
};

fn failure(operation: &str) -> LauncherError {
    LauncherError::System(format!("{operation}: {}", std::io::Error::last_os_error()))
}
fn invalid(message: impl Into<String>) -> LauncherError { LauncherError::Validation(message.into()) }

pub(crate) struct Process(pub(crate) HANDLE);
// HANDLE is an opaque kernel object, not memory belonging to the caller thread.
unsafe impl Send for Process {}
unsafe impl Sync for Process {}
impl Drop for Process { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }
impl Process {
    pub fn open(pid: u32) -> Result<Self, LauncherError> {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_INFORMATION, 0, pid) };
        if handle.is_null() { return Err(failure("OpenProcess for game lifetime")); }
        Ok(Self(handle))
    }
    pub fn exited(&self) -> Result<bool, LauncherError> {
        match unsafe { WaitForSingleObject(self.0, 0) } {
            WAIT_OBJECT_0 => Ok(true), WAIT_TIMEOUT => Ok(false), _ => Err(failure("WaitForSingleObject(game)")),
        }
    }

    pub(crate) fn read_target(pid: u32) -> Result<Self, LauncherError> {
        let raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_SYNCHRONIZE, 0, pid) };
        if raw.is_null() { return Err(failure("OpenProcess(x86 target inspection)")); }
        let process = Self(raw);
        process.require_x86()?;
        Ok(process)
    }

    pub(crate) fn require_x86(&self) -> Result<(), LauncherError> {
        if self.exited()? { return Err(invalid("CS:GO has exited; start the game again before loading")); }
        let mut machine = 0;
        let mut native_machine = 0;
        if unsafe { IsWow64Process2(self.0, &mut machine, &mut native_machine) } == 0 { return Err(failure("IsWow64Process2")); }
        if machine != IMAGE_FILE_MACHINE_I386 { return Err(invalid("The CS:GO target must be an x86 process; no DLL was loaded")); }
        Ok(())
    }
}

pub fn find_csgo_pid() -> Result<Option<u32>, LauncherError> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE { return Err(failure("CreateToolhelp32Snapshot(processes)")); }
    let snapshot = Process(raw);
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut success = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while success != 0 {
        let end = entry.szExeFile.iter().position(|value| *value == 0).unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("csgo.exe") {
            return Ok(Some(entry.th32ProcessID));
        }
        success = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    if std::io::Error::last_os_error().raw_os_error() != Some(18) {
        return Err(failure("Process32FirstW/Process32NextW"));
    }
    Ok(None)
}

#[derive(Clone, Copy)]
pub(crate) struct Module { pub(crate) base: usize, pub(crate) size: usize }
fn module(pid: u32, name: &str) -> Result<Option<Module>, LauncherError> {
    let process = Process::read_target(pid)?;
    match module_psapi(&process, name) {
        Ok(value) => Ok(value),
        Err(first) => module_snapshot(pid, name).map_err(|second|
            LauncherError::System(format!("x86 module inspection failed: {first}; fallback: {second}"))),
    }
}

fn module_psapi(process: &Process, name: &str) -> Result<Option<Module>, LauncherError> {
    let mut last = String::new();
    for _ in 0..40 {
        if process.exited()? { return Err(invalid("CS:GO exited during module inspection")); }
        let mut modules: Vec<HMODULE> = vec![std::ptr::null_mut(); 4096];
        let mut needed = 0;
        let capacity = (modules.len() * size_of::<HMODULE>()) as u32;
        if unsafe { K32EnumProcessModulesEx(process.0, modules.as_mut_ptr(), capacity, &mut needed, LIST_MODULES_32BIT) } == 0 {
            let error = std::io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(24 | 299)) { return Err(LauncherError::System(format!("EnumProcessModulesEx: {error}"))); }
            last = error.to_string();
            std::thread::sleep(std::time::Duration::from_millis(25));
            continue;
        }
        if needed > capacity { return Err(invalid("Target module list exceeds the inspection limit")); }
        let mut incomplete = false;
        let mut loader_ready = false;
        for handle in modules.into_iter().take(needed as usize / size_of::<HMODULE>()) {
            if handle as usize > u32::MAX as usize { continue; }
            let mut filename = [0u16; 512];
            let length = unsafe { K32GetModuleBaseNameW(process.0, handle, filename.as_mut_ptr(), filename.len() as u32) };
            if length == 0 { incomplete = true; continue; }
            let module_name = String::from_utf16_lossy(&filename[..length as usize]);
            loader_ready |= module_name.eq_ignore_ascii_case("kernel32.dll");
            if !module_name.eq_ignore_ascii_case(name) { continue; }
            let mut info: MODULEINFO = unsafe { std::mem::zeroed() };
            if unsafe { K32GetModuleInformation(process.0, handle, &mut info, size_of::<MODULEINFO>() as u32) } == 0 {
                return Err(failure("GetModuleInformation"));
            }
            return Ok(Some(Module { base: info.lpBaseOfDll as usize, size: info.SizeOfImage as usize }));
        }
        if needed != 0 && !incomplete && loader_ready { return Ok(None); }
        last = "the target loader has not initialized its x86 module list".into();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Err(LauncherError::System(format!("x86 loader did not become ready: {last}")))
}

fn module_snapshot(pid: u32, name: &str) -> Result<Option<Module>, LauncherError> {
    // TH32CS_SNAPMODULE32 selects the WOW64 module set from an x64 caller.
    let mut raw = INVALID_HANDLE_VALUE;
    for _ in 0..20 {
        raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        if raw != INVALID_HANDLE_VALUE { break; }
        if !matches!(std::io::Error::last_os_error().raw_os_error(), Some(24 | 299)) {
            return Err(failure("CreateToolhelp32Snapshot(WOW64 modules)"));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if raw == INVALID_HANDLE_VALUE { return Err(failure("CreateToolhelp32Snapshot(WOW64 modules)")); }
    let snapshot = Process(raw);
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<MODULEENTRY32W>() as u32;
    let mut success = unsafe { Module32FirstW(snapshot.0, &mut entry) };
    while success != 0 {
        let end = entry.szModule.iter().position(|value| *value == 0).unwrap_or(entry.szModule.len());
        if entry.modBaseAddr as usize <= u32::MAX as usize
            && String::from_utf16_lossy(&entry.szModule[..end]).eq_ignore_ascii_case(name) {
            return Ok(Some(Module { base: entry.modBaseAddr as usize, size: entry.modBaseSize as usize }));
        }
        success = unsafe { Module32NextW(snapshot.0, &mut entry) };
    }
    if std::io::Error::last_os_error().raw_os_error() != Some(18) {
        return Err(failure("Module32FirstW/Module32NextW"));
    }
    Ok(None)
}

impl Module {
    fn address(&self, rva: usize, length: usize) -> Result<usize, LauncherError> {
        if rva.checked_add(length).is_none_or(|end| end > self.size) {
            return Err(invalid("PE data exceeds the target module"));
        }
        self.base.checked_add(rva).ok_or_else(|| invalid("PE address overflow"))
    }
    fn read<T: Copy>(&self, process: HANDLE, rva: usize) -> Result<T, LauncherError> {
        let address = self.address(rva, size_of::<T>())?;
        let mut result = MaybeUninit::<T>::uninit();
        let mut count = 0;
        if unsafe { ReadProcessMemory(process, address as *const _, result.as_mut_ptr().cast(), size_of::<T>(), &mut count) } == 0 {
            return Err(failure("ReadProcessMemory(PE)"));
        }
        if count != size_of::<T>() { return Err(invalid("Incomplete target PE read")); }
        Ok(unsafe { result.assume_init() })
    }
    fn string(&self, process: HANDLE, rva: u32) -> Result<String, LauncherError> {
        let mut bytes = Vec::new();
        for index in 0..512 {
            let byte: u8 = self.read(process, rva as usize + index)?;
            if byte == 0 { return String::from_utf8(bytes).map_err(|_| invalid("Non-ASCII export name")); }
            bytes.push(byte);
        }
        Err(invalid("Unterminated PE export name"))
    }
}

fn resolve_export(process: HANDLE, pid: u32, dll: &str, symbol: &str, depth: u8) -> Result<usize, LauncherError> {
    if depth > 8 { return Err(invalid("PE export forwarding cycle")); }
    let image = module(pid, dll)?.ok_or_else(|| invalid(format!("{dll} is not loaded in the x86 target")))?;
    let dos: IMAGE_DOS_HEADER = image.read(process, 0)?;
    if dos.e_magic != 0x5A4D || dos.e_lfanew < 0 { return Err(invalid("Invalid target DOS header")); }
    let nt: IMAGE_NT_HEADERS32 = image.read(process, dos.e_lfanew as usize)?;
    if nt.Signature != 0x4550 || nt.FileHeader.Machine != IMAGE_FILE_MACHINE_I386
        || nt.OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR32_MAGIC || nt.OptionalHeader.NumberOfRvaAndSizes == 0 {
        return Err(invalid("CS:GO injection requires a valid x86 PE32 image"));
    }
    let directory = nt.OptionalHeader.DataDirectory[0];
    if directory.VirtualAddress == 0 || directory.Size < size_of::<IMAGE_EXPORT_DIRECTORY>() as u32 {
        return Err(invalid("Target module has no export directory"));
    }
    image.address(directory.VirtualAddress as usize, directory.Size as usize)?;
    let exports: IMAGE_EXPORT_DIRECTORY = image.read(process, directory.VirtualAddress as usize)?;
    if exports.NumberOfFunctions > 65536 || exports.NumberOfNames > 65536 {
        return Err(invalid("Invalid target export table size"));
    }
    image.address(exports.AddressOfFunctions as usize, exports.NumberOfFunctions as usize * 4)?;
    image.address(exports.AddressOfNames as usize, exports.NumberOfNames as usize * 4)?;
    image.address(exports.AddressOfNameOrdinals as usize, exports.NumberOfNames as usize * 2)?;
    let index = if let Some(ordinal) = symbol.strip_prefix('#') {
        ordinal.parse::<u32>().ok().and_then(|ordinal| ordinal.checked_sub(exports.Base))
    } else {
        let mut found = None;
        for index in 0..exports.NumberOfNames as usize {
            let name_rva: u32 = image.read(process, exports.AddressOfNames as usize + index * 4)?;
            if image.string(process, name_rva)? == symbol {
                let ordinal: u16 = image.read(process, exports.AddressOfNameOrdinals as usize + index * 2)?;
                found = Some(u32::from(ordinal)); break;
            }
        }
        found
    }.filter(|index| *index < exports.NumberOfFunctions)
        .ok_or_else(|| invalid(format!("Missing x86 export {dll}!{symbol}")))?;
    let function: u32 = image.read(process, exports.AddressOfFunctions as usize + index as usize * 4)?;
    if function == 0 { return Err(invalid("Null target export")); }
    if (directory.VirtualAddress..directory.VirtualAddress + directory.Size).contains(&function) {
        let forwarder = image.string(process, function)?;
        let (dll, name) = forwarder.rsplit_once('.').ok_or_else(|| invalid("Invalid export forwarder"))?;
        return resolve_export(process, pid, &format!("{dll}.dll"), name, depth + 1);
    }
    image.address(function as usize, 1)
}

pub fn modules_ready(pid: u32) -> Result<bool, LauncherError> {
    Ok(module(pid, "serverbrowser.dll")?.is_some())
}

pub fn already_loaded(pid: u32) -> Result<bool, LauncherError> {
    Ok(module(pid, "neverlose.dll")?.is_some())
}

pub fn inject_neverlose(pid: u32, path: &Path, reservation: PayloadReservation) -> Result<(), LauncherError> {
    crate::payload_compat::verify_wrapper(path)?;
    reservation.validate(pid)?;
    inject_prepared(pid, path, Some(reservation))
}

/// Spawn with the primary thread stopped, reserve the payload range, then resume
/// that exact, sole initial thread. Existing user processes never enter this path.
pub fn spawn_reserved(command: &mut Command, extra_flags: u32) -> Result<(Child, PayloadReservation), LauncherError> {
    let mut child = command.creation_flags(CREATE_SUSPENDED | extra_flags).spawn()?;
    let result = (|| {
        let reservation = PayloadReservation::reserve(child.id())?;
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if raw == INVALID_HANDLE_VALUE { return Err(failure("CreateToolhelp32Snapshot(initial game thread)")); }
        let snapshot = Process(raw);
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut threads = Vec::new();
        let mut found = unsafe { Thread32First(snapshot.0, &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == child.id() { threads.push(entry.th32ThreadID); }
            found = unsafe { Thread32Next(snapshot.0, &mut entry) };
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(18) { return Err(failure("Thread32First/Thread32Next")); }
        if threads.len() != 1 { return Err(invalid(format!("Expected one initial suspended game thread, found {}", threads.len()))); }
        let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION, 0, threads[0]) };
        if raw.is_null() { return Err(failure("OpenThread(initial game thread)")); }
        let thread = Process(raw);
        if unsafe { GetProcessIdOfThread(thread.0) } != child.id() { return Err(invalid("The initial thread no longer belongs to the new game process")); }
        let previous = unsafe { ResumeThread(thread.0) };
        if previous == u32::MAX { return Err(failure("ResumeThread(initial game thread)")); }
        if previous != 1 { return Err(invalid(format!("Unexpected initial game suspend count {previous}"))); }
        Ok(reservation)
    })();
    match result {
        Ok(reservation) => Ok((child, reservation)),
        Err(error) => { let _ = child.kill(); let _ = child.wait(); Err(error) },
    }
}

#[cfg(test)]
fn inject(pid: u32, path: &Path) -> Result<(), LauncherError> {
    inject_prepared(pid, path, None)
}

fn inject_prepared(pid: u32, path: &Path, mut payload: Option<PayloadReservation>) -> Result<(), LauncherError> {
    if !path.is_absolute() || !path.is_file() { return Err(invalid("DLL path must be an existing absolute file")); }
    let filename = path.file_name().and_then(|value| value.to_str()).ok_or_else(|| invalid("Invalid DLL filename"))?;
    if module(pid, filename)?.is_some() { return Err(invalid("Neverlose is already loaded; close CS:GO completely before loading again")); }
    let raw = unsafe { OpenProcess(PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION
        | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() { return Err(failure("OpenProcess(CS:GO injector)")); }
    let process = Process(raw);
    process.require_x86()?;
    let address = resolve_export(process.0, pid, "kernel32.dll", "LoadLibraryW", 0)?;
    let wide: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).chain(Some(0)).collect();
    let length = wide.len() * 2;
    let memory = unsafe { VirtualAllocEx(process.0, std::ptr::null(), length, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    if memory.is_null() { return Err(failure("VirtualAllocEx(CS:GO DLL path)")); }
    let release = || unsafe { VirtualFreeEx(process.0, memory, 0, MEM_RELEASE); };
    if (memory as usize).checked_add(length).is_none_or(|end| end > u32::MAX as usize) {
        release(); return Err(invalid("DLL argument is outside the x86 address space"));
    }
    let mut written = 0;
    if unsafe { WriteProcessMemory(process.0, memory, wide.as_ptr().cast(), length, &mut written) } == 0 || written != length {
        let error = failure("WriteProcessMemory(CS:GO DLL path)"); release(); return Err(error);
    }
    let entry: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { std::mem::transmute(address) };
    let raw_thread = unsafe { CreateRemoteThread(process.0, std::ptr::null(), 0, Some(entry), memory, CREATE_SUSPENDED, std::ptr::null_mut()) };
    if raw_thread.is_null() { let error = failure("CreateRemoteThread(CS:GO)"); release(); return Err(error); }
    let thread = Process(raw_thread);
    // Keep the fixed range allocated throughout loader execution. The inspected
    // wrapper accepts this exact owned COMMIT/PRIVATE/RWX region and writes its
    // dump there; no release/reallocation race or DLL patch is needed.
    if let Some(reserved) = payload.as_mut() {
        if let Err(error) = reserved.commit(pid) {
            // This thread has never executed user code or acquired loader locks.
            if unsafe { TerminateThread(thread.0, 1) } != 0 { release(); }
            return Err(error);
        }
    }
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        let error = failure("ResumeThread(CS:GO loader)");
        if unsafe { TerminateThread(thread.0, 1) } != 0 { release(); }
        else if let Some(reserved) = payload.as_mut() { reserved.handoff(); }
        return Err(error);
    }
    if let Some(reserved) = payload.as_mut() { reserved.handoff(); }
    let wait = unsafe { WaitForSingleObject(thread.0, 15000) };
    if wait != WAIT_OBJECT_0 {
        let error = if wait == WAIT_TIMEOUT { invalid("CS:GO DLL load timed out; close the game before retrying") }
            else { failure("WaitForSingleObject(CS:GO loader)") };
        // The argument belongs to the remote thread until it exits.
        let allocation = memory as usize;
        let _ = std::thread::Builder::new().name("csgo-loader-cleanup".into()).spawn(move || {
            if unsafe { WaitForSingleObject(thread.0, u32::MAX) } == WAIT_OBJECT_0 {
                unsafe { VirtualFreeEx(process.0, allocation as *mut _, 0, MEM_RELEASE); }
            }
            drop(thread); drop(process);
        });
        // On spawn failure the OS reclaims the allocation when the target exits.
        return Err(error);
    }
    let mut code = 0;
    let success = unsafe { GetExitCodeThread(thread.0, &mut code) };
    let error = if success == 0 { Some(failure("GetExitCodeThread(CS:GO)")) } else { None };
    release();
    if let Some(error) = error { return Err(error); }
    if code == 0 || module(pid, filename)?.is_none() {
        return Err(LauncherError::System(format!("CS:GO LoadLibraryW failed (thread result {code:#X}); DLL mapping was not confirmed")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    #[test]
    #[ignore = "requires NL_TEST_X86_HOST and NL_TEST_X86_DLL; run explicitly with --ignored"]
    fn wow64_fixture_loads_requested_dll() {
        let host = std::env::var_os("NL_TEST_X86_HOST").expect("NL_TEST_X86_HOST is required");
        let dll = std::env::var_os("NL_TEST_X86_DLL").expect("NL_TEST_X86_DLL is required");
        struct Child(std::process::Child);
        impl Drop for Child { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
        let child = Child(std::process::Command::new(host).creation_flags(0x08000000).spawn().unwrap());
        // Start inspection immediately, including the target loader startup race.
        inject(child.0.id(), Path::new(&dll)).unwrap();
        assert!(module(child.0.id(), Path::new(&dll).file_name().unwrap().to_str().unwrap()).unwrap().is_some());
        assert!(inject(child.0.id(), Path::new(&dll)).is_err());
        let process = Process::read_target(child.0.id()).unwrap();
        assert!(module_psapi(&process, "kernel32.dll").unwrap().is_some());
        assert!(module_snapshot(child.0.id(), "kernel32.dll").unwrap().is_some());
        crate::payload_compat::require_payload_free(&process).unwrap();
        // A conflict must be rejected before DLL entry; never release memory
        // belonging to the game. This allocation belongs to our test only.
        let writable = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_READ, 0, child.0.id()) };
        assert!(!writable.is_null());
        let writable = Process(writable);
        let owned = unsafe { VirtualAllocEx(writable.0,
            crate::payload_compat::PAYLOAD_BASE as *const _, crate::payload_compat::PAYLOAD_SIZE,
            MEM_RESERVE, PAGE_READWRITE) };
        assert!(!owned.is_null());
        assert!(crate::payload_compat::require_payload_free(&process).is_err());
        assert_ne!(unsafe { VirtualFreeEx(writable.0, owned, 0, MEM_RELEASE) }, 0);
        crate::payload_compat::require_payload_free(&process).unwrap();
        drop(writable);
        drop(process);
        drop(child);
    }

    #[test]
    #[ignore = "requires NL_TEST_X86_HOST and NL_TEST_X86_ADOPT_DLL"]
    fn suspended_start_protects_the_range_and_wrapper_adopts_it() {
        use std::{io::{BufRead, BufReader}, process::Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let host = std::env::var_os("NL_TEST_X86_HOST").expect("NL_TEST_X86_HOST is required");
        let dll = std::env::var_os("NL_TEST_X86_ADOPT_DLL").expect("NL_TEST_X86_ADOPT_DLL is required");
        struct OwnedChild(Child);
        impl Drop for OwnedChild { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
        let mut baseline = OwnedChild(Command::new(&host).arg("--claim-fixed-range")
            .stdout(Stdio::piped()).creation_flags(CREATE_NO_WINDOW).spawn().unwrap());
        let mut line = String::new();
        BufReader::new(baseline.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "claimed");
        assert!(PayloadReservation::reserve(baseline.0.id()).is_err());
        drop(baseline);

        let mut command = Command::new(host);
        command.arg("--claim-fixed-range").stdout(Stdio::piped());
        let (child, reservation) = spawn_reserved(&mut command, CREATE_NO_WINDOW).unwrap();
        let mut child = OwnedChild(child);
        line.clear();
        BufReader::new(child.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "blocked");
        reservation.validate(child.0.id()).unwrap();
        // Cancellation before any loader code runs releases only our reserve.
        drop(reservation);
        let inspection = Process::read_target(child.0.id()).unwrap();
        crate::payload_compat::require_payload_free(&inspection).unwrap();
        let reservation = PayloadReservation::reserve(child.0.id()).unwrap();
        inject_prepared(child.0.id(), Path::new(&dll), Some(reservation)).unwrap();
        assert!(module(child.0.id(), "adopt.dll").unwrap().is_some());
        for (address, expected) in [(crate::payload_compat::PAYLOAD_BASE, 0x4Eu8),
            (crate::payload_compat::PAYLOAD_BASE + crate::payload_compat::PAYLOAD_SIZE - 1, 0x4Cu8)] {
            let mut actual = 0u8;
            let mut count = 0;
            assert_ne!(unsafe { ReadProcessMemory(inspection.0, address as *const _,
                (&mut actual as *mut u8).cast(), 1, &mut count) }, 0);
            assert_eq!(count, 1);
            assert_eq!(actual, expected);
        }
    }
}
