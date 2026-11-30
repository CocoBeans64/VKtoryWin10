//! Link settings for `victory.exe`.
//!
//! The title's memory reservations start at 4 GiB (`victory-hle` xmem),
//! and an x64 exe's default image base is 0x1_4000_0000 (5 GiB). Where the
//! loader keeps that base (Wine does not randomise it), the title's memory
//! is placed around our image, and a replay process with a different-sized
//! exe cannot put title memory back at its addresses
//! (`docs/frame-capture.md`). A base high above the title's range keeps our
//! image out of it; relocation (`/DYNAMICBASE`) still applies on Windows.

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("-windows-msvc") {
        println!("cargo:rustc-link-arg-bin=victory=/BASE:0x7FF600000000");
        println!("cargo:rustc-link-arg-bin=victory=/HIGHENTROPYVA");
        // The Agility SDK's names (src/main.rs), where the D3D12 loader looks.
        println!("cargo:rustc-link-arg-bin=victory=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bin=victory=/EXPORT:D3D12SDKPath,DATA");
    }
}
