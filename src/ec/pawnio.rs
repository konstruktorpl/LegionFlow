use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::{
    OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows::core::PCWSTR;

const PAWNIO_DEVICE_TYPE: u32 = 41394;
const IOCTL_PIO_LOAD_BINARY: u32 = (PAWNIO_DEVICE_TYPE << 16) | (0x821 << 2);
const IOCTL_PIO_EXECUTE_FN: u32 = (PAWNIO_DEVICE_TYPE << 16) | (0x841 << 2);
const IOCTL_PIO_VERSION: u32 = (PAWNIO_DEVICE_TYPE << 16) | (0x861 << 2);

const FN_NAME_LENGTH: usize = 32;
const EMBEDDED_LPCIO_BIN: &[u8] = include_bytes!("../../drivers/LpcIO.bin");

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: *mut c_void,
    object_name: *mut UnicodeString,
    attributes: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status: i32,
    information: usize,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtOpenFile(
        file_handle: *mut *mut c_void,
        desired_access: u32,
        object_attributes: *mut ObjectAttributes,
        io_status_block: *mut IoStatusBlock,
        share_access: u32,
        open_options: u32,
    ) -> i32;
}

/// Safe Rust wrapper around the signed PawnIO kernel driver + LpcIO.bin module.
pub struct PawnIoEc {
    handle: HANDLE,
    lock: Mutex<()>,
    ec_mutex: Option<HANDLE>,
}

unsafe impl Send for PawnIoEc {}
unsafe impl Sync for PawnIoEc {}

impl Drop for PawnIoEc {
    fn drop(&mut self) {
        if let Some(m) = self.ec_mutex.take() {
            unsafe {
                let _ = CloseHandle(m);
            }
        }
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = INVALID_HANDLE_VALUE;
        }
    }
}

impl PawnIoEc {
    pub fn open() -> Result<Self, String> {
        let mut wide: Vec<u16> = "\\Device\\PawnIO".encode_utf16().collect();
        wide.push(0);
        let byte_len = ((wide.len() - 1) * 2) as u16;
        let mut ustr = UnicodeString {
            length: byte_len,
            maximum_length: byte_len + 2,
            buffer: wide.as_mut_ptr(),
        };
        let mut attr = ObjectAttributes {
            length: std::mem::size_of::<ObjectAttributes>() as u32,
            root_directory: std::ptr::null_mut(),
            object_name: &mut ustr,
            attributes: 0,
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        };
        let mut iosb = IoStatusBlock {
            status: 0,
            information: 0,
        };
        let mut raw_handle: *mut c_void = std::ptr::null_mut();

        // GENERIC_READ | GENERIC_WRITE = 0xC000_0000
        let status = unsafe {
            NtOpenFile(
                &mut raw_handle,
                0xC000_0000,
                &mut attr,
                &mut iosb,
                (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
                0,
            )
        };

        if status < 0 || raw_handle.is_null() {
            let code = status as u32;
            let hint = match code {
                0xC000_0034 | 0xC000_000E => {
                    "Драйвер PawnIO не установлен или не запущен (установите drivers\\PawnIO_setup.exe)"
                }
                0xC000_0022 => {
                    "Нет прав доступа к \\Device\\PawnIO (нужен запуск от имени Администратора)"
                }
                _ => "Не удалось открыть \\Device\\PawnIO",
            };
            return Err(format!("{hint} (NTSTATUS 0x{code:08X})"));
        }

        let handle = HANDLE(raw_handle);

        // Optional global firmware/bus synchronization mutex used by hardware tools
        let mut mutex_name: Vec<u16> = "Global\\Access_ISABUS.HTP.Method".encode_utf16().collect();
        mutex_name.push(0);
        let ec_mutex = unsafe {
            OpenMutexW(
                SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0001),
                false,
                PCWSTR(mutex_name.as_ptr()),
            )
            .ok()
        };

        let mut ec = Self {
            handle,
            lock: Mutex::new(()),
            ec_mutex,
        };

        let blob = load_lpcio_blob();
        ec.load_binary(&blob)?;
        // Select slot 1 -> Super I/O ports 0x4E / 0x4F (ITE IT8227E on Legion 5 15IMH05)
        ec.execute("ioctl_select_slot", &[1], 0)?;
        Ok(ec)
    }

    pub fn driver_version(&self) -> Result<u32, String> {
        let mut out: u32 = 0;
        let mut returned: u32 = 0;
        unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_PIO_VERSION,
                None,
                0,
                Some((&mut out as *mut u32).cast()),
                std::mem::size_of::<u32>() as u32,
                Some(&mut returned),
                None,
            )
            .map_err(|e| format!("IOCTL_PIO_VERSION failed: {e}"))?;
        }
        Ok(out)
    }

    fn load_binary(&mut self, blob: &[u8]) -> Result<(), String> {
        let mut returned: u32 = 0;
        unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_PIO_LOAD_BINARY,
                Some(blob.as_ptr().cast()),
                blob.len() as u32,
                None,
                0,
                Some(&mut returned),
                None,
            )
            .map_err(|e| format!("IOCTL_PIO_LOAD_BINARY (LpcIO.bin) failed: {e}"))?;
        }
        Ok(())
    }

    fn execute(&self, fn_name: &str, args: &[u64], out_len: usize) -> Result<Vec<u64>, String> {
        let name_bytes = fn_name.as_bytes();
        if name_bytes.len() >= FN_NAME_LENGTH {
            return Err(format!("Function name too long: {fn_name}"));
        }

        let mut in_buf = vec![0u8; FN_NAME_LENGTH + args.len() * 8];
        in_buf[..name_bytes.len()].copy_from_slice(name_bytes);
        for (i, &val) in args.iter().enumerate() {
            let offset = FN_NAME_LENGTH + i * 8;
            in_buf[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
        }

        let mut out_buf = vec![0u64; out_len.max(1)];
        let mut returned: u32 = 0;
        let out_ptr = if out_len > 0 {
            Some(out_buf.as_mut_ptr().cast())
        } else {
            None
        };
        let out_bytes = (out_len * 8) as u32;

        unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_PIO_EXECUTE_FN,
                Some(in_buf.as_ptr().cast()),
                in_buf.len() as u32,
                out_ptr,
                out_bytes,
                Some(&mut returned),
                None,
            )
            .map_err(|e| format!("PawnIO execute '{fn_name}' failed: {e}"))?;
        }

        let count = (returned as usize) / 8;
        out_buf.truncate(count);
        Ok(out_buf)
    }

    fn with_bus_lock<T, F: FnOnce() -> Result<T, String>>(&self, f: F) -> Result<T, String> {
        let _guard = self.lock.lock().map_err(|_| "EC lock poisoned".to_string())?;
        let mut acquired_named = false;
        if let Some(m) = self.ec_mutex {
            let wait = unsafe { WaitForSingleObject(m, 50) };
            if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
                acquired_named = true;
            }
        }
        let res = f();
        if acquired_named {
            if let Some(m) = self.ec_mutex {
                unsafe {
                    let _ = ReleaseMutex(m);
                }
            }
        }
        res
    }

    #[inline]
    fn superio_outb(&self, reg: u8, val: u8) -> Result<(), String> {
        self.execute("ioctl_superio_outb", &[reg as u64, val as u64], 0)?;
        Ok(())
    }

    #[inline]
    fn superio_inb(&self, reg: u8) -> Result<u8, String> {
        let out = self.execute("ioctl_superio_inb", &[reg as u64], 1)?;
        out.first()
            .map(|&v| (v & 0xFF) as u8)
            .ok_or_else(|| "Empty response from ioctl_superio_inb".to_string())
    }

    /// Reads 1 byte from IT8227E EC RAM via I2EC indirect registers (0x2E/0x2F on ports 0x4E/0x4F).
    pub fn ec_read_u8(&self, offset: u16) -> Result<u8, String> {
        self.with_bus_lock(|| {
            self.superio_outb(0x2E, 0x11)?;
            self.superio_outb(0x2F, ((offset >> 8) & 0xFF) as u8)?;
            self.superio_outb(0x2E, 0x10)?;
            self.superio_outb(0x2F, (offset & 0xFF) as u8)?;
            self.superio_outb(0x2E, 0x12)?;
            self.superio_inb(0x2F)
        })
    }

    /// Writes 1 byte to IT8227E EC RAM via I2EC indirect registers.
    pub fn ec_write_u8(&self, offset: u16, value: u8) -> Result<(), String> {
        self.with_bus_lock(|| {
            self.superio_outb(0x2E, 0x11)?;
            self.superio_outb(0x2F, ((offset >> 8) & 0xFF) as u8)?;
            self.superio_outb(0x2E, 0x10)?;
            self.superio_outb(0x2F, (offset & 0xFF) as u8)?;
            self.superio_outb(0x2E, 0x12)?;
            self.superio_outb(0x2F, value)
        })
    }
}

fn load_lpcio_blob() -> Vec<u8> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("drivers").join("LpcIO.bin"));
            candidates.push(dir.join("LpcIO.bin"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("drivers").join("LpcIO.bin"));
    }

    for p in candidates {
        if let Ok(bytes) = fs::read(&p) {
            if !bytes.is_empty() {
                return bytes;
            }
        }
    }

    EMBEDDED_LPCIO_BIN.to_vec()
}
