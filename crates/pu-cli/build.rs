// Windows gives a program's main thread 1 MiB of stack; Linux and macOS give 8 MiB.
// `pu` parses a very large clap command tree on the main thread, and debug builds
// overflow 1 MiB there. Reserve 8 MiB for the `pu` binary on Windows to match.
fn main() {
    const STACK_BYTES: u32 = 8 * 1024 * 1024;
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "windows" {
        match env.as_str() {
            "msvc" => println!("cargo:rustc-link-arg-bin=pu=/STACK:{STACK_BYTES}"),
            "gnu" => println!("cargo:rustc-link-arg-bin=pu=-Wl,--stack,{STACK_BYTES}"),
            _ => {}
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
