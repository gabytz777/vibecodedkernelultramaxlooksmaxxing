# vibecodedkernelultramaxlooksmaxxing

An educational x86_64 operating system kernel written in Rust. It boots a
real 64-bit kernel in QEMU with a framebuffer console, PS/2 keyboard, an
in-memory filesystem, a process scheduler, and an interactive shell.

## What is this?

A from-scratch, `no_std` kernel for the x86_64 architecture:

- **Boot**: the `bootloader` crate loads the kernel ELF into memory and hands
  it a `BootInfo` structure (physical memory map, framebuffer, ramdisk).
- **Memory**: physical memory map, paging (4-level), and a bump + linked-list
  heap allocator so the kernel can use `alloc` types (`String`, `Vec`, `Box`).
- **CPU**: GDT with a TSS, IDT with 256 entries, PIC remapped, PIT timer at
  100 Hz, PS/2 keyboard driver.
- **Graphics**: 1280x720 32-bit framebuffer console with 8x8 glyphs, colored
  banner, blinking cursor, scrolling, and command history / completion.
- **Filesystem**: an in-memory `ramfs` seeded with a small tree, plus an
  emulated block RAM disk (`/dev/ramdisk0`) with its own superblock format.
- **Processes**: a cooperative scheduler with background "processes"
  (functions the kernel can spawn and tick between input).
- **Shell**: a real line editor (left/right/home/end/backspace, history with
  up/down, Tab completion, `$VAR` expansion) and 60+ builtin commands.

## Requirements

- **Rust**: the pinned toolchain (see `rust-toolchain.toml`) — nightly with
  the `rust-src`, `llvm-tools`, `rustfmt`, and `clippy` components, and the
  `x86_64-unknown-none` target. Run once if needed:

  ```sh
  rustup component add llvm-tools-preview rust-src
  rustup target add x86_64-unknown-none
  ```

- **QEMU**: `qemu-system-x86_64` (the BIOS `.img` boots in QEMU). On Windows
  a portable build in `C:\Users\gab\qemu\` is detected automatically, but any
  of these works:

  - a `QEMU` environment variable pointing at the binary,
  - `qemu-system-x86_64` on `PATH`,
  - or one of the known install locations baked into `src/main.rs`.

## How to run

From the repository root:

```sh
cargo run
```

That does everything: builds the kernel for `x86_64-unknown-none` (nested
`cargo build` inside `kernel/`), combines the ELF with the BIOS bootloader
into `bios.img` (via `build.rs`), then boots it in QEMU with the serial
console attached.

The first build takes a minute or more. It looks stuck at
`bootloader(build)` for most of that time, because the bootloader compiles
itself without printing anything. Let it finish: stopping it starts that step
over.

You should see the QEMU window with the banner, the `/etc/motd` message, and
a shell prompt:

```
user@vibecoded:/# _
```

Type `help` for the full command list, or jump straight in:

```sh
help                  # list all commands
neofetch              # system info logo
tree                  # show the filesystem
cat /etc/motd         # read a file
calc 2+2*2            # arithmetic (prints 6)
meminfo               # memory + heap usage
cpu                   # CPU details
gdtinfo / idtinfo     # CPU tables
screenfetch           # alias of neofetch
clear                 # clear the screen
shutdown              # power off (also: exit / poweroff)
```

Line editing: arrow keys move the cursor, Up/Down recall history, Tab
completes commands, Ctrl+C cancels the current line.

## Booting manually

`cargo run` uses the launcher in `src/main.rs`. To boot the image directly:

```sh
qemu-system-x86_64 -drive "format=raw,file=target/debug/build/vibecoded-os/*/out/bios.img" \
  -serial mon:stdio \
  -m 128M \
  -device isa-debug-exit,iobase=0xf4,iosize=0x04
```

- `-serial mon:stdio` shows the kernel's debug log (COM1) next to the window;
  the `shutdown` command also needs the `isa-debug-exit` device to power QEMU
  off cleanly.

### Headless / automated testing

The kernel can be driven over QEMU's monitor without a window:

```sh
qemu-system-x86_64 -drive "format=raw,file=<bios.img>" \
  -serial file:serial.log \
  -m 128M \
  -display none \
  -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
  -monitor tcp:127.0.0.1:4444,server,nowait
```

Then talk to the monitor on port `4444`:

```text
sendkey h           # inject a keypress
screendump shot.ppm # capture the framebuffer as a PPM
```

## Project layout

```text
kernel/                       the kernel itself (no_std, freestanding)
  src/
    main.rs / kernel.rs       entry point and boot sequence
    boot.rs                   BootInfo helpers (memory map, offset)
    memory.rs / paging.rs     physical memory + page tables
    allocator.rs              heap allocator
    gdt.rs / interrupts.rs    CPU tables and IRQ dispatch
    timer.rs                  PIT driver (100 Hz ticks)
    keyboard.rs               PS/2 scancode driver + key events
    pointer/                  USB mice (xHCI) and I2C touchpads
    pci.rs                    PCI configuration space
    terminal.rs               framebuffer console + line editor
    vga.rs / framebuffer.rs   text/graphics output
    mt7902/                   MediaTek MT7902 Wi-Fi driver, WPA2 and DHCP
    serial.rs                 COM1 debug console + dmesg log
    filesystem.rs             in-memory ramfs
    ramdisk.rs                emulated block RAM disk
    scheduler.rs / process.rs cooperative scheduler
    shell.rs / commands.rs    shell loop + 60+ commands
    utils.rs                  cpuid, parsing, ring buffer
tests/mt7902-sim/             runs the Wi-Fi driver against a simulated chip
tests/pointer-sim/            runs the touchpad driver against a simulated one
build.rs                      builds the kernel and creates bios.img
iso.rs                        writes the CD image (`--features iso`)
src/main.rs                   QEMU launcher (cargo run)
vibecoded-ac97/               the AC'97 audio driver, available standalone
vibecoded-ps2/                PS/2 keyboard+mouse drivers, available standalone
kernel/src/gui/               win9x-style desktop env, available standalone
```

## ISO for Ventoy, CDs and USB sticks

```sh
cargo build --features iso
```

This writes `vibecoded-os.iso` to the repository root. Copy it onto a
[Ventoy](https://www.ventoy.net) stick and pick it from the menu, or write it
straight to a stick. It starts on 64-bit UEFI computers, with Secure Boot turned
off. For an old BIOS computer, use `bios.img` instead.

It has started from a Ventoy stick on an Asus E1504FA laptop. If your build
machine had the Wi-Fi firmware, the ISO contains it.

## Mice and touchpads

- **USB mice** work when they are plugged straight into the computer, not into
  a hub, and can be plugged in at any time.
- **Touchpads**: only the one in the Asus E1504FA (AMD Ryzen 7020). It moves the
  cursor and clicks; there are no gestures or scrolling.
- **PS/2 mice**, which QEMU also has, work as before.

`mouse` in the shell lists what was found and shows whether reports arrive. The
USB driver has been tested in QEMU and the touchpad driver against a simulated
touchpad (`cd tests/pointer-sim && cargo test`), not on real hardware yet.

## Wi-Fi (MediaTek MT7902)

For the MT7902 card (PCI `14c3:7902`):

| Command | What it does |
| --- | --- |
| `wifi` | starts the card and lists nearby networks |
| `wifi join <name>` | asks for the password, joins and gets an address |
| `wifi status` | shows the network and the address |
| `wifi leave` | disconnects |
| `wifi stop` | turns the card off |

Put quotes around a name with spaces. The desktop's terminal cannot ask for a
password, so there you type `wifi join <name> <password>`, or press Escape to
use the shell.

- **Networks**: WPA2 with a password, or mixed WPA2/WPA3. Not WPA3-only, open or
  company networks. The connection is a basic one, up to 54 Mbit/s.
- **Not there yet**: anything that uses the connection, such as `ping`.

- **Firmware**: the card needs MediaTek's firmware, which is not in this
  repository. The build copies it from `/lib/firmware/mediatek` (the
  `linux-firmware` package; compressed files need the `zstd` tool), or from the
  directory in the `MT7902_FIRMWARE_DIR` environment variable. Without it the
  kernel still builds, and `wifi` tells you it is missing.
- **Status**: the same scanning commands, from an earlier C version of this
  driver, have worked on a real card. This Rust version, and joining, have only
  been run against the simulated chip and access point so far.
- **Tests**: `cd tests/mt7902-sim && cargo test` runs the driver on your PC
  against a simulated chip and access point. No card or QEMU needed.
- **Licence**: `driver.rs` and `join.rs` in `kernel/src/mt7902/` are adapted from the
  Linux `mt76` driver (BSD-3-Clause-Clear); see `kernel/src/mt7902/LICENSE.mt76`.

## Standalone components

The AC'97 audio driver (`kernel/src/ac97.rs`) is also released as its own
repository: **<https://github.com/gabytz777/vibecoded-ac97>**. It is
kernel-agnostic: any `no_std` x86_64 kernel can use it by installing a few
platform hooks (frame allocator, direct-map translation, logging). The
standalone crate is licensed under the *vibecoded-ac97 Attribution License*,
which requires crediting that repository; the copy of the driver kept in this
kernel is the same code and credits it accordingly (see the module docs in
`kernel/src/ac97.rs`). See the crate's README for usage instructions.

The PS/2 keyboard and mouse drivers (`kernel/src/keyboard.rs` and
`kernel/src/mouse.rs`) are likewise released standalone as
**<https://github.com/gabytz777/vibecoded-ps2>** under the *vibecoded-ps2
Attribution License*. The standalone crate is kernel-agnostic (only an
optional `log` / `idle` hook pair) and works with QEMU's default PS/2
devices; the copies kept in this kernel are the same code and credit it in
their module docs.

The whole GUI desktop (`kernel/src/gui/`: window manager, widgets and the
demo apps) is extracted standalone as
**<https://github.com/gabytz777/vibecoded-desktop>** under the
*vibecoded-desktop Attribution License*. The standalone crate is
freestanding (`no_std`) and talks to its host only through a `Host` trait,
with the PS/2 event types provided by *vibecoded-ps2*; a host that
just supplies pixels still gets a working desktop. The copies kept in this
kernel are the same code and credit it in the module docs of
`kernel/src/gui/mod.rs`.

## How it works (short version)

1. The BIOS boots the `bootloader` stage binaries, which set up 64-bit mode,
   map the kernel, and pass a `BootInfo` struct.
2. The kernel reads the physical memory map, initializes paging and its heap,
   then loads the GDT, IDT, PIC, PIT, and keyboard.
3. A ramfs is mounted, the RAM disk is formatted, and interrupts are enabled.
4. The shell starts; every keypress is translated from a PS/2 scancode to a
   key event and fed to the line editor. Enter runs the command.

## Troubleshooting

- **`failed to start qemu-system-x86_64`** — QEMU is not on `PATH` and not in
  a known location. Set `QEMU` to the full path of `qemu-system-x86_64`, or
  put its directory on `PATH`.
- **`kernel build failed`** — missing components/target. Run the `rustup`
  commands in Requirements.
- **Port 4444 in use** — a previous headless QEMU is still running. Kill it:
  `Get-Process qemu-system-x86_64 | Stop-Process -Force`.
- **Everything is in RAM** — files created in the shell vanish on reboot;
  that is expected for a ramfs.
