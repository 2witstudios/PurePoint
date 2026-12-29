//! What Windows starts when the person logs in: the values under `HKCU\...\CurrentVersion\Run`.
//! The CLI keeps the daemon's there and the Windows app its own.

use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, RegCloseKey, RegDeleteKeyValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetKeyValueW,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_APPROVED: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn check(code: u32) -> io::Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: an open key we own.
        unsafe { RegCloseKey(self.0) };
    }
}

/// The bytes of `value` under `path`; `None` when either is missing.
fn query(path: &str, value: &str) -> io::Result<Option<Vec<u8>>> {
    let (path, name) = (wide(path), wide(value));
    let mut key: HKEY = null_mut();
    // SAFETY: path is NUL-terminated; key receives a handle that Key closes.
    let code = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code)?;
    let key = Key(key);
    let read = |buffer: *mut u8, len: &mut u32| {
        // SAFETY: an open key, a NUL-terminated name, and a buffer of `len` bytes or none.
        unsafe { RegQueryValueExW(key.0, name.as_ptr(), null(), null_mut(), buffer, len) }
    };
    let mut len = 0;
    let code = read(null_mut(), &mut len);
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code)?;
    let mut bytes = vec![0; len as usize];
    check(read(bytes.as_mut_ptr(), &mut len))?;
    bytes.truncate(len as usize);
    Ok(Some(bytes))
}

/// The command that `value` runs, if there is one.
pub fn read(value: &str) -> io::Result<Option<String>> {
    Ok(query(RUN, value)?.map(|bytes| {
        let units = bytes.chunks_exact(2);
        let units = units.map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
        String::from_utf16_lossy(&units.take_while(|&unit| unit != 0).collect::<Vec<_>>())
    }))
}

/// Has Windows run `command` when the person logs in.
pub fn write(value: &str, command: &str) -> io::Result<()> {
    let (path, name, data) = (wide(RUN), wide(value), wide(command));
    // SAFETY: path and name are NUL-terminated; data is a NUL-terminated string of that many bytes.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    })
}

/// Deletes `value`. False when it was not there.
pub fn delete(value: &str) -> io::Result<bool> {
    let (path, name) = (wide(RUN), wide(value));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        code => check(code).map(|()| true),
    }
}

/// Whether the person turned `value` off under Settings › Apps › Startup or in Task Manager. Windows
/// keeps that beside it, as bytes of which the first is even when it is on (2) and odd when it is
/// off (3).
pub fn is_disabled(value: &str) -> bool {
    matches!(
        query(STARTUP_APPROVED, value),
        Ok(Some(bytes)) if bytes.first().is_some_and(|byte| byte % 2 == 1)
    )
}

/// The command that runs `program`: its path, quoted, without the `\\?\` that `canonicalize` adds.
pub fn command_for(program: &Path) -> String {
    let path = program.to_string_lossy();
    let path = match path.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest,
        _ => &path,
    };
    format!("\"{path}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value of this test's own, deleted however the test ends.
    struct Own(String);

    impl Drop for Own {
        fn drop(&mut self) {
            let _ = delete(&self.0);
        }
    }

    #[test]
    fn given_a_value_should_be_there_until_it_is_deleted() {
        let own = Own(format!("PurePoint test {}", std::process::id()));
        assert_eq!(read(&own.0).unwrap(), None);
        assert!(!delete(&own.0).unwrap());
        for command in [r#""C:\Üben\a b.exe""#, r#""C:\b.exe""#] {
            write(&own.0, command).unwrap();
            assert_eq!(read(&own.0).unwrap().as_deref(), Some(command));
        }
        assert!(!is_disabled(&own.0));
        assert!(delete(&own.0).unwrap());
        assert_eq!(read(&own.0).unwrap(), None);
    }

    #[test]
    fn given_a_program_should_quote_its_path_without_the_verbatim_prefix() {
        for (path, command) in [
            (
                r"\\?\C:\Users\a b\.pu\bin\pu-engine.exe",
                r#""C:\Users\a b\.pu\bin\pu-engine.exe""#,
            ),
            (r"C:\x\pu-engine.exe", r#""C:\x\pu-engine.exe""#),
        ] {
            assert_eq!(command_for(Path::new(path)), command);
        }
    }
}
