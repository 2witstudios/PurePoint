//! Writes the version into `pu-engine.exe`, where Windows shows it. A PC can
//! have two of them, the app's and the one of `pu`, and an update can leave an
//! older one running, so each says which it is.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PU_RELEASE_VERSION");
    let to_msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !cfg!(windows) || !to_msvc {
        return;
    }
    // As `pu_core::VERSION`.
    let version = std::env::var("PU_RELEASE_VERSION")
        .or_else(|_| std::env::var("CARGO_PKG_VERSION"))
        .expect("cargo sets it");
    let numbers = version.split(['-', '+']).next().unwrap_or_default();
    let packed = numbers
        .split('.')
        .map(|part| part.parse::<u16>().expect("a version of numbers"))
        .chain([0; 4])
        .take(4)
        .fold(0, |all, part| all << 16 | u64::from(part));
    // The release names its version, and a Windows dry run is 0.0.0. Any
    // other build is marked as a trial, whatever its number.
    let is_release = std::env::var("PU_RELEASE_VERSION").as_deref() == Ok(numbers) && packed != 0;
    let trial = if is_release {
        0
    } else {
        winresource::VersionInfo::VS_FF_PRERELEASE
    };
    let mut about = winresource::WindowsResource::new();
    about
        .set("ProductName", "PurePoint")
        .set("FileDescription", "PurePoint daemon")
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set_version_info(winresource::VersionInfo::FILEVERSION, packed)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed)
        .set_version_info(winresource::VersionInfo::FILEFLAGS, trial);
    about
        .compile_for("pu-engine")
        .expect("the version can be written into pu-engine.exe");
}
