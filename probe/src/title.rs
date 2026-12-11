//! Find the mapped title image, the same way the first-person mod does: walk this process's
//! memory for a PE header whose timestamp and size-of-image are the Xbox 1.0.2.1 build's.

use std::ffi::c_void;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub const TITLE_MACHINE: u16 = 0x8664;
pub const TITLE_TIMESTAMP: u32 = 0x6AF7_83D4;
pub const TITLE_SIZE_OF_IMAGE: u32 = 0x0B06_D000;
/// `audRadioStation::Init` entry. The title may be mapped more than once (a
/// packed/file-backed copy also carries the same PE timestamp and image size);
/// only the live, decrypted image has this code at the hook RVA.
pub const TITLE_CODE_RVA: usize = 0x0242_ECB0;
const TITLE_CODE_PREFIX: [u8; 16] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x80, 0x00, 0x00,
];

pub fn module_path(module: HMODULE) -> std::path::PathBuf {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut buf = [0u16; 1024];
    // SAFETY: a buffer of ours and our own module handle.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
}

/// Walks committed memory for the title's mapped PE header.
pub unsafe fn find_title() -> Option<usize> {
    let process = GetCurrentProcess();
    let mut addr = 0x10000usize;
    let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    while addr < 0x7FFF_FFFF_0000 {
        // SAFETY: a query of our own address space.
        if VirtualQuery(
            addr as *const c_void,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        ) == 0
        {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        if info.State == MEM_COMMIT
            && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
            && size >= 0x1000
            && is_title_header(process, base)
        {
            return Some(base);
        }
        let next = base.saturating_add(size);
        if next <= addr {
            break;
        }
        addr = next;
    }
    None
}

unsafe fn is_title_header(process: *mut c_void, base: usize) -> bool {
    let mut h = [0u8; 0x400];
    let mut read = 0usize;
    // SAFETY: a read of our own process; a bad page only fails the call.
    if ReadProcessMemory(
        process,
        base as *const c_void,
        h.as_mut_ptr().cast(),
        h.len(),
        &mut read,
    ) == 0
        || read != h.len()
    {
        return false;
    }
    if &h[..2] != b"MZ" {
        return false;
    }
    let pe = u32::from_le_bytes([h[0x3c], h[0x3d], h[0x3e], h[0x3f]]) as usize;
    if pe + 24 + 60 > h.len() || &h[pe..pe + 4] != b"PE\0\0" {
        return false;
    }
    let u16_at = |o: usize| u16::from_le_bytes([h[o], h[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
    if u16_at(pe + 4) != TITLE_MACHINE
        || u32_at(pe + 8) != TITLE_TIMESTAMP
        || u32_at(pe + 24 + 56) != TITLE_SIZE_OF_IMAGE
    {
        return false;
    }
    let mut code = [0u8; TITLE_CODE_PREFIX.len()];
    let mut code_read = 0usize;
    if ReadProcessMemory(
        process,
        (base + TITLE_CODE_RVA) as *const c_void,
        code.as_mut_ptr().cast(),
        code.len(),
        &mut code_read,
    ) == 0
        || code_read != code.len()
        || code != TITLE_CODE_PREFIX
    {
        return false;
    }
    true
}
