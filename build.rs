use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[cfg(feature = "iso")]
mod iso;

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

    // 1. Regenerate the embedded wallpaper when the PNG changes.
    println!("cargo:rerun-if-changed=wallpaper.png");
    let png_path = PathBuf::from("wallpaper.png");
    let raw_path = PathBuf::from("kernel/src/gui/wallpaper.raw");
    let meta_path = PathBuf::from("kernel/src/gui/wallpaper_meta.rs");
    if png_path.exists() {
        let stale = || -> bool {
            let Ok(meta_mtime) = fs::metadata(&meta_path).and_then(|m| m.modified()) else {
                return true;
            };
            match fs::metadata(&png_path).and_then(|m| m.modified()) {
                Ok(png_mtime) => png_mtime > meta_mtime,
                Err(_) => true,
            }
        };
        if stale() {
            generate_wallpaper(&png_path, &raw_path, &meta_path);
        }
    }

    // 1b. Regenerate the embedded troll image and test sound.
    println!("cargo:rerun-if-changed=troll.png");
    println!("cargo:rerun-if-changed=faaah.mp3");
    let troll_png = PathBuf::from("troll.png");
    let troll_raw = PathBuf::from("kernel/src/gui/troll.raw");
    let troll_meta = PathBuf::from("kernel/src/gui/troll_meta.rs");
    if troll_png.exists() && is_stale(&troll_png, &troll_meta) {
        generate_troll(&troll_png, &troll_raw, &troll_meta);
    }
    let mp3 = PathBuf::from("faaah.mp3");
    let pcm_raw = PathBuf::from("kernel/src/ac97_pcm.raw");
    let pcm_meta = PathBuf::from("kernel/src/ac97_pcm_meta.rs");
    if mp3.exists() && is_stale(&mp3, &pcm_meta) {
        generate_audio(&mp3, &pcm_raw, &pcm_meta);
    }

    // 1c. Copy the MT7902 Wi-Fi firmware from this machine, if it has it.
    copy_wifi_firmware();

    // 2. Build the kernel. We run cargo as a subprocess with the working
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

    // 3. With `--features iso`, also make a CD image, for example for Ventoy.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=iso.rs");
    #[cfg(feature = "iso")]
    create_iso(&kernel_path, &out_dir);

    // Pass the image path to the launcher.
    println!("cargo:rustc-env=BIOS_PATH={}", bios_path.display());
}

/// Writes `vibecoded-os.iso`, which boots on UEFI computers.
#[cfg(feature = "iso")]
fn create_iso(kernel: &std::path::Path, out_dir: &std::path::Path) {
    let (partition, folder) = (out_dir.join("efi.img"), out_dir.join("efi"));
    let images = bootloader::DiskImageBuilder::new(kernel.to_path_buf());
    images.create_uefi_fat_partition(&partition).expect("failed to create the UEFI image");
    images.create_uefi_tftp_folder(&folder).expect("failed to extract the UEFI bootloader");
    let read = |path: &std::path::Path| fs::read(path).expect("failed to read a boot image");
    let image = iso::build(&read(&partition), &read(&folder.join("bootloader")));
    fs::write("vibecoded-os.iso", image).expect("failed to write vibecoded-os.iso");
}

/// Copies the MT7902 firmware out of the build machine's linux-firmware package
/// (or the directory in `MT7902_FIRMWARE_DIR`) into the kernel source tree,
/// where the kernel embeds it with `include_bytes!`. If it is missing, empty
/// files are written and the kernel is built without working Wi-Fi.
fn copy_wifi_firmware() {
    println!("cargo:rerun-if-env-changed=MT7902_FIRMWARE_DIR");
    let from = PathBuf::from(
        std::env::var_os("MT7902_FIRMWARE_DIR").unwrap_or("/lib/firmware/mediatek".into()),
    );
    let to = PathBuf::from("kernel/src/mt7902/firmware");
    fs::create_dir_all(&to).expect("failed to create the firmware directory");
    let files = [
        ("WIFI_MT7902_patch_mcu_1_1_hdr.bin", "patch.bin"),
        ("WIFI_RAM_CODE_MT7902_1.bin", "ram.bin"),
    ];
    let mut found = files.map(|(name, _)| read_firmware(&from.join(name)));
    if found.iter().any(Option::is_none) {
        println!("cargo:warning=MT7902 firmware not found, so the kernel will have no Wi-Fi");
        found = [None, None];
    }
    for ((_, name), data) in files.iter().zip(found) {
        let (path, data) = (to.join(name), data.unwrap_or_default());
        // Leave unchanged files alone so they do not trigger a rebuild.
        if fs::read(&path).ok().as_ref() != Some(&data) {
            fs::write(&path, &data).expect("failed to write the firmware");
        }
    }
}

/// Reads a firmware file, which distributions may ship zstd-compressed.
fn read_firmware(path: &std::path::Path) -> Option<Vec<u8>> {
    if let Ok(data) = fs::read(path) {
        return Some(data);
    }
    let packed = path.with_extension("bin.zst");
    let out = packed
        .exists()
        .then(|| Command::new("zstd").arg("-dqc").arg(&packed).output())?
        .ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

/// Decodes `wallpaper.png` and writes the raw RGB pixels (and a Rust source
/// file with the dimensions) into the kernel source tree, where the kernel
/// embeds them with `include_bytes!`.
fn generate_wallpaper(png_path: &std::path::Path, raw_path: &std::path::Path, meta_path: &std::path::Path) {
    let file = fs::File::open(png_path).expect("failed to open wallpaper.png");
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .expect("failed to decode wallpaper.png header");
    let mut buffer = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buffer)
        .expect("failed to decode wallpaper.png frame");
    let w = info.width as usize;
    let h = info.height as usize;
    let bytes = &buffer[..info.buffer_size()];

    // Normalize to 3 bytes per pixel (RGB).
    let rgb: Vec<u8> = match info.color_type {
        png::ColorType::Rgb => bytes.to_vec(),
        png::ColorType::Rgba => bytes
            .chunks_exact(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        png::ColorType::Grayscale => bytes.iter().flat_map(|&g| [g, g, g]).collect(),
        png::ColorType::GrayscaleAlpha => bytes
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0]])
            .collect(),
        _ => panic!("unsupported wallpaper pixel format"),
    };
    assert_eq!(rgb.len(), w * h * 3, "wallpaper size mismatch");

    fs::write(raw_path, &rgb).expect("failed to write wallpaper.raw");
    let meta = format!(
        "// Generated by the root build script from wallpaper.png. Do not edit.\n\
         pub const WALLPAPER_W: usize = {w};\n\
         pub const WALLPAPER_H: usize = {h};\n\
         pub const WALLPAPER_RGB: &[u8] = include_bytes!(\"wallpaper.raw\");\n"
    );
    fs::write(meta_path, meta).expect("failed to write wallpaper_meta.rs");
}

/// Returns `true` if `out_path` is missing or older than `src_path`.
fn is_stale(src_path: &std::path::Path, out_path: &std::path::Path) -> bool {
    let Ok(meta_mtime) = fs::metadata(out_path).and_then(|m| m.modified()) else {
        return true;
    };
    match fs::metadata(src_path).and_then(|m| m.modified()) {
        Ok(src_mtime) => src_mtime > meta_mtime,
        Err(_) => true,
    }
}

/// Decodes `troll.png` into raw RGB (alpha composited over white) and writes
/// the pixels plus a dimensions meta file into the kernel source tree.
fn generate_troll(png_path: &std::path::Path, raw_path: &std::path::Path, meta_path: &std::path::Path) {
    let file = fs::File::open(png_path).expect("failed to open troll.png");
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .expect("failed to decode troll.png header");
    let mut buffer = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buffer)
        .expect("failed to decode troll.png frame");
    let w = info.width as usize;
    let h = info.height as usize;
    let bytes = &buffer[..info.buffer_size()];

    let rgb: Vec<u8> = match info.color_type {
        png::ColorType::Rgb => bytes.to_vec(),
        png::ColorType::Rgba => bytes
            .chunks_exact(4)
            .map(|p| {
                let (r, g, b, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32);
                // Composite over white.
                [
                    ((r * a + 255 * (255 - a)) / 255) as u8,
                    ((g * a + 255 * (255 - a)) / 255) as u8,
                    ((b * a + 255 * (255 - a)) / 255) as u8,
                ]
            })
            .flatten()
            .collect(),
        _ => panic!("unsupported troll.png pixel format"),
    };
    assert_eq!(rgb.len(), w * h * 3, "troll size mismatch");

    fs::write(raw_path, &rgb).expect("failed to write troll.raw");
    let meta = format!(
        "// Generated by the root build script from troll.png. Do not edit.\n\
         pub const TROLL_W: usize = {w};\n\
         pub const TROLL_H: usize = {h};\n\
         pub const TROLL_RGB: &[u8] = include_bytes!(\"troll.raw\");\n"
    );
    fs::write(meta_path, meta).expect("failed to write troll_meta.rs");
}

/// Decodes `faaah.mp3` into raw 48000 Hz stereo 16-bit little-endian PCM and
/// writes it plus a length meta file into the kernel source tree.
fn generate_audio(mp3_path: &std::path::Path, pcm_path: &std::path::Path, meta_path: &std::path::Path) {
    let file = fs::File::open(mp3_path).expect("failed to open faaah.mp3");
    let mut decoder = minimp3::Decoder::new(std::io::BufReader::new(file));
    let mut pcm: Vec<i16> = Vec::new();
    let mut src_rate = 44100usize;
    let mut channels = 2usize;
    loop {
        match decoder.next_frame() {
            Ok(frame) => {
                src_rate = frame.sample_rate as usize;
                channels = frame.channels as usize;
                pcm.extend_from_slice(&frame.data);
            }
            Err(minimp3::Error::Eof) => break,
            Err(e) => panic!("failed to decode faaah.mp3: {e:?}"),
        }
    }
    assert!(channels >= 1 && src_rate > 0);
    assert!(!pcm.is_empty(), "faaah.mp3 decoded to silence");

    // Resample to 48000 Hz (linear interpolation) so playback speed is exact.
    const OUT_RATE: usize = 48000;
    let frames = pcm.len() / channels;
    let out_frames = (frames as f64 * OUT_RATE as f64 / src_rate as f64) as usize;
    let ratio = OUT_RATE as f64 / src_rate as f64;
    let mut out: Vec<i16> = Vec::with_capacity(out_frames * channels);
    for i in 0..out_frames {
        let t = i as f64 / ratio;
        let i0 = t as usize;
        let frac = t - i0 as f64;
        let i1 = (i0 + 1).min(frames - 1);
        for ch in 0..channels {
            let s0 = pcm[i0 * channels + ch] as f64;
            let s1 = pcm[i1 * channels + ch] as f64;
            out.push((s0 + (s1 - s0) * frac).round() as i16);
        }
    }

    let mut bytes = Vec::with_capacity(out.len() * 2);
    for sample in out {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(pcm_path, &bytes).expect("failed to write ac97_pcm.raw");
    let meta = format!(
        "// Generated by the root build script from faaah.mp3. Do not edit.\n\
         pub const FAAAH_LEN: usize = {};\n",
        bytes.len()
    );
    fs::write(meta_path, meta).expect("failed to write ac97_pcm_meta.rs");
}
