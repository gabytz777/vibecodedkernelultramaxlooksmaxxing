//! Writes a CD image that boots on UEFI computers, for example from a Ventoy
//! stick. Included by `build.rs`.
//!
//! The layout follows ISO 9660 and the El Torito boot specification. There is
//! also a partition table, so that the image starts from a USB stick that it
//! was written to directly.

const SECTOR: usize = 2048;

// Where everything is, in sectors. The boot image follows.
const VOLUME: usize = 16;
const BOOT_RECORD: usize = 17;
const END_MARK: usize = 18;
const CATALOG: usize = 19;
const PATHS_LITTLE: usize = 20;
const PATHS_BIG: usize = 21;
const ROOT: usize = 22;
const EFI: usize = 23;
const EFI_BOOT: usize = 24;
const PARTITION: usize = 25;

/// Numbers are stored in both byte orders.
fn both16(v: u16) -> Vec<u8> {
    [v.to_le_bytes(), v.to_be_bytes()].concat()
}
fn both32(v: usize) -> Vec<u8> {
    [(v as u32).to_le_bytes(), (v as u32).to_be_bytes()].concat()
}

fn directory_record(name: &[u8], sector: usize, size: usize, directory: bool) -> Vec<u8> {
    let mut r = vec![0, 0];
    r.extend(both32(sector));
    r.extend(both32(size));
    r.extend([125, 1, 1, 0, 0, 0, 0]); // a fixed date, for repeatable builds
    r.extend([(directory as u8) << 1, 0, 0]);
    r.extend(both16(1));
    r.push(name.len() as u8);
    r.extend(name);
    r.resize(r.len().next_multiple_of(2), 0);
    r[0] = r.len() as u8;
    r
}

fn directory(own: usize, parent: usize, entry: Vec<u8>) -> Vec<u8> {
    let this = directory_record(&[0], own, SECTOR, true);
    [this, directory_record(&[1], parent, SECTOR, true), entry].concat()
}

fn path_table(order: fn(u32) -> [u8; 4]) -> Vec<u8> {
    let mut t = Vec::new();
    for (name, sector, parent) in [(&b"\0"[..], ROOT, 1), (b"EFI", EFI, 1), (b"BOOT", EFI_BOOT, 2)] {
        t.extend([name.len() as u8, 0]);
        t.extend(order(sector as u32));
        // The parent is a 16-bit number in the same byte order.
        let wide = order(parent);
        t.extend(if wide[0] != 0 { [wide[0], wide[1]] } else { [wide[2], wide[3]] });
        t.extend(name);
        t.resize(t.len().next_multiple_of(2), 0);
    }
    t
}

/// `efi_partition` is a FAT image that holds the UEFI bootloader and the
/// kernel. `efi_loader` is listed as an ordinary file, because some tools look
/// for it.
pub fn build(efi_partition: &[u8], efi_loader: &[u8]) -> Vec<u8> {
    let loader_at = PARTITION + efi_partition.len().div_ceil(SECTOR);
    let total = (loader_at + efi_loader.len().div_ceil(SECTOR)).next_multiple_of(512);
    let efi_blocks = efi_partition.len().div_ceil(512);
    assert!(efi_blocks <= u16::MAX as usize, "the UEFI boot image is too large");

    let mut iso = vec![0u8; total * SECTOR];
    let mut put = |sector: usize, data: &[u8]| {
        iso[sector * SECTOR..][..data.len()].copy_from_slice(data);
    };

    let paths = path_table(u32::to_le_bytes);
    let mut v = b"\x01CD001\x01\0".to_vec();
    v.extend([b' '; 32]);
    v.extend(format!("{:32}", "VIBECODED_OS").bytes());
    v.extend([0; 8]);
    v.extend(both32(total));
    v.extend([0; 32]);
    v.extend([both16(1), both16(1), both16(SECTOR as u16), both32(paths.len())].concat());
    v.extend((PATHS_LITTLE as u32).to_le_bytes());
    v.extend([0; 4]);
    v.extend((PATHS_BIG as u32).to_be_bytes());
    v.extend([0; 4]);
    v.extend(directory_record(&[0], ROOT, SECTOR, true));
    v.extend([b' '; 4 * 128 + 3 * 37]);
    for date in [b"2025010100000000\0", b"2025010100000000\0", b"0000000000000000\0", b"0000000000000000\0"] {
        v.extend(date);
    }
    v.push(1);
    put(VOLUME, &v);

    let mut b = b"\0CD001\x01EL TORITO SPECIFICATION".to_vec();
    b.resize(71, 0);
    b.extend((CATALOG as u32).to_le_bytes());
    put(BOOT_RECORD, &b);
    put(END_MARK, b"\xffCD001\x01");

    // The catalog has one entry, for UEFI (platform 0xef).
    let mut c = vec![0u8; 64];
    c[..2].copy_from_slice(&[1, 0xef]);
    c[30..32].copy_from_slice(&[0x55, 0xaa]);
    let sum = c[..32].chunks(2).fold(0u16, |s, w| s.wrapping_add(u16::from_le_bytes([w[0], w[1]])));
    c[28..30].copy_from_slice(&sum.wrapping_neg().to_le_bytes());
    c[32] = 0x88;
    c[38..40].copy_from_slice(&(efi_blocks as u16).to_le_bytes());
    c[40..44].copy_from_slice(&(PARTITION as u32).to_le_bytes());
    put(CATALOG, &c);

    put(PATHS_LITTLE, &paths);
    put(PATHS_BIG, &path_table(u32::to_be_bytes));
    put(ROOT, &directory(ROOT, ROOT, directory_record(b"EFI", EFI, SECTOR, true)));
    put(EFI, &directory(EFI, ROOT, directory_record(b"BOOT", EFI_BOOT, SECTOR, true)));
    let file = directory_record(b"BOOTX64.EFI;1", loader_at, efi_loader.len(), false);
    put(EFI_BOOT, &directory(EFI_BOOT, EFI, file));
    put(PARTITION, efi_partition);
    put(loader_at, efi_loader);

    // A partition table with the UEFI partition (type 0xef).
    let mut p = vec![0, 0xfe, 0xff, 0xff, 0xef, 0xfe, 0xff, 0xff];
    p.extend((PARTITION as u32 * 4).to_le_bytes());
    p.extend((efi_blocks as u32).to_le_bytes());
    iso[446..462].copy_from_slice(&p);
    iso[510..512].copy_from_slice(&[0x55, 0xaa]);
    iso
}
