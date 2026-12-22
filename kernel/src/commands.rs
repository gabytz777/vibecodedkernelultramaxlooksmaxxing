//! # commands.rs
//!
//! The shell's built-in command implementations. Every command is a small,
//! self-contained function that prints its output to the terminal.
//!
//! The entry point is [`execute`], which dispatches on the first argument.

use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;
use core::arch::asm;

use crate::alloc;
use crate::filesystem as fs;
use crate::gdt;
use crate::interrupts;
use crate::memory;
use crate::ramdisk;
use crate::scheduler;
use crate::terminal;
use crate::timer;
use crate::utils;
use crate::{kprint, kprintln};

/// KERNEL_VERSION
pub const KERNEL_NAME: &str = "vibecodedkernelultramaxlooksmaxxing";
/// KERNEL_RELEASE
pub const KERNEL_RELEASE: &str = "0.1.0";
/// MACHINE
pub const MACHINE: &str = "x86_64";
/// OS
pub const OS_NAME: &str = "vibecoded";

/// Description of one command, used by `help`.
pub struct CommandSpec {
    pub name: &'static str,
    pub usage: &'static str,
    pub description: &'static str,
}

/// The list of all commands.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec { name: "help", usage: "help [command]", description: "Show this help or help for a single command" },
    CommandSpec { name: "about", usage: "about", description: "Show information about this kernel" },
    CommandSpec { name: "version", usage: "version", description: "Show kernel version" },
    CommandSpec { name: "clear", usage: "clear", description: "Clear the screen" },
    CommandSpec { name: "echo", usage: "echo [-n] <text>", description: "Print text to the screen" },
    CommandSpec { name: "cat", usage: "cat <file>", description: "Print the contents of a file" },
    CommandSpec { name: "ls", usage: "ls [path]", description: "List directory contents" },
    CommandSpec { name: "cd", usage: "cd <path>", description: "Change the current directory" },
    CommandSpec { name: "pwd", usage: "pwd", description: "Print the current directory" },
    CommandSpec { name: "mkdir", usage: "mkdir <path>", description: "Create a directory" },
    CommandSpec { name: "rmdir", usage: "rmdir <path>", description: "Remove an empty directory" },
    CommandSpec { name: "rm", usage: "rm <path>", description: "Remove a file" },
    CommandSpec { name: "touch", usage: "touch <path>", description: "Create an empty file" },
    CommandSpec { name: "cp", usage: "cp <src> <dst>", description: "Copy a file" },
    CommandSpec { name: "mv", usage: "mv <src> <dst>", description: "Move or rename a file" },
    CommandSpec { name: "tree", usage: "tree [path]", description: "Show a tree of directories and files" },
    CommandSpec { name: "df", usage: "df", description: "Show filesystem usage" },
    CommandSpec { name: "meminfo", usage: "meminfo", description: "Show physical memory and heap usage" },
    CommandSpec { name: "cpu", usage: "cpu", description: "Show CPU information" },
    CommandSpec { name: "cpuid", usage: "cpuid", description: "Dump CPUID leaves" },
    CommandSpec { name: "uname", usage: "uname [-a]", description: "Show kernel name and version" },
    CommandSpec { name: "uptime", usage: "uptime", description: "Show how long the system has been running" },
    CommandSpec { name: "time", usage: "time", description: "Show the current (uptime) time" },
    CommandSpec { name: "date", usage: "date", description: "Read the real-time clock (CMOS)" },
    CommandSpec { name: "hexdump", usage: "hexdump <file>", description: "Dump a file as hex and ASCII" },
    CommandSpec { name: "regs", usage: "regs", description: "Print CPU registers" },
    CommandSpec { name: "gdtinfo", usage: "gdtinfo", description: "Show the Global Descriptor Table" },
    CommandSpec { name: "idtinfo", usage: "idtinfo", description: "Show the Interrupt Descriptor Table" },
    CommandSpec { name: "interrupts", usage: "interrupts", description: "Show interrupt configuration" },
    CommandSpec { name: "irq", usage: "irq", description: "Show the PIC / IRQ mask" },
    CommandSpec { name: "lsblk", usage: "lsblk", description: "List block devices" },
    CommandSpec { name: "mkfs", usage: "mkfs [label]", description: "Format the RAM disk" },
    CommandSpec { name: "sleep", usage: "sleep <ms>", description: "Sleep for some milliseconds" },
    CommandSpec { name: "ps", usage: "ps", description: "List running processes" },
    CommandSpec { name: "kill", usage: "kill <pid>", description: "Kill a process" },
    CommandSpec { name: "demo", usage: "demo", description: "Spawn demo background processes" },
    CommandSpec { name: "cowsay", usage: "cowsay <text>", description: "A cow says something" },
    CommandSpec { name: "fortune", usage: "fortune", description: "Print a random fortune" },
    CommandSpec { name: "neofetch", usage: "neofetch", description: "Show a system info logo" },
    CommandSpec { name: "screenfetch", usage: "screenfetch", description: "Alias of neofetch" },
    CommandSpec { name: "keytest", usage: "keytest", description: "Echo keystrokes until Escape" },
    CommandSpec { name: "gui", usage: "gui", description: "Launch the Nova-style win9x GUI desktop" },
    CommandSpec { name: "beep", usage: "beep [freq] [ms]", description: "Beep the PC speaker" },
    CommandSpec { name: "rdtsc", usage: "rdtsc", description: "Read the timestamp counter" },
    CommandSpec { name: "lspci", usage: "lspci", description: "Enumerate the PCI bus" },
    CommandSpec { name: "sndtest", usage: "sndtest", description: "Play the embedded AC97 test sound" },
    CommandSpec { name: "mouse", usage: "mouse", description: "List and test mice and touchpads" },
    CommandSpec { name: "wifi", usage: "wifi [scan|join <name> [password]|status|leave|stop]", description: "List and join Wi-Fi networks (MT7902)" },
    CommandSpec { name: "sysinfo", usage: "sysinfo", description: "Show a full system summary" },
    CommandSpec { name: "hostname", usage: "hostname [name]", description: "Show or set the hostname" },
    CommandSpec { name: "whoami", usage: "whoami", description: "Print the current user" },
    CommandSpec { name: "env", usage: "env", description: "Print environment variables" },
    CommandSpec { name: "export", usage: "export <VAR>=<value>", description: "Set an environment variable" },
    CommandSpec { name: "calc", usage: "calc <expr>", description: "Evaluate an integer expression" },
    CommandSpec { name: "hex", usage: "hex <number>", description: "Convert a number to hexadecimal" },
    CommandSpec { name: "dec", usage: "dec <number>", description: "Convert a number to decimal" },
    CommandSpec { name: "bin", usage: "bin <number>", description: "Convert a number to binary" },
    CommandSpec { name: "oct", usage: "oct <number>", description: "Convert a number to octal" },
    CommandSpec { name: "history", usage: "history", description: "Show command history" },
    CommandSpec { name: "reboot", usage: "reboot", description: "Reboot the system" },
    CommandSpec { name: "shutdown", usage: "shutdown", description: "Power off the system" },
    CommandSpec { name: "exit", usage: "exit", description: "Exit the shell (powers off)" },
];

/// The command dispatcher. Returns `false` when the shell should stop (exit /
/// shutdown / poweroff).
pub fn execute(args: &[String], cwd: &str) -> bool {
    let cmd = args[0].as_str();
    let rest = &args[1..];
    match cmd {
        "help" => help(rest),
        "about" => about(),
        "version" => version(),
        "clear" => terminal::clear(),
        "echo" => echo(rest),
        "cat" => cat(rest, cwd),
        "ls" => ls(rest, cwd),
        "cd" => cd(rest, cwd),
        "pwd" => pwd(cwd),
        "mkdir" => mkdir(rest, cwd),
        "rmdir" => rmdir(rest, cwd),
        "rm" => rm(rest, cwd),
        "touch" => touch(rest, cwd),
        "cp" => cp(rest, cwd),
        "mv" => mv(rest, cwd),
        "tree" => tree(rest, cwd),
        "df" => df(),
        "meminfo" => meminfo(),
        "cpu" | "cpuinfo" => cpu(),
        "cpuid" => cpuid(),
        "uname" => uname(rest),
        "uptime" => uptime(),
        "time" => time(),
        "date" => date(),
        "hexdump" => hexdump(rest, cwd),
        "regs" => regs(),
        "gdtinfo" => gdtinfo(),
        "idtinfo" => idtinfo(),
        "interrupts" => interrupts_cmd(),
        "irq" => irq(),
        "lsblk" => lsblk(),
        "mkfs" => mkfs(rest),
        "blkinfo" | "ramdisk" => kprintln!("{}", ramdisk::info()),
        "sleep" => sleep_cmd(rest),
        "ps" => ps(),
        "kill" => kill(rest),
        "demo" | "background" | "spawn" => demo(),
        "cowsay" => cowsay(rest),
        "fortune" => fortune(),
        "neofetch" | "screenfetch" => neofetch(),
        "keytest" => keytest(),
        "gui" => gui(),
        "beep" => beep(rest),
        "rdtsc" => rdtsc(),
        "lspci" => lspci(),
        "sndtest" => sndtest(),
        "mouse" => crate::pointer::command(),
        "wifi" => crate::mt7902::command(rest),
        "sysinfo" => sysinfo(),
        "hostname" => hostname(rest),
        "whoami" => kprintln!("user"),
        "env" => env(),
        "export" => export(rest),
        "calc" => calc(rest),
        "hex" => base_convert(rest, 16, "hex"),
        "dec" => base_convert(rest, 10, "dec"),
        "bin" => base_convert(rest, 2, "bin"),
        "oct" => base_convert(rest, 8, "oct"),
        "history" => history(),
        "reboot" => {
            kprintln!("Rebooting...");
            reboot();
        }
        "shutdown" | "poweroff" | "exit" => return false,
        _ => {
            kprintln!("Unknown command: {cmd}. Type 'help' for a list.");
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Info commands
// ---------------------------------------------------------------------------

fn help(args: &[String]) {
    if let Some(name) = args.first() {
        if let Some(spec) = COMMANDS.iter().find(|c| c.name == name.as_str()) {
            kprintln!("{} - {}", spec.name, spec.description);
            kprintln!("Usage: {}", spec.usage);
            return;
        }
        kprintln!("No help for unknown command '{name}'.");
        return;
    }
    kprintln!("Available commands:");
    for spec in COMMANDS {
        kprintln!("  {:<12} {}", spec.name, spec.description);
    }
}

fn about() {
    kprintln!(
        "{} {} ({})",
        KERNEL_NAME,
        KERNEL_RELEASE,
        "educational x86_64 kernel in Rust"
    );
    kprintln!("A from-scratch operating system for learning.");
    kprintln!("Memory model: flat 64-bit with paging. Boot: BIOS via bootloader crate.");
    kprintln!("Try: help, tree, cpu, meminfo, gdtinfo, screenfetch, calc 2+2*2");
}

fn version() {
    kprintln!("{} {}", KERNEL_NAME, KERNEL_RELEASE);
}

fn uname(_args: &[String]) {
    let hostname = crate::shell::hostname();
    kprintln!("{} {} {} {} {} {}", OS_NAME, hostname, KERNEL_RELEASE, "generic", MACHINE, "vibecoded");
}

fn uptime() {
    kprintln!(
        "up {} minutes, {} seconds ({} ticks total)",
        timer::seconds() / 60,
        timer::seconds() % 60,
        timer::ticks()
    );
}

fn time() {
    let (h, m, s) = timer::time_of_day();
    kprintln!("uptime time: {h:02}:{m:02}:{s:02}");
}

fn sysinfo() {
    neofetch();
}

// ---------------------------------------------------------------------------
// File commands
// ---------------------------------------------------------------------------

fn join_path(cwd: &str, path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else if cwd == "/" {
        format!("/{path}")
    } else {
        format!("{cwd}/{path}")
    }
}

fn echo(args: &[String]) {
    let mut text = args.join(" ");
    let no_newline = args.first().map(|s| s.as_str()) == Some("-n");
    if no_newline {
        text = args[1..].join(" ");
    }
    // Expand $VAR style environment variables.
    let expanded = expand_vars(&text);
    if no_newline {
        kprint!("{}", expanded);
    } else {
        kprintln!("{}", expanded);
    }
}

fn expand_vars(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find('$') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos + 1..];
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(rest.len());
        let name = &rest[..end];
        rest = &rest[end..];
        let value = match name {
            "HOSTNAME" => crate::shell::hostname(),
            "USER" => "user".to_string(),
            "SHELL" => "/bin/vibesh".to_string(),
            "TERM" => "vibeterm".to_string(),
            "PWD" => crate::shell::cwd(),
            "PATH" => "/bin".to_string(),
            _ => String::new(),
        };
        out.push_str(&value);
    }
    out.push_str(rest);
    out
}

fn cat(args: &[String], cwd: &str) {
    if args.is_empty() {
        kprintln!("Usage: cat <file>");
        return;
    }
    for path in args {
        let full = join_path(cwd, path);
        match fs::read_string(&full) {
            Ok(text) => kprintln!("{}", text.trim_end_matches('\n')),
            Err(e) => kprintln!("cat: {path}: {}", fs_error(e)),
        }
    }
}

fn print_colored(s: &str, color: u8) {
    terminal::set_fg(color);
    kprint!("{s}");
    terminal::set_fg(7);
}

fn ls(args: &[String], cwd: &str) {
    let path = args.first().map(|p| p.as_str()).unwrap_or(".");
    let full = join_path(cwd, path);
    match fs::list(&full) {
        Ok(entries) => {
            for meta in &entries {
                if meta.kind == fs::EntryKind::Directory {
                    print_colored(&format!("{}/", meta.name), 9);
                } else if meta.executable {
                    print_colored(&meta.name, 10);
                } else {
                    print_colored(&meta.name, 7);
                }
                kprintln!();
            }
            kprintln!();
        }
        Err(e) => kprintln!("ls: {path}: {}", fs_error(e)),
    }
}

fn pwd(cwd: &str) {
    kprintln!("{cwd}");
}

fn cd(args: &[String], cwd: &str) {
    let Some(target) = args.first() else {
        return;
    };
    let full = join_path(cwd, target);
    if fs::exists(&full) && fs::is_dir(&full) {
        crate::shell::set_cwd(&full);
    } else {
        kprintln!("cd: {target}: not a directory");
    }
}

fn mkdir(args: &[String], cwd: &str) {
    if args.is_empty() {
        kprintln!("Usage: mkdir <path>");
        return;
    }
    for path in args {
        let full = join_path(cwd, path);
        match fs::create_dir(&full) {
            Ok(()) => {}
            Err(e) => kprintln!("mkdir: {path}: {}", fs_error(e)),
        }
    }
}

fn rmdir(args: &[String], cwd: &str) {
    if args.is_empty() {
        kprintln!("Usage: rmdir <path>");
        return;
    }
    for path in args {
        let full = join_path(cwd, path);
        if fs::is_dir(&full) {
            match fs::remove(&full) {
                Ok(()) => {}
                Err(e) => kprintln!("rmdir: {path}: {}", fs_error(e)),
            }
        } else if fs::exists(&full) {
            kprintln!("rmdir: {path}: not a directory");
        } else {
            kprintln!("rmdir: {path}: no such file or directory");
        }
    }
}

fn rm(args: &[String], cwd: &str) {
    if args.is_empty() {
        kprintln!("Usage: rm <path>");
        return;
    }
    for path in args {
        let full = join_path(cwd, path);
        match fs::remove(&full) {
            Ok(()) => {}
            Err(e) => kprintln!("rm: {path}: {}", fs_error(e)),
        }
    }
}

fn touch(args: &[String], cwd: &str) {
    if args.is_empty() {
        kprintln!("Usage: touch <path>");
        return;
    }
    for path in args {
        let full = join_path(cwd, path);
        match fs::write_file(&full, b"") {
            Ok(()) => {}
            Err(e) => kprintln!("touch: {path}: {}", fs_error(e)),
        }
    }
}

fn cp(args: &[String], cwd: &str) {
    if args.len() < 2 {
        kprintln!("Usage: cp <src> <dst>");
        return;
    }
    let src = join_path(cwd, &args[0]);
    let dst = join_path(cwd, &args[1]);
    match fs::copy(&src, &dst) {
        Ok(()) => {}
        Err(e) => kprintln!("cp: {}", fs_error(e)),
    }
}

fn mv(args: &[String], cwd: &str) {
    if args.len() < 2 {
        kprintln!("Usage: mv <src> <dst>");
        return;
    }
    let src = join_path(cwd, &args[0]);
    let dst = join_path(cwd, &args[1]);
    match fs::rename(&src, &dst) {
        Ok(()) => {}
        Err(e) => kprintln!("mv: {}", fs_error(e)),
    }
}

fn tree(args: &[String], cwd: &str) {
    let path = args.first().map(|p| p.as_str()).unwrap_or(".");
    let full = join_path(cwd, path);
    print_tree(&full, "");
}

fn print_tree(path: &str, prefix: &str) {
    match fs::list(path) {
        Ok(entries) => {
            for meta in &entries {
                if meta.kind == fs::EntryKind::Directory {
                    kprintln!("{prefix}{}/", meta.name);
                    let child = if path == "/" {
                        format!("/{}", meta.name)
                    } else {
                        format!("{path}/{}", meta.name)
                    };
                    print_tree(&child, &format!("{prefix}    "));
                } else {
                    kprintln!("{prefix}{}", meta.name);
                }
            }
        }
        Err(_) => kprintln!("tree: {path}: cannot open"),
    }
}

fn df() {
    kprintln!("Filesystem      Size      Used     Free  Mounted on");
    let used = fs::used_bytes();
    let total = fs::total_bytes();
    let free = total.saturating_sub(used);
    kprintln!(
        "ramfs            {:>5}K   {:>5}K   {:>5}K  /",
        total / 1024,
        used / 1024,
        free / 1024
    );
    let r_used = ramdisk::used_blocks() as usize * ramdisk::BLOCK_SIZE;
    let r_total = ramdisk::total_blocks() as usize * ramdisk::BLOCK_SIZE;
    kprintln!(
        "ramdisk0         {:>5}K   {:>5}K   {:>5}K  /dev/ramdisk0",
        r_total / 1024,
        r_used / 1024,
        (r_total - r_used) / 1024
    );
}

fn hexdump(args: &[String], cwd: &str) {
    let Some(path) = args.first() else {
        kprintln!("Usage: hexdump <file>");
        return;
    };
    let full = join_path(cwd, path);
    match fs::read_file(&full) {
        Ok(data) => {
            for line in utils::hex_dump(&data) {
                kprintln!("{line}");
            }
        }
        Err(e) => kprintln!("hexdump: {path}: {}", fs_error(e)),
    }
}

// ---------------------------------------------------------------------------
// Memory / CPU commands
// ---------------------------------------------------------------------------

fn meminfo() {
    kprintln!("Physical memory:");
    kprintln!(
        "  total:  {} KiB ({} bytes usable)",
        memory::total_usable_bytes() / 1024,
        memory::total_usable_bytes()
    );
    kprintln!("  used:   {} KiB", memory::used_bytes() / 1024);
    kprintln!("  free:   {} KiB", memory::free_bytes() / 1024);
    kprintln!("Kernel heap:");
    kprintln!(
        "  total:  {} KiB",
        crate::allocator::total_bytes() / 1024
    );
    kprintln!(
        "  used:   {} KiB",
        crate::allocator::used_bytes() / 1024
    );
}

fn cpu() {
    let vendor = utils::cpu_vendor_string();
    kprintln!("Vendor: {vendor}");
    let (family, model, stepping) = utils::cpu_model_info();
    kprintln!("Model:  family {family}, model {model}, stepping {stepping}");
    kprintln!("Long mode: {}", if utils::cpu_has_long_mode() { "yes" } else { "no" });
    let features = utils::cpuid(1, 0);
    kprintln!("Features: {features:?}");
}

fn cpuid() {
    for leaf in [0u32, 1, 2, 7, 0x8000_0001] {
        let (eax, ebx, ecx, edx) = utils::cpuid(leaf, 0);
        kprintln!("cpuid(0x{leaf:x}) = eax:{eax:#010x} ebx:{ebx:#010x} ecx:{ecx:#010x} edx:{edx:#010x}");
    }
}

// ---------------------------------------------------------------------------
// CPU registers / tables
// ---------------------------------------------------------------------------

fn regs() {
    let (rax, rbx, rcx, rdx, rsi, rdi, rsp, rbp) = read_gp_regs();
    kprintln!("General purpose registers:");
    kprintln!("  rax = {rax:#018x}    rbx = {rbx:#018x}");
    kprintln!("  rcx = {rcx:#018x}    rdx = {rdx:#018x}");
    kprintln!("  rsi = {rsi:#018x}    rdi = {rdi:#018x}");
    kprintln!("  rsp = {rsp:#018x}    rbp = {rbp:#018x}");
    kprintln!(
        "  rip = {:#018x}    rflags = {:#018x}",
        read_rip(),
        x86_64::registers::rflags::read().bits()
    );
    let cr0 = x86_64::registers::control::Cr0::read_raw();
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    let (cr3_frame, _) = x86_64::registers::control::Cr3::read_raw();
    let cr3 = cr3_frame.start_address().as_u64();
    let cr4 = x86_64::registers::control::Cr4::read_raw();
    kprintln!("Control registers:");
    kprintln!("  cr0 = {cr0:#018x}    cr2 = {cr2:#018x}");
    kprintln!("  cr3 = {cr3:#018x}    cr4 = {cr4:#018x}");
}

fn read_gp_regs() -> (u64, u64, u64, u64, u64, u64, u64, u64) {
    let rax: u64;
    let rbx: u64;
    let rcx: u64;
    let rdx: u64;
    let rsi: u64;
    let rdi: u64;
    let rsp: u64;
    let rbp: u64;
    unsafe {
        asm!(
            "mov {}, rax",
            "mov {}, rbx",
            "mov {}, rcx",
            "mov {}, rdx",
            "mov {}, rsi",
            "mov {}, rdi",
            "mov {}, rsp",
            "mov {}, rbp",
            out(reg) rax,
            out(reg) rbx,
            out(reg) rcx,
            out(reg) rdx,
            out(reg) rsi,
            out(reg) rdi,
            out(reg) rsp,
            out(reg) rbp,
        );
    }
    (rax, rbx, rcx, rdx, rsi, rdi, rsp, rbp)
}

fn read_rip() -> u64 {
    let rip: u64;
    unsafe {
        asm!("lea {}, [rip]", out(reg) rip);
    }
    rip
}

fn gdtinfo() {
    let selectors = gdt::selectors();
    kprintln!("GDT selectors:");
    kprintln!("  kernel code : {:?}", selectors.code.0);
    kprintln!("  kernel data : {:?}", selectors.data.0);
    kprintln!("  tss         : {:?}", selectors.tss.0);
    // GDTR
    let gdtr = x86_64::instructions::tables::sidt();
    kprintln!("GDTR base = {:#x}, limit = {}", gdtr.base.as_u64(), gdtr.limit);
}

fn idtinfo() {
    kprintln!("{}", interrupts::idt_summary());
    let idtr = x86_64::instructions::tables::sidt();
    kprintln!("IDTR base = {:#x}, limit = {}", idtr.base.as_u64(), idtr.limit);
}

fn interrupts_cmd() {
    kprintln!("IDT and exception summary:");
    kprintln!("{}", interrupts::idt_summary());
    kprintln!("IRQ0 (timer)   -> vector 0x20 (PIT, {} Hz)", timer::TICKS_PER_SECOND);
    kprintln!("IRQ1 (keyboard)-> vector 0x21 (PS/2)");
    kprintln!("IRQ12 (mouse)  -> vector 0x2C (PS/2)");
}

fn irq() {
    kprintln!("PIC configuration:");
    kprintln!("  master offset: 0x20, slave offset: 0x28");
    kprintln!(
        "  master mask:   {:#04x} (IRQ0=on, IRQ1=on, IRQ2=cascade, IRQ12=on)",
        read_pic_mask(0x21)
    );
    kprintln!("  slave mask:    {:#04x} (IRQ12 mouse=on)", read_pic_mask(0xA1));
}

fn read_pic_mask(port: u16) -> u8 {
    use x86_64::instructions::port::Port;
    unsafe { Port::new(port).read() }
}

fn lsblk() {
    kprintln!("NAME       SIZE   TYPE   INFO");
    kprintln!(
        "biosdisk   {}K    disk   boot drive (the QEMU disk)",
        2589696 / 1024
    );
    kprintln!("{}", ramdisk::info());
}

fn mkfs(args: &[String]) {
    let label = args.first().map(|s| s.as_str()).unwrap_or("RAMDISK");
    ramdisk::format(label);
    kprintln!("Formatting ramdisk0 as '{label}'... done.");
}

// ---------------------------------------------------------------------------
// Time / hardware commands
// ---------------------------------------------------------------------------

fn sleep_cmd(args: &[String]) {
    let Some(ms) = args.first().and_then(|s| utils::parse_u64(s)) else {
        kprintln!("Usage: sleep <ms>");
        return;
    };
    let target = timer::ticks() + ms / timer::MILLIS_PER_TICK;
    while timer::ticks() < target {
        // Let background processes run while we sleep.
        scheduler::run_pending();
        x86_64::instructions::hlt();
    }
}

fn date() {
    // Read the CMOS real-time clock.
    let seconds = bcd_to_bin(rtc_byte(0x00));
    let minutes = bcd_to_bin(rtc_byte(0x02));
    let hours = bcd_to_bin(rtc_byte(0x04));
    let day = bcd_to_bin(rtc_byte(0x07));
    let month = bcd_to_bin(rtc_byte(0x08));
    let year = bcd_to_bin(rtc_byte(0x09)) as u32 + 2000;
    kprintln!("{year:04}-{month:02}-{day:02} {hours:02}:{minutes:02}:{seconds:02}");
}

fn rtc_byte(reg: u8) -> u8 {
    use x86_64::instructions::port::Port;
    unsafe {
        let mut addr = Port::new(0x70);
        let mut data = Port::new(0x71);
        addr.write(reg);
        data.read()
    }
}

fn bcd_to_bin(bcd: u8) -> u8 {
    (bcd & 0x0F) + (bcd >> 4) * 10
}

fn rdtsc() {
    let lo: u32;
    let hi: u32;
    unsafe {
        asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags));
    }
    let value = ((hi as u64) << 32) | lo as u64;
    kprintln!("rdtsc = {value}");
}

fn lspci() {
    let mut found = 0;
    kprintln!("Bus  Dev  Fn  Class     Vendor   Device   Description");
    for bus in 0..1u8 {
        for dev in 0..32u8 {
            let header = pci_read(bus, dev, 0, 0);
            let vendor = (header & 0xFFFF) as u16;
            if vendor == 0xFFFF {
                continue;
            }
            let device = (header >> 16) as u16;
            let id = pci_read(bus, dev, 0, 0x08);
            let class = (id >> 24) & 0xFF;
            let subclass = (id >> 16) & 0xFF;
            let class_name = pci_class_name(class.try_into().unwrap(), subclass.try_into().unwrap());
            kprintln!(
                " {bus:>3}   {dev:>3}   {}  {class:02x}{subclass:02x}      {vendor:04x}    {device:04x}   {class_name}",
                if found % 2 == 0 { "  " } else { " *" }
            );
            found += 1;
        }
    }
    kprintln!("Found {found} PCI device(s).");
}

/// The `sndtest` command: plays the embedded sound and reports AC97 status.
fn sndtest() {
    if !crate::ac97::present() {
        kprintln!("sndtest: no AC97 sound card");
        return;
    }
    kprintln!(
        "sndtest: playing {} KiB of PCM...",
        crate::ac97_pcm_meta::FAAAH_LEN / 1024
    );
    crate::ac97::play();
    crate::timer::sleep_ms(2500);
    let (sr, picb) = crate::ac97::status();
    crate::serial_println!("sndtest: sr={sr:#06x} picb={picb}");
    kprintln!(
        "sndtest: sr={sr:#06x} picb={picb} dch={} fifoe={}",
        sr & 1 != 0,
        sr & 16 != 0
    );
}

fn pci_read(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    use x86_64::instructions::port::Port;
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        let mut cfg = Port::new(0xCF8);
        let mut data = Port::new(0xCFC);
        cfg.write(address);
        data.read()
    }
}

fn pci_class_name(class: u8, subclass: u8) -> &'static str {
    match (class, subclass) {
        (0x00, _) => "Unclassified",
        (0x01, _) => "Mass storage",
        (0x02, _) => "Network",
        (0x03, _) => "Display",
        (0x06, 0x00) => "Host bridge",
        (0x06, 0x01) => "ISA bridge",
        (0x06, 0x04) => "PCI bridge",
        (0x06, _) => "Bridge",
        (0x0C, 0x03) => "USB controller",
        (0x0C, _) => "Serial bus",
        (0x08, _) => "Generic system peripheral",
        _ => "Other",
    }
}

fn beep(args: &[String]) {
    let freq = args
        .first()
        .and_then(|s| utils::parse_u32(s))
        .unwrap_or(800);
    let ms = args
        .get(1)
        .and_then(|s| utils::parse_u64(s))
        .unwrap_or(200);
    pc_speaker_beep(freq, ms);
}

fn pc_speaker_beep(freq: u32, ms: u64) {
    if freq == 0 {
        return;
    }
    use x86_64::instructions::port::Port;
    unsafe {
        let mut command = Port::new(0x43);
        let mut channel2 = Port::new(0x42);
        let mut control = Port::<u8>::new(0x61);
        // Command: channel 2, lobyte/hibyte, mode 3, binary.
        command.write(0xB6u8);
        let divisor = (1_193_182u32 / freq) as u16;
        channel2.write(divisor as u8);
        channel2.write((divisor >> 8) as u8);
        // Enable the speaker (bits 0 and 1).
        let current = control.read();
        control.write(current | 0x03);
    }
    timer::sleep_ms(ms);
    unsafe {
        let mut control = Port::<u8>::new(0x61);
        let current = control.read();
        control.write(current & !0x03);
    }
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

fn ps() {
    kprintln!("PID  NAME       STATE      TICKS  QUANTA  STARTED");
    let procs = scheduler::snapshot();
    if procs.is_empty() {
        kprintln!("(no background processes running)");
    }
    for (pid, name, state, ticks, quanta, started) in procs {
        kprintln!(
            "{:>3}  {:<10} {:<10} {:>5}   {:>5}   {:>7}",
            pid,
            name,
            state,
            ticks,
            quanta,
            started
        );
    }
}

fn kill(args: &[String]) {
    let Some(pid) = args.first().and_then(|s| utils::parse_u32(s)) else {
        kprintln!("Usage: kill <pid>");
        return;
    };
    if scheduler::kill(pid) {
        kprintln!("Process {pid} killed.");
    } else {
        kprintln!("No such process: {pid}");
    }
}

fn demo() {
    let pids = scheduler::spawn_demos();
    kprintln!("Spawned demo processes: {pids:?}");
    kprintln!("Try 'ps' to see them, 'sleep 1000' to let them run.");
}

// ---------------------------------------------------------------------------
// Fun commands
// ---------------------------------------------------------------------------

fn cowsay(args: &[String]) {
    let text = args.join(" ");
    let text = if text.is_empty() { "Moo!" } else { &text };
    let border = "-".repeat(text.len() + 2);
    kprintln!(" {}", border);
    kprintln!("< {} >", text);
    kprintln!(" {}", border);
    kprintln!("        \\   ^__^");
    kprintln!("         \\  (oo)\\_______");
    kprintln!("            (__)\\       )\\/\\");
    kprintln!("                ||----w |");
    kprintln!("                ||     ||");
}

fn fortune() {
    const FORTUNES: &[&str] = &[
        "The best way to predict the future is to implement it.",
        "A kernel a day keeps the triple fault away.",
        "There is no place like 0x00000000.",
        "Segmentation is a thing of the past. Except in this sentence.",
        "One does not simply 'ls' into Mordor.",
        "To halt or not to halt, that is the question.",
        "4096 pages. Just 4096 pages.",
        "Compile early, compile often.",
        "The only 'free' memory is the kind you allocated.",
        "Trust the bootloader, but verify the page tables.",
        "VIBECODED: because writing an OS by hand is overrated.",
        "Kernel: a place where panics are a feature, not a bug.",
    ];
    let seed = (timer::ticks() * 2654435761) as usize;
    kprintln!("{}", FORTUNES[seed % FORTUNES.len()]);
}

fn neofetch() {
    terminal::set_color(14, 0); // yellow
    kprintln!("        __   ___  _ ___  ___ ___ ___ ___");
    kprintln!("  |\\/|/ _` | __|| '_ ` _ \\| __| __| __| __|");
    kprintln!("  |  |\\__,_|_|  |_| |_| |_| _| _|| _| _|");
    terminal::set_color(9, 0); // light blue
    kprintln!("        |_|  vibecodedkernelultramaxlooksmaxxing");
    terminal::set_color(7, 0);
    kprintln!("----------------------------------------------");
    kprintln!("OS: {} {}", OS_NAME, KERNEL_RELEASE);
    kprintln!("Kernel: {} {}", KERNEL_NAME, KERNEL_RELEASE);
    kprintln!("Hostname: {}", crate::shell::hostname());
    kprintln!("Uptime: {}", timer::uptime_string());
    kprintln!("Shell: vibesh 1.0");
    let (family, model, stepping) = utils::cpu_model_info();
    kprintln!("CPU: family {family}, model {model}, stepping {stepping}");
    kprintln!("Memory: {} KiB used / {} KiB total",
        memory::used_bytes() / 1024,
        memory::total_usable_bytes() / 1024);
    kprintln!("Disk: ramfs {} KiB, ramdisk0 {} KiB",
        fs::total_bytes() / 1024,
        ramdisk::DISK_SIZE / 1024);
    kprintln!("Terminal: {}", if crate::framebuffer::is_present() { "framebuffer" } else { "vga-text" });
}

fn keytest() {
    kprintln!("Press keys; Escape stops. Ctrl+C also stops.");
    loop {
        let key = crate::keyboard::read_key();
        match key {
            crate::keyboard::KeyEvent::Char(c) => kprint!("{c}"),
            crate::keyboard::KeyEvent::Key(crate::keyboard::KeyKind::Escape) => {
                kprintln!();
                kprintln!("Keytest stopped.");
                return;
            }
            crate::keyboard::KeyEvent::Key(kind) => {
                kprintln!(" [special key: {kind:?}] ");
            }
        }
    }
}

/// Launches the win9x-style GUI desktop (see `crate::gui`).
fn gui() {
    crate::gui::start();
}

// ---------------------------------------------------------------------------
// Shell state commands
// ---------------------------------------------------------------------------

fn hostname(args: &[String]) {
    if let Some(name) = args.first() {
        crate::shell::set_hostname(name);
    } else {
        kprintln!("{}", crate::shell::hostname());
    }
}

fn env() {
    kprintln!("HOSTNAME={}", crate::shell::hostname());
    kprintln!("USER=user");
    kprintln!("SHELL=/bin/vibesh");
    kprintln!("TERM=vibeterm");
    kprintln!("PWD={}", crate::shell::cwd());
    kprintln!("PATH=/bin");
}

fn export(args: &[String]) {
    for arg in args {
        if let Some((key, value)) = arg.split_once('=') {
            if key.trim() == "HOSTNAME" {
                crate::shell::set_hostname(value.trim());
            }
        }
    }
}

fn history() {
    let entries = terminal::history();
    for (i, entry) in entries.iter().enumerate() {
        kprintln!("{i:>3}  {entry}");
    }
}

// ---------------------------------------------------------------------------
// Math commands
// ---------------------------------------------------------------------------

fn calc(args: &[String]) {
    let expr = args.join(" ");
    if expr.trim().is_empty() {
        kprintln!("Usage: calc <expr>");
        return;
    }
    match eval_expr(&expr) {
        Ok(value) => kprintln!("= {value}"),
        Err(e) => kprintln!("calc: {e}"),
    }
}

fn base_convert(args: &[String], base: u32, name: &str) {
    let Some(input) = args.first() else {
        kprintln!("Usage: {name} <number>");
        return;
    };
    let value = utils::parse_u64(input).or_else(|| {
        // Try to parse in the requested base directly.
        u64::from_str_radix(input, base).ok()
    });
    match value {
        Some(v) => kprintln!("{}", format_in_base(v, base)),
        None => kprintln!("{name}: invalid number '{input}'"),
    }
}

fn format_in_base(value: u64, base: u32) -> String {
    match base {
        16 => format!("{value:#x}"),
        8 => format!("{value:#o}"),
        2 => format!("{value:#b}"),
        _ => format!("{value}"),
    }
}

// ---------------------------------------------------------------------------
// Expression parser for `calc`
// ---------------------------------------------------------------------------

struct ExprParser {
    chars: Vec<char>,
    pos: usize,
}

fn eval_expr(s: &str) -> Result<i64, String> {
    let mut p = ExprParser {
        chars: s.chars().collect(),
        pos: 0,
    };
    let value = p.parse_expr()?;
    p.skip_ws();
    if p.pos < p.chars.len() {
        return Err(format!("unexpected '{}'", p.chars[p.pos]));
    }
    Ok(value)
}

impl ExprParser {
    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self) -> Option<char> {
        self.skip_ws();
        let c = self.chars.get(self.pos).copied();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn parse_expr(&mut self) -> Result<i64, String> {
        let mut value = self.parse_term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.eat();
                    value = value.wrapping_add(self.parse_term()?);
                }
                Some('-') => {
                    self.eat();
                    value = value.wrapping_sub(self.parse_term()?);
                }
                _ => return Ok(value),
            }
        }
    }

    fn parse_term(&mut self) -> Result<i64, String> {
        let mut value = self.parse_factor()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.eat();
                    value = value.wrapping_mul(self.parse_factor()?);
                }
                Some('/') => {
                    self.eat();
                    let divisor = self.parse_factor()?;
                    if divisor == 0 {
                        return Err("division by zero".into());
                    }
                    value /= divisor;
                }
                Some('%') => {
                    self.eat();
                    let divisor = self.parse_factor()?;
                    if divisor == 0 {
                        return Err("modulo by zero".into());
                    }
                    value %= divisor;
                }
                _ => return Ok(value),
            }
        }
    }

    fn parse_factor(&mut self) -> Result<i64, String> {
        match self.peek() {
            Some('(') => {
                self.eat();
                let value = self.parse_expr()?;
                if self.eat() != Some(')') {
                    return Err("missing ')'".into());
                }
                Ok(value)
            }
            Some('-') => {
                self.eat();
                Ok(self.parse_factor()?.wrapping_neg())
            }
            Some(c) if c.is_ascii_hexdigit() => self.parse_number(),
            _ => Err("expected a number".into()),
        }
    }

    fn parse_number(&mut self) -> Result<i64, String> {
        let mut token = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_hexdigit() || (c == 'x' || c == 'b' || c == 'o') {
                token.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        let value = if token.starts_with("0x") {
            i64::from_str_radix(&token[2..], 16)
        } else if token.starts_with("0b") {
            i64::from_str_radix(&token[2..], 2)
        } else if token.starts_with("0o") {
            i64::from_str_radix(&token[2..], 8)
        } else {
            token.parse::<i64>()
        };
        value.map_err(|_| format!("invalid number '{token}'"))
    }
}

// ---------------------------------------------------------------------------
// Reboot / shutdown
// ---------------------------------------------------------------------------

pub fn reboot() -> ! {
    crate::mt7902::stop();
    // Reset via the keyboard controller (port 0x64, command 0xFE).
    use x86_64::instructions::port::Port;
    unsafe {
        let mut status = Port::new(0x64);
        // Wait for the input buffer to clear.
        while status.read() & 0x02 != 0 {
            x86_64::instructions::hlt();
        }
        status.write(0xFEu8);
    }
    loop {
        x86_64::instructions::hlt();
    }
}

pub fn shutdown() -> ! {
    crate::mt7902::stop();
    // The root crate launches QEMU with `-device isa-debug-exit,iobase=0xf4,iosize=0x04`.
    // Writing a 32-bit value to port 0xF4 makes QEMU exit with a known code.
    use x86_64::instructions::port::Port;
    unsafe {
        let mut exit_port = Port::new(0xF4);
        exit_port.write(0u32);
    }
    loop {
        x86_64::instructions::hlt();
    }
}

fn fs_error(e: fs::FsError) -> &'static str {
    match e {
        fs::FsError::NotFound => "no such file or directory",
        fs::FsError::AlreadyExists => "already exists",
        fs::FsError::IsDirectory => "is a directory",
        fs::FsError::NotEmpty => "directory not empty",
        fs::FsError::NoParent => "parent directory does not exist",
    }
}
