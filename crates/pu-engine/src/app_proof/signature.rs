//! Whose code a process runs, by its signature.

use core_foundation::base::{CFType, TCFType as _};
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use security_framework::os::macos::code_signing::{
    Flags, GuestAttributes, SecCode, SecRequirement, SecStaticCode,
};
use security_framework_sys::code_signing::{SecCSFlags, SecStaticCodeRef};

use super::mach::Token;

/// PurePoint's team at Apple.
const TEAM: &str = "M96WTV3CKX";

/// `kSecCodeSignatureRuntime`: it runs with the hardened runtime.
const HARDENED: i64 = 0x10000;

/// With one of these, another program could put its own code inside.
const LETS_CODE_IN: [&str; 4] = [
    "com.apple.security.get-task-allow",
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.cs.allow-dyld-environment-variables",
    "com.apple.security.cs.disable-executable-page-protection",
];

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecCodeInfoFlags: CFStringRef;
    fn SecCodeCopySigningInformation(
        code: SecStaticCodeRef,
        flags: SecCSFlags,
        information: *mut core_foundation::dictionary::CFDictionaryRef,
    ) -> i32;
}

/// Signed by PurePoint's team for delivery outside the App Store, as
/// `identifier`.
fn delivered_as(identifier: &str) -> String {
    let mut rule = format!(
        "anchor apple generic \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{TEAM}\" \
         and identifier \"{identifier}\""
    );
    for entitlement in LETS_CODE_IN {
        rule += &format!(" and !(entitlement[\"{entitlement}\"] exists)");
    }
    rule
}

/// Whether this daemon is one that was delivered with the app.
pub(super) fn is_delivered() -> bool {
    let rule: SecRequirement = match delivered_as("pu-engine").parse() {
        Ok(rule) => rule,
        Err(error) => {
            tracing::error!(%error, "the rule for a delivered daemon can't be read");
            return true;
        }
    };
    SecCode::for_self(Flags::NONE).is_ok_and(|me| me.check_validity(Flags::NONE, &rule).is_ok())
}

/// Whether what runs as `token` was delivered by PurePoint's team as
/// `identifier`, or why not.
pub(crate) fn is_delivered_as(token: &Token, identifier: &str) -> Result<(), String> {
    check(token, &delivered_as(identifier))
}

/// Whether the app at `path` is whole and was delivered by PurePoint's team as
/// `identifier`, or why not.
pub(crate) fn app_is_delivered_as(path: &std::path::Path, identifier: &str) -> Result<(), String> {
    let rule: SecRequirement = delivered_as(identifier)
        .parse()
        .map_err(|error| because(NOT_LOOKED_AT, error))?;
    let strict = Flags::STRICT_VALIDATE | Flags::CHECK_NESTED_CODE;
    let url = CFURL::from_path(path, true).ok_or(NOT_LOOKED_AT)?;
    SecStaticCode::from_path(&url, Flags::NONE)
        .and_then(|app| app.check_validity(strict, &rule))
        .map_err(|error| because(NOT_OURS, error))
}

/// The app that has been looked at last, which is not checked again as long
/// as it is the same process running the same program.
#[derive(Default)]
pub(super) struct TheApp {
    is: Option<Token>,
}

impl TheApp {
    /// Whether it is the app that runs as `token`, or why not.
    pub(super) fn check(&mut self, token: &Token) -> Result<(), String> {
        if self.is.as_ref() == Some(token) && code_of(token).is_ok() {
            return Ok(());
        }
        is_delivered_as(token, "com.2witstudios.PurePoint")
            .inspect_err(|why| tracing::warn!(why, "a proof that doesn't come from the app"))?;
        self.is = Some(*token);
        Ok(())
    }
}

/// Each says it of whichever program was looked at.
const NOT_OURS: &str = "it isn't signed as the one that was released";
const NOT_LOOKED_AT: &str = "it couldn't be looked at";

/// What a person is told. The Mac's own words are for the log.
fn because(told: &str, why: impl std::fmt::Display) -> String {
    tracing::warn!(%why, told, "a program can't be told to be PurePoint's");
    told.to_owned()
}

/// The running code of `token`, unless that process has ended or runs another
/// program by now.
fn code_of(token: &Token) -> Result<SecCode, String> {
    let token = CFData::from_buffer(token);
    let mut asked = GuestAttributes::new();
    asked.set_audit_token(token.as_concrete_TypeRef());
    SecCode::copy_guest_with_attribues(None, &asked, Flags::NONE)
        .map_err(|error| because("it isn't running any more", error))
}

/// Whether `token` runs code that meets `rule`, hardened, from a bundle that
/// is whole.
fn check(token: &Token, rule: &str) -> Result<(), String> {
    let rule: SecRequirement = rule
        .parse()
        .map_err(|error| because(NOT_LOOKED_AT, error))?;
    let code = code_of(token)?;
    code.check_validity(Flags::NONE, &rule)
        .map_err(|error| because(NOT_OURS, error))?;
    if flags_of(&code).is_none_or(|flags| flags & HARDENED == 0) {
        return Err(because(NOT_OURS, "it runs without the hardened runtime"));
    }
    // The running code says nothing of the files beside it.
    let path = code
        .path(Flags::NONE)
        .map_err(|error| because(NOT_LOOKED_AT, error))?;
    let strict = Flags::STRICT_VALIDATE | Flags::CHECK_NESTED_CODE;
    SecStaticCode::from_path(&path, Flags::NONE)
        .and_then(|bundle| bundle.check_validity(strict, &rule))
        .map_err(|error| {
            because(
                "some of its files were changed since it was installed",
                error,
            )
        })
}

fn flags_of(code: &SecCode) -> Option<i64> {
    let mut found = std::ptr::null();
    // SAFETY: a SecCode is taken where a SecStaticCode is
    // (`SecCodeCopySigningInformation`), and what comes back is ours.
    let information: CFDictionary<CFString, CFType> = unsafe {
        let status =
            SecCodeCopySigningInformation(code.as_concrete_TypeRef().cast(), 0, &mut found);
        if status != 0 || found.is_null() {
            return None;
        }
        CFDictionary::wrap_under_create_rule(found)
    };
    // SAFETY: a constant of the framework.
    let key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoFlags) };
    information.find(&key)?.downcast::<CFNumber>()?.to_i64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_rule_for_the_app_should_be_one_that_macos_reads() {
        for identifier in ["pu-engine", "com.2witstudios.PurePoint"] {
            let rule: Result<SecRequirement, _> = delivered_as(identifier).parse();
            assert!(rule.is_ok(), "{identifier}: {:?}", rule.err());
        }
    }

    #[test]
    fn given_an_app_of_apples_should_not_count_as_delivered_by_us() {
        let app = std::path::Path::new("/System/Applications/Calculator.app");
        assert!(app_is_delivered_as(app, "com.apple.calculator").is_err());
        let gone = std::path::Path::new("/nowhere/thirdhand.app");
        assert!(app_is_delivered_as(gone, "dev.purepoint.thirdhand").is_err());
    }

    #[test]
    fn given_a_daemon_that_was_built_here_should_not_count_as_delivered() {
        assert!(!is_delivered());
    }

    #[test]
    fn given_another_program_should_not_take_it_for_the_app() {
        let me = super::super::mach::token_of(std::process::id()).unwrap();
        assert!(code_of(&me).is_ok());
        assert!(TheApp::default().check(&me).is_err());
        // Its signature is whole, but it isn't hardened.
        let why = check(&me, "identifier exists or !(identifier exists)");
        assert!(why.is_err());
        // The same process, had it run another program meanwhile.
        let mut later = me;
        later[28] ^= 1;
        assert!(code_of(&later).is_err());
    }
}
