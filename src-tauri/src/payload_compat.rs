//! Address reservation for the inspected wrapper, held before the game starts.
//! Profile: GitHub v1 neverlose.dll SHA256 below. Disassembly at original image
//! RVA 0x3FA7 calls NtAllocateVirtualMemory, then RVAs 0x3FCC..0x405B accept an
//! existing MEM_PRIVATE/COMMIT/RWX allocation at the exact base and full size.
//! The embedded BINARY resource is 0x3501000 bytes. Another build must be checked.
use crate::{error::LauncherError, injector::Process};
use sha2::{Digest, Sha256};
use std::{mem::size_of, path::Path};
use windows_sys::Win32::System::{
    Memory::{VirtualAllocEx, VirtualFreeEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION,
        MEM_FREE, MEM_PRIVATE, MEM_RESERVE, MEM_COMMIT, MEM_RELEASE, PAGE_NOACCESS, PAGE_EXECUTE_READWRITE},
    Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_SYNCHRONIZE},
};

pub(crate) const WRAPPER_SHA256: &str = "05b251487db511791893a6a5bc47a98c5e54a88b303bb0ce134c30c1cc6c1215";
pub(crate) const WRAPPER_SIZE: u64 = 55_753_216;
pub(crate) const PAYLOAD_BASE: usize = 0x412A0000;
pub(crate) const PAYLOAD_SIZE: usize = 0x3501000;

fn invalid(message: impl Into<String>) -> LauncherError { LauncherError::Validation(message.into()) }
fn failure(operation: &str) -> LauncherError { LauncherError::System(format!("{operation}: {}", std::io::Error::last_os_error())) }

fn region(process: &Process, at: usize) -> Result<MEMORY_BASIC_INFORMATION, LauncherError> {
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { VirtualQueryEx(process.0, at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return Err(failure("VirtualQueryEx(payload reservation)"));
    }
    Ok(info)
}

pub(crate) fn require_payload_free(process: &Process) -> Result<(), LauncherError> {
    let mut cursor = PAYLOAD_BASE;
    let end = PAYLOAD_BASE + PAYLOAD_SIZE;
    while cursor < end {
        let info = region(process, cursor)?;
        if info.State != MEM_FREE {
            return Err(invalid(format!("CS:GO already uses the Neverlose range at {cursor:#X} (allocation {:#X}). Exit CS:GO completely, then let this launcher start it. The range must be reserved before the game initializes; no DLL was loaded.", info.AllocationBase as usize)));
        }
        let next = (info.BaseAddress as usize).checked_add(info.RegionSize).ok_or_else(|| invalid("Memory region overflow"))?;
        if next <= cursor { return Err(invalid("Invalid memory region size")); }
        cursor = next;
    }
    Ok(())
}

/// Owns only the allocation created by reserve(). No foreign memory is adopted.
pub(crate) struct PayloadReservation {
    process: Process,
    pid: u32,
    committed: bool,
    transferred: bool,
}

impl PayloadReservation {
    pub fn reserve(pid: u32) -> Result<Self, LauncherError> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() { return Err(failure("OpenProcess(payload reservation)")); }
        let process = Process(handle);
        process.require_x86()?;
        require_payload_free(&process)?;
        let allocation = unsafe { VirtualAllocEx(process.0, PAYLOAD_BASE as *const _, PAYLOAD_SIZE, MEM_RESERVE, PAGE_NOACCESS) };
        if allocation.is_null() { return Err(failure("VirtualAllocEx(reserve Neverlose range before startup)")); }
        if allocation as usize != PAYLOAD_BASE {
            unsafe { VirtualFreeEx(process.0, allocation, 0, MEM_RELEASE); }
            return Err(invalid("Windows returned an unexpected reservation address"));
        }
        Ok(Self { process, pid, committed: false, transferred: false })
    }

    pub fn validate(&self, pid: u32) -> Result<(), LauncherError> {
        if self.pid != pid || self.process.exited()? { return Err(invalid("The payload reservation does not belong to this live process")); }
        let info = region(&self.process, PAYLOAD_BASE)?;
        let expected = if self.committed { MEM_COMMIT } else { MEM_RESERVE };
        if info.BaseAddress as usize != PAYLOAD_BASE || info.AllocationBase as usize != PAYLOAD_BASE
            || info.RegionSize < PAYLOAD_SIZE || info.State != expected || info.Type != MEM_PRIVATE {
            return Err(invalid("The owned payload reservation changed before loading"));
        }
        Ok(())
    }

    pub fn commit(&mut self, pid: u32) -> Result<(), LauncherError> {
        self.validate(pid)?;
        let address = unsafe { VirtualAllocEx(self.process.0, PAYLOAD_BASE as *const _, PAYLOAD_SIZE, MEM_COMMIT, PAGE_EXECUTE_READWRITE) };
        if address.is_null() { return Err(failure("VirtualAllocEx(commit owned payload range)")); }
        if address as usize != PAYLOAD_BASE { return Err(invalid("Unexpected committed payload address")); }
        self.committed = true;
        self.validate(pid)?;
        if region(&self.process, PAYLOAD_BASE)?.Protect != PAGE_EXECUTE_READWRITE {
            return Err(invalid("The owned payload allocation does not match the wrapper's adoption contract"));
        }
        Ok(())
    }

    /// Once the loader can execute, its worker may still be writing this image.
    /// Keep it until process exit, including timeout/cancellation/error paths.
    pub fn handoff(&mut self) {
        debug_assert!(self.committed);
        self.transferred = true;
    }
}

impl Drop for PayloadReservation {
    fn drop(&mut self) {
        if !self.transferred {
            unsafe { VirtualFreeEx(self.process.0, PAYLOAD_BASE as *mut _, 0, MEM_RELEASE); }
        }
    }
}

pub(crate) fn verify_wrapper(path: &Path) -> Result<(), LauncherError> {
    if std::fs::metadata(path)?.len() != WRAPPER_SIZE { return Err(invalid("Unsupported Neverlose DLL size")); }
    let bytes = std::fs::read(path)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    if hash != WRAPPER_SHA256 {
        return Err(invalid(format!("Unsupported Neverlose DLL build {hash}; its address-reservation contract must be revalidated")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires NL_TEST_NEVERLOSE_DLL; read-only validation of the real wrapper"]
    fn inspected_wrapper_has_the_verified_adoption_contract() {
        let path = std::env::var_os("NL_TEST_NEVERLOSE_DLL").expect("NL_TEST_NEVERLOSE_DLL is required");
        verify_wrapper(Path::new(&path)).unwrap();
        let bytes = std::fs::read(path).unwrap();
        // File offsets, not runtime VAs. .text RVA 0x1000 has raw offset 0x400.
        assert_eq!(&bytes[0x33a7..0x33ae], &[0x6a, 0x40, 0x68, 0x00, 0x30, 0x10, 0x00]);
        assert_eq!(&bytes[0x3417..0x3429], &[0x39,0x7d,0xe0,0x0f,0x85,0xca,0,0,0,0x39,0x7d,0xe4,0x0f,0x85,0xc1,0,0,0]);
    }
}
