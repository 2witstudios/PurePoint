//! The Windows TPM key, through CNG's Microsoft Platform Crypto Provider. The
//! TPM makes the key and never exports it; what is stored is the key's name in
//! the current user's platform key store.

use std::fmt;
use std::path::Path;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{NTE_BAD_KEYSET, NTE_EXISTS};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ECCKEY_BLOB, BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALGORITHM,
    MS_PLATFORM_CRYPTO_PROVIDER, NCRYPT_KEY_HANDLE, NCRYPT_PROV_HANDLE, NCRYPT_SILENT_FLAG,
    NCryptCreatePersistedKey, NCryptDeleteKey, NCryptExportKey, NCryptFinalizeKey,
    NCryptFreeObject, NCryptOpenKey, NCryptOpenStorageProvider, NCryptSignHash,
};

use super::{
    Backend, IdentityError, MachineIdentity, ecdsa_raw_to_der, p256_spki, read_private,
    write_new_private,
};

/// The CNG magic of a P-256 ECDSA public blob (`ECS1`).
const ECDSA_PUBLIC_P256_MAGIC: u32 = 0x3153_4345;

pub(super) struct TpmKey {
    key: Handle,
    spki: Vec<u8>,
}

impl fmt::Debug for TpmKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TpmKey")
            .field("machine_id", &self.machine_id())
            .finish_non_exhaustive()
    }
}

/// An NCrypt handle, freed on drop. NCrypt handles may be used from any thread.
struct Handle(usize);

unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { NCryptFreeObject(self.0) };
        }
    }
}

fn unavailable(reason: impl fmt::Display) -> IdentityError {
    IdentityError::Unavailable {
        backend: Backend::Tpm,
        reason: reason.to_string(),
    }
}

fn hresult(code: i32) -> String {
    format!("HRESULT 0x{:08x}", code as u32)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn provider() -> Result<Handle, IdentityError> {
    let mut provider: NCRYPT_PROV_HANDLE = 0;
    let status =
        unsafe { NCryptOpenStorageProvider(&mut provider, MS_PLATFORM_CRYPTO_PROVIDER, 0) };
    if status != 0 {
        return Err(unavailable(format!(
            "no TPM platform crypto provider ({})",
            hresult(status)
        )));
    }
    Ok(Handle(provider))
}

/// Makes a new TPM key for this install and writes its name to `path`.
pub(super) fn create(path: &Path, install_id: &str) -> Result<TpmKey, IdentityError> {
    let provider = provider()?;
    let name = format!("PurePoint machine key {install_id}");
    let name_w = wide(&name);
    let mut key: NCRYPT_KEY_HANDLE = 0;
    let status = unsafe {
        NCryptCreatePersistedKey(
            provider.0,
            &mut key,
            BCRYPT_ECDSA_P256_ALGORITHM,
            name_w.as_ptr(),
            0,
            0,
        )
    };
    if status == NTE_EXISTS {
        // Left by an enrolment that stopped before writing its name file.
        write_new_private(path, name.as_bytes())?;
        return open(&provider, &name).and_then(|key| {
            key.ok_or_else(|| unavailable("the TPM key vanished while enrolling"))
        });
    }
    if status != 0 {
        return Err(unavailable(format!(
            "could not create a TPM key ({})",
            hresult(status)
        )));
    }
    let key = Handle(key);
    let status = unsafe { NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG) };
    if status != 0 {
        unsafe { NCryptDeleteKey(key.0, 0) };
        std::mem::forget(key);
        return Err(unavailable(format!(
            "could not finalize the TPM key ({})",
            hresult(status)
        )));
    }
    write_new_private(path, name.as_bytes())?;
    from_handle(key)
}

/// The TPM key named in `path`, if there is one. A name whose key is gone is
/// reported as missing, so the caller asks for re-enrolment.
pub(super) fn load(path: &Path) -> Result<Option<TpmKey>, IdentityError> {
    let Some(name) = read_private(path)? else {
        return Ok(None);
    };
    let name = String::from_utf8(name)
        .map_err(|_| IdentityError::Corrupt(format!("{}: not UTF-8", path.display())))?;
    open(&provider()?, name.trim())
}

fn open(provider: &Handle, name: &str) -> Result<Option<TpmKey>, IdentityError> {
    let name_w = wide(name);
    let mut key: NCRYPT_KEY_HANDLE = 0;
    let status =
        unsafe { NCryptOpenKey(provider.0, &mut key, name_w.as_ptr(), 0, NCRYPT_SILENT_FLAG) };
    if status == NTE_BAD_KEYSET {
        return Ok(None);
    }
    if status != 0 {
        return Err(unavailable(format!(
            "could not open the TPM key ({})",
            hresult(status)
        )));
    }
    from_handle(Handle(key)).map(Some)
}

/// Deletes the TPM key named in `path`, if any (re-enrolment).
pub(super) fn delete(path: &Path) -> Result<(), IdentityError> {
    let Some(name) = read_private(path)? else {
        return Ok(());
    };
    let Ok(provider) = provider() else {
        return Ok(());
    };
    let name = String::from_utf8_lossy(&name);
    let name_w = wide(name.trim());
    let mut key: NCRYPT_KEY_HANDLE = 0;
    let status =
        unsafe { NCryptOpenKey(provider.0, &mut key, name_w.as_ptr(), 0, NCRYPT_SILENT_FLAG) };
    if status == 0 {
        // NCryptDeleteKey frees the handle on success.
        let status = unsafe { NCryptDeleteKey(key, NCRYPT_SILENT_FLAG) };
        if status != 0 {
            unsafe { NCryptFreeObject(key) };
            return Err(IdentityError::Key(format!(
                "could not delete the TPM key ({})",
                hresult(status)
            )));
        }
    }
    Ok(())
}

fn from_handle(key: Handle) -> Result<TpmKey, IdentityError> {
    let mut size = 0u32;
    let status = unsafe {
        NCryptExportKey(
            key.0,
            0,
            BCRYPT_ECCPUBLIC_BLOB,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
            &mut size,
            0,
        )
    };
    if status != 0 {
        return Err(unavailable(format!(
            "could not read the TPM public key ({})",
            hresult(status)
        )));
    }
    let mut blob = vec![0u8; size as usize];
    let status = unsafe {
        NCryptExportKey(
            key.0,
            0,
            BCRYPT_ECCPUBLIC_BLOB,
            std::ptr::null(),
            blob.as_mut_ptr(),
            size,
            &mut size,
            0,
        )
    };
    if status != 0 {
        return Err(unavailable(format!(
            "could not read the TPM public key ({})",
            hresult(status)
        )));
    }
    let header = std::mem::size_of::<BCRYPT_ECCKEY_BLOB>();
    let magic = u32::from_le_bytes(blob[0..4].try_into().unwrap());
    let coordinate = u32::from_le_bytes(blob[4..8].try_into().unwrap()) as usize;
    if magic != ECDSA_PUBLIC_P256_MAGIC || coordinate != 32 || blob.len() < header + 64 {
        return Err(IdentityError::Corrupt("the TPM key is not P-256".into()));
    }
    let mut point = Vec::with_capacity(65);
    point.push(0x04);
    point.extend_from_slice(&blob[header..header + 64]);
    let spki = p256_spki(&point)?;
    Ok(TpmKey { key, spki })
}

impl MachineIdentity for TpmKey {
    fn backend(&self) -> Backend {
        Backend::Tpm
    }

    fn public_key_spki(&self) -> &[u8] {
        &self.spki
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, IdentityError> {
        let digest = Sha256::digest(message);
        let mut raw = [0u8; 64];
        let mut size = 0u32;
        let status = unsafe {
            NCryptSignHash(
                self.key.0,
                std::ptr::null(),
                digest.as_ptr(),
                digest.len() as u32,
                raw.as_mut_ptr(),
                raw.len() as u32,
                &mut size,
                NCRYPT_SILENT_FLAG,
            )
        };
        if status != 0 {
            return Err(IdentityError::Key(format!(
                "TPM signing failed ({})",
                hresult(status)
            )));
        }
        ecdsa_raw_to_der(&raw[..size as usize])
    }
}
