use std::path::PathBuf;
use std::process::Command;

/// Build script of the `vibecoded-os` package.
///
/// This script is invoked by Cargo whenever the package (or anything it
/// depends on) is built. It has two jobs:
///
/// 1. Build the kernel for the `x86_64-unknown-none` target by invoking a
///    nested `cargo build` inside the `kernel/` directory. The kernel is a
///    freestanding binary so it is not linked into this package; instead we
///    only consume its compiled ELF file.
/// 2. Use the `bootloader` crate to combine that ELF with the BIOS
///    bootloader into a raw disk image that QEMU can boot.
///
/// The resulting image path is exported to the `BIOS_PATH` environment
/// variable so that `src/main.rs` (the QEMU launcher) can find it at
/// compile time.
fn main() {
    // Cargo sets OUT_DIR; build scripts should place all output files there.
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());

    // 1. Build the kernel. We run cargo as a subprocess with the working
    //    directory set to `kernel/` so that Cargo picks up the kernel's own
    //    config and target settings.
    println!("cargo:rerun-if-changed=kernel");
    let status = Command::new("cargo")
        .args(["build", "--release"])
        .current_dir("kernel")
        .status()
        .expect("failed to run `cargo build` for the kernel");
    assert!(status.success(), "kernel build failed");

    let kernel_path = PathBuf::from(
        "kernel/target/x86_64-unknown-none/release/vibecodedkernelultramaxlooksmaxxing",
    );
    assert!(
        kernel_path.exists(),
        "kernel ELF not found at {:?}",
        kernel_path
    );

    // 2. Combine the kernel with the BIOS bootloader into a bootable image.
    let bios_path = out_dir.join("bios.img");
    bootloader::BiosBoot::new(&kernel_path)
        .create_disk_image(&bios_path)
        .expect("failed to create BIOS disk image");

    // Pass the image path to the launcher.
    println!("cargo:rustc-env=BIOS_PATH={}", bios_path.display());
}
