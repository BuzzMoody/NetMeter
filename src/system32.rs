//! The functions NetMeter uses from Windows DLLs that aren't on the system's list of known
//! DLLs. If the exe were linked to those DLLs, Windows would look for them next to it first,
//! and in a download folder that can be anyone's file. So each function is defined here under
//! its own name, which is what the `windows` crate then calls, and passes the call on to the
//! real one in System32.
#![allow(non_snake_case)]

use std::ffi::c_void;
use std::mem::transmute;
use std::sync::OnceLock;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::{D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE};
use windows::Win32::Graphics::DirectWrite::DWRITE_FACTORY_TYPE;
use windows::Win32::Graphics::Dwm::DWM_TIMING_INFO;
use windows::Win32::NetworkManagement::IpHelper::{MIB_IF_ROW2, MIB_IF_TABLE2, PIPINTERFACE_CHANGE_CALLBACK};
use windows::Win32::Networking::WinHttp::{WINHTTP_ACCESS_TYPE, WINHTTP_OPEN_REQUEST_FLAGS};
use windows::Win32::Networking::WinSock::ADDRESS_FAMILY;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Controls::MARGINS;

/// Keeps the exe's folder out of every later search too, such as the ones Windows' own DLLs
/// start for each other. Call it first.
pub fn only() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

type Function = unsafe extern "system" fn() -> isize;

/// `name` ends in a zero.
fn find(dll: PCWSTR, name: &str) -> Function {
    let dll = unsafe { LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32) };
    let found = dll.ok().and_then(|dll| unsafe { GetProcAddress(dll, PCSTR(name.as_ptr())) });
    // Windows wouldn't start an exe that is linked to something missing either.
    found.unwrap_or_else(|| panic!("{name} is missing"))
}

macro_rules! functions {
    ($($dll:literal { $(fn $name:ident($($arg:ident: $type:ty),*) $(-> $result:ty)?;)* })*) => {
        $($(
            #[no_mangle]
            unsafe extern "system" fn $name($($arg: $type),*) $(-> $result)? {
                static FOUND: OnceLock<Function> = OnceLock::new();
                let found = *FOUND.get_or_init(|| find(w!($dll), concat!(stringify!($name), "\0")));
                transmute::<Function, unsafe extern "system" fn($($type),*) $(-> $result)?>(found)($($arg),*)
            }
        )*)*

        #[test]
        fn finds_every_function() {
            $($(find(w!($dll), concat!(stringify!($name), "\0"));)*)*
        }
    };
}

functions! {
    "bcrypt.dll" {
        fn BCryptCloseAlgorithmProvider(alg: BCRYPT_ALG_HANDLE, flags: u32) -> NTSTATUS;
        fn BCryptDestroyKey(key: BCRYPT_KEY_HANDLE) -> NTSTATUS;
        fn BCryptHash(alg: BCRYPT_ALG_HANDLE, secret: *const u8, secret_len: u32, input: *const u8, input_len: u32, output: *mut u8, output_len: u32) -> NTSTATUS;
        fn BCryptImportKeyPair(alg: BCRYPT_ALG_HANDLE, import_key: BCRYPT_KEY_HANDLE, blob_type: PCWSTR, key: *mut BCRYPT_KEY_HANDLE, input: *const u8, input_len: u32, flags: u32) -> NTSTATUS;
        fn BCryptOpenAlgorithmProvider(alg: *mut BCRYPT_ALG_HANDLE, id: PCWSTR, implementation: PCWSTR, flags: BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS) -> NTSTATUS;
        fn BCryptVerifySignature(key: BCRYPT_KEY_HANDLE, padding: *const c_void, hash: *const u8, hash_len: u32, signature: *const u8, signature_len: u32, flags: BCRYPT_FLAGS) -> NTSTATUS;
    }
    "d2d1.dll" {
        fn D2D1CreateFactory(kind: D2D1_FACTORY_TYPE, iid: *const GUID, options: *const D2D1_FACTORY_OPTIONS, factory: *mut *mut c_void) -> HRESULT;
    }
    "dwmapi.dll" {
        fn DwmExtendFrameIntoClientArea(hwnd: HWND, margins: *const MARGINS) -> HRESULT;
        fn DwmFlush() -> HRESULT;
        fn DwmGetCompositionTimingInfo(hwnd: HWND, info: *mut DWM_TIMING_INFO) -> HRESULT;
        fn DwmSetWindowAttribute(hwnd: HWND, attribute: u32, value: *const c_void, size: u32) -> HRESULT;
    }
    "dwrite.dll" {
        fn DWriteCreateFactory(kind: DWRITE_FACTORY_TYPE, iid: *const GUID, factory: *mut *mut c_void) -> HRESULT;
    }
    "iphlpapi.dll" {
        fn FreeMibTable(table: *const c_void);
        fn GetIfEntry2(row: *mut MIB_IF_ROW2) -> WIN32_ERROR;
        fn GetIfTable2(table: *mut *mut MIB_IF_TABLE2) -> WIN32_ERROR;
        fn NotifyIpInterfaceChange(family: ADDRESS_FAMILY, callback: PIPINTERFACE_CHANGE_CALLBACK, context: *const c_void, first: BOOLEAN, handle: *mut HANDLE) -> WIN32_ERROR;
    }
    "winhttp.dll" {
        fn WinHttpCloseHandle(handle: *mut c_void) -> BOOL;
        fn WinHttpConnect(session: *mut c_void, server: PCWSTR, port: u16, reserved: u32) -> *mut c_void;
        fn WinHttpOpen(agent: PCWSTR, access: WINHTTP_ACCESS_TYPE, proxy: PCWSTR, bypass: PCWSTR, flags: u32) -> *mut c_void;
        fn WinHttpOpenRequest(connection: *mut c_void, verb: PCWSTR, path: PCWSTR, version: PCWSTR, referrer: PCWSTR, accept: *const PCWSTR, flags: WINHTTP_OPEN_REQUEST_FLAGS) -> *mut c_void;
        fn WinHttpQueryHeaders(request: *mut c_void, what: u32, name: PCWSTR, buffer: *mut c_void, size: *mut u32, index: *mut u32) -> BOOL;
        fn WinHttpReadData(request: *mut c_void, buffer: *mut c_void, size: u32, read: *mut u32) -> BOOL;
        fn WinHttpReceiveResponse(request: *mut c_void, reserved: *mut c_void) -> BOOL;
        fn WinHttpSendRequest(request: *mut c_void, headers: PCWSTR, headers_len: u32, body: *const c_void, body_len: u32, total_len: u32, context: usize) -> BOOL;
        fn WinHttpSetTimeouts(handle: *mut c_void, resolve: i32, connect: i32, send: i32, receive: i32) -> BOOL;
    }
}

/// A call to a function that is missing above would link the exe to its DLL again. Not for
/// MSVC, which links to DLLs of its own.
#[test]
#[cfg(target_env = "gnu")]
fn links_only_to_known_dlls() {
    const KNOWN: [&str; 11] = [
        "advapi32.dll", "bcryptprimitives.dll", "gdi32.dll", "kernel32.dll", "msvcrt.dll", "ntdll.dll",
        "ole32.dll", "oleaut32.dll", "shell32.dll", "user32.dll", "ws2_32.dll",
    ];
    // Rust's test runner uses userenv.dll. Nothing calls the others, but only optimised
    // builds leave them out.
    const NOT_OURS: [&str; 4] = ["userenv.dll", "propsys.dll", "D2D1MakeRotateMatrix", "D2D1SinCos"];
    // The tests don't use all of the app, and what they don't use isn't linked.
    std::hint::black_box(crate::app::run as fn());
    let mut dlls = 0;
    unsafe {
        let base = GetModuleHandleW(None).unwrap().0 as *const u8;
        let number = |at: u32| (base.add(at as usize) as *const u32).read_unaligned();
        let text = |at: u32| PCSTR(base.add(at as usize)).to_string().unwrap();
        // The header at 0x3C leads to the import table, which has 20 bytes per DLL: where its
        // list of functions is comes first, and where its name is at 12.
        let mut entry = number(number(0x3C) + 144);
        while number(entry + 12) != 0 {
            let dll = text(number(entry + 12)).to_lowercase();
            let mut function = number(entry);
            // Windows maps api-ms-win-* names to its own DLLs without looking for a file.
            while number(function) != 0 && !KNOWN.contains(&dll.as_str()) && !dll.starts_with("api-ms-win-") {
                let name = text(number(function) + 2);
                assert!(NOT_OURS.contains(&dll.as_str()) || NOT_OURS.contains(&name.as_str()), "{name} from {dll}");
                function += 8;
            }
            (entry, dlls) = (entry + 20, dlls + 1);
        }
    }
    assert_ne!(dlls, 0);
}
