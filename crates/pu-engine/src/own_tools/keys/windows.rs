//! Windows' Credential Manager. Any program of the person's can read it.
//!
//! One credential holds 2560 bytes, so a longer value takes several, the last
//! of which is shorter than that:
//! <https://learn.microsoft.com/windows/win32/api/wincred/ns-wincred-credentialw>

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_NO_SUCH_LOGON_SESSION, ERROR_NOT_FOUND, FILETIME, GetLastError,
};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredFree, CredReadW, CredWriteW,
};

use super::{RELEASED, Shut, Vault, What, about_development};

const PART: usize = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;

pub(super) struct Credentials;

fn target(id: &str, part: usize) -> Vec<u16> {
    let whose = match RELEASED {
        true => "PurePoint",
        false => "PurePoint development",
    };
    let name = format!("{whose}: a tool's key {id}/{part}");
    name.encode_utf16().chain([0]).collect()
}

/// What the last call said.
fn wrong() -> Shut {
    // SAFETY: it only reads this thread's last error.
    match unsafe { GetLastError() } {
        ERROR_NOT_FOUND => Shut::TypeAgain,
        // Over SSH, for one.
        ERROR_NO_SUCH_LOGON_SESSION => Shut::NobodyLoggedIn,
        error => Shut::Other(std::io::Error::from_raw_os_error(error as i32).to_string()),
    }
}

fn read(id: &str, part: usize) -> Result<Vec<u8>, Shut> {
    let target = target(id, part);
    let mut found: *mut CREDENTIALW = null_mut();
    // SAFETY: `target` ends with a zero, and `found` is freed below.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
        return Err(wrong());
    }
    // SAFETY: the call succeeded, so `found` is a credential with as many
    // bytes as it says, until it is freed.
    unsafe {
        let it = &*found;
        let bytes = match it.CredentialBlob.is_null() {
            true => Vec::new(),
            false => std::slice::from_raw_parts(it.CredentialBlob, it.CredentialBlobSize as usize)
                .to_vec(),
        };
        CredFree(found.cast());
        Ok(bytes)
    }
}

fn remove(id: &str, part: usize) -> Result<(), Shut> {
    let target = target(id, part);
    // SAFETY: `target` ends with a zero.
    match unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } {
        0 => Err(wrong()),
        _ => Ok(()),
    }
}

impl Vault for Credentials {
    fn name(&self) -> &'static str {
        match RELEASED {
            true => "windows",
            false => "windows-development",
        }
    }

    fn takes_over(&self) -> bool {
        RELEASED
    }

    fn about(&self, of: &What) -> Option<&'static str> {
        (!RELEASED).then_some(about_development(of))
    }

    fn read(&self, id: &str) -> Result<Vec<u8>, Shut> {
        let mut all = Vec::new();
        for part in 0.. {
            let bytes = read(id, part)?;
            let is_last = bytes.len() < PART;
            all.extend(bytes);
            if is_last {
                break;
            }
        }
        Ok(all)
    }

    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut> {
        for part in 0..=what.len() / PART {
            let rest = &what[part * PART..];
            let mut bytes = rest[..rest.len().min(PART)].to_vec();
            let mut target = target(id, part);
            let credential = CREDENTIALW {
                Flags: 0,
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Comment: null_mut(),
                LastWritten: FILETIME {
                    dwLowDateTime: 0,
                    dwHighDateTime: 0,
                },
                CredentialBlobSize: bytes.len() as u32,
                CredentialBlob: bytes.as_mut_ptr(),
                // It goes to none of the person's other computers.
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                AttributeCount: 0,
                Attributes: null_mut(),
                TargetAlias: null_mut(),
                UserName: null_mut(),
            };
            // SAFETY: all it points to lives until the call is over.
            if unsafe { CredWriteW(&credential, 0) } == 0 {
                return Err(wrong());
            }
        }
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<(), Shut> {
        let mut parts = 0;
        loop {
            match read(id, parts) {
                Ok(_) => parts += 1,
                Err(Shut::TypeAgain) => break,
                Err(why) => return Err(why),
            }
        }
        // From the last on: this may end in between, and the next time finds
        // only those that the first ones lead to.
        for part in (0..parts).rev() {
            match remove(id, part) {
                Ok(()) | Err(Shut::TypeAgain) => {}
                Err(why) => return Err(why),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In the real store, under the name of a development build.
    #[test]
    fn given_values_of_any_length_should_read_them_back_and_leave_nothing() {
        let vault = Credentials;
        for length in [1, PART - 1, PART, PART + 1, 3 * PART] {
            let id = super::super::new_id();
            assert_eq!(vault.read(&id), Err(Shut::TypeAgain));
            let what = vec![b'k'; length];
            vault.write(&id, &what).unwrap();
            assert_eq!(vault.read(&id).unwrap(), what);
            vault.remove(&id).unwrap();
            assert_eq!(vault.read(&id), Err(Shut::TypeAgain));
            assert_eq!(read(&id, 1), Err(Shut::TypeAgain));
            vault.remove(&id).unwrap();
        }
    }
}
