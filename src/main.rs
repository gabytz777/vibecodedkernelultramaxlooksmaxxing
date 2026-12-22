use std::path::PathBuf;
use std::process::Command;

/// QEMU launcher for `vibecodedkernelultramaxlooksmaxxing`.
///
/// The bootable BIOS disk image is created by `build.rs` and its path is
/// baked into this binary via the `BIOS_PATH` environment variable.
///
/// Usage:
///   cargo run            # build everything and boot the kernel in QEMU
fn main() {
    let bios_path = env!("BIOS_PATH");

    let qemu = find_qemu();
    let mut cmd = Command::new(qemu);
    // Boot the raw BIOS disk image.
    cmd.arg("-drive").arg(format!("format=raw,file={bios_path}"));
    // Send serial output to the console; the kernel logs to COM1.
    cmd.arg("-serial").arg("mon:stdio");
    // Give the kernel a reasonable amount of RAM.
    cmd.arg("-m").arg("128M");
    // Let the kernel shut QEMU down through the isa-debug-exit device.
    cmd.arg("-device")
        .arg("isa-debug-exit,iobase=0xf4,iosize=0x04");
    // The Intel 82801AA AC'97 sound card, which the kernel's ac97 driver
    // uses to play the embedded "faaah" clip. Set AUDIO_DRIVER=none to boot
    // silently on machines without a working audio backend.
    let audio_driver = std::env::var("AUDIO_DRIVER").unwrap_or_else(|_| default_audio_driver().to_string());
    cmd.arg("-audiodev")
        .arg(format!("id=audio,driver={audio_driver}"));
    cmd.arg("-device").arg("AC97,audiodev=audio");

    let mut child = cmd.spawn().expect("failed to start qemu-system-x86_64");
    let _ = child.wait();
}

/// Picks a QEMU audio backend that exists on this machine. QEMU refuses to
/// start when it is given one that does not.
fn default_audio_driver() -> &'static str {
    if cfg!(windows) {
        return "dsound";
    }
    if cfg!(target_os = "macos") {
        return "coreaudio";
    }
    // On Linux, use the sound server that is running, if QEMU supports it.
    let supported = Command::new(find_qemu())
        .args(["-audiodev", "help"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default());
    [("pipewire", "pipewire-0"), ("pa", "pulse/native")]
        .into_iter()
        .find(|(name, socket)| {
            supported.lines().any(|l| l.trim() == *name) && runtime.join(socket).exists()
        })
        .map_or("none", |(name, _)| name)
}

/// Locates a QEMU binary: an explicit `QEMU` environment variable, the `PATH`,
/// or a handful of common install locations.
fn find_qemu() -> PathBuf {
    if let Some(explicit) = std::env::var_os("QEMU") {
        return PathBuf::from(explicit);
    }
    if let Some(found) = which("qemu-system-x86_64") {
        return found;
    }
    if let Some(found) = which("qemu-system-x86_64.exe") {
        return found;
    }
    for candidate in [
        r"C:\Users\gab\qemu\qemu-system-x86_64.exe",
        r"C:\Program Files\qemu\qemu-system-x86_64.exe",
        r"C:\Program Files (x86)\qemu\qemu-system-x86_64.exe",
        "/usr/bin/qemu-system-x86_64",
        "/usr/local/bin/qemu-system-x86_64",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    panic!("qemu-system-x86_64 not found; install it or set the QEMU env var");
}

/// Searches `PATH` for an executable named `name`.
fn which(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
