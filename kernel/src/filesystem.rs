//! # filesystem.rs
//!
//! A simple in-memory (RAM) filesystem with directories and files.
//!
//! Everything lives in the kernel heap, so nothing survives a reboot — this is
//! a teaching filesystem. It supports absolute and relative paths, `..`,
//! directories, file read/write/append, rename, copy, remove and per-file
//! metadata (size, creation/modification time in ticks, executable flag).
//!
//! ## Layout
//!
//! ```text
//! /
//! ├── README.txt
//! ├── etc/
//! │   └── motd
//! ├── home/
//! │   └── user/
//! │       └── welcome.txt
//! ├── var/
//! │   └── log/
//! │       └── boot.log
//! └── bin/
//! ```

use spin::Mutex;

use crate::timer::ticks;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The kind of a filesystem entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

/// A filesystem entry: either a file (with content) or a directory (with
/// children).
pub struct Entry {
    name: alloc::string::String,
    kind: EntryKind,
    content: Vec<u8>,
    children: Vec<Entry>,
    created: u64,
    modified: u64,
    executable: bool,
}

impl Entry {
    fn new_file(name: &str, content: &[u8]) -> Entry {
        let now = ticks();
        Entry {
            name: name.to_string(),
            kind: EntryKind::File,
            content: content.to_vec(),
            children: Vec::new(),
            created: now,
            modified: now,
            executable: false,
        }
    }

    fn new_dir(name: &str) -> Entry {
        let now = ticks();
        Entry {
            name: name.to_string(),
            kind: EntryKind::Directory,
            content: Vec::new(),
            children: Vec::new(),
            created: now,
            modified: now,
            executable: false,
        }
    }

    fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }
}

/// Metadata about an entry, used by `ls` and `stat`.
#[derive(Clone)]
pub struct EntryMeta {
    pub name: alloc::string::String,
    pub kind: EntryKind,
    pub size: usize,
    pub created: u64,
    pub modified: u64,
    pub executable: bool,
}

/// The filesystem: a tree rooted at `/`.
pub struct Filesystem {
    root: Entry,
    next_id: u64,
}

/// The global filesystem.
static FS: Mutex<Option<Filesystem>> = Mutex::new(None);

/// Splits a path into components, resolving `.` and `..`.
fn split_components(path: &str) -> Vec<alloc::string::String> {
    let mut out = Vec::new();
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            comp => out.push(comp.to_string()),
        }
    }
    out
}

/// Finds an entry by name in a directory.
fn find_in<'a>(children: &'a mut [Entry], name: &str) -> Option<&'a mut Entry> {
    children.iter_mut().find(|e| e.name == name)
}

/// Initializes the filesystem with a seed file tree.
pub fn init() {
    let mut fs = Filesystem {
        root: Entry::new_dir(""),
        next_id: 1,
    };

    fs.root.children.push(Entry::new_file(
        "README.txt",
        b"Welcome to vibecodedkernelultramaxlooksmaxxing!\n\nThis is a fully in-memory filesystem.\nEverything here lives in RAM and vanishes on reboot.\nTry: help, tree, cpu, meminfo, gdtinfo, screenfetch\n",
    ));

    let mut etc = Entry::new_dir("etc");
    etc.children.push(Entry::new_file(
        "motd",
        b"Welcome to the vibecoded kernel! Type 'help' to see the available commands.\n",
    ));
    fs.root.children.push(etc);

    let mut home = Entry::new_dir("home");
    let mut user = Entry::new_dir("user");
    user.children.push(Entry::new_file(
        "welcome.txt",
        b"Hello, kernel user! You found your home directory.\nHave a nice day. :)\n",
    ));
    home.children.push(user);
    fs.root.children.push(home);

    let mut var = Entry::new_dir("var");
    let mut log = Entry::new_dir("log");
    log.children.push(Entry::new_file(
        "boot.log",
        b"kernel: boot sequence started\nkernel: memory manager initialized\nkernel: heap ready\nkernel: terminal online\n",
    ));
    var.children.push(log);
    fs.root.children.push(var);

    fs.root.children.push(Entry::new_dir("bin"));

    *FS.lock() = Some(fs);
}

/// Errors returned by filesystem operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    AlreadyExists,
    IsDirectory,
    NotEmpty,
    NoParent,
}

fn entry_meta(e: &Entry) -> EntryMeta {
    let size = if e.is_dir() {
        e.children.len()
    } else {
        e.content.len()
    };
    EntryMeta {
        name: e.name.clone(),
        kind: e.kind,
        size,
        created: e.created,
        modified: e.modified,
        executable: e.executable,
    }
}

/// Lists the entries of a directory.
pub fn list(path: &str) -> Result<Vec<EntryMeta>, FsError> {
    let guard = FS.lock();
    let fs = guard.as_ref().expect("filesystem not initialized");
    let dir = resolve(&fs, path).ok_or(FsError::NotFound)?;
    if !dir.is_dir() {
        return Err(FsError::IsDirectory);
    }
    let mut entries: Vec<EntryMeta> = dir.children.iter().map(entry_meta).collect();
    // Directories first, then alphabetical.
    entries.sort_by(|a, b| {
        let ka = (a.kind == EntryKind::File, a.name.as_str());
        let kb = (b.kind == EntryKind::File, b.name.as_str());
        ka.cmp(&kb)
    });
    Ok(entries)
}

fn resolve<'a>(fs: &'a Filesystem, path: &str) -> Option<&'a Entry> {
    let comps = split_components(path);
    let mut current = &fs.root;
    for comp in &comps {
        let found = current.children.iter().find(|e| &e.name == comp)?;
        current = found;
    }
    Some(current)
}

fn resolve_mut<'a>(fs: &'a mut Filesystem, path: &str) -> Option<&'a mut Entry> {
    let comps = split_components(path);
    let mut current = &mut fs.root;
    for comp in &comps {
        let found = find_in(&mut current.children, comp)?;
        current = found;
    }
    Some(current)
}

/// Reads a whole file.
pub fn read_file(path: &str) -> Result<Vec<u8>, FsError> {
    let guard = FS.lock();
    let fs = guard.as_ref().expect("filesystem not initialized");
    let entry = resolve(&fs, path).ok_or(FsError::NotFound)?;
    if entry.is_dir() {
        return Err(FsError::IsDirectory);
    }
    Ok(entry.content.clone())
}

/// Reads a file as a UTF-8 string.
pub fn read_string(path: &str) -> Result<alloc::string::String, FsError> {
    Ok(alloc::string::String::from_utf8_lossy(&read_file(path)?).into_owned())
}

/// Returns `true` if the path exists.
pub fn exists(path: &str) -> bool {
    FS.lock().as_ref().map_or(false, |fs| resolve(fs, path).is_some())
}

/// Returns `true` if the path is a directory.
pub fn is_dir(path: &str) -> bool {
    FS.lock().as_ref().and_then(|fs| resolve(fs, path)).is_some_and(|e| e.is_dir())
}

/// Returns metadata about a path.
pub fn stat(path: &str) -> Result<EntryMeta, FsError> {
    let guard = FS.lock();
    let fs = guard.as_ref().expect("filesystem not initialized");
    resolve(&fs, path)
        .map(entry_meta)
        .ok_or(FsError::NotFound)
}

/// Writes (creates or overwrites) a file. The parent directory must exist.
pub fn write_file(path: &str, content: &[u8]) -> Result<(), FsError> {
    let mut guard = FS.lock();
    let mut fs = guard.as_mut().expect("filesystem not initialized");
    let comps = split_components(path);
    if comps.is_empty() {
        return Err(FsError::IsDirectory);
    }
    let name = comps.last().unwrap().clone();
    let parent = resolve_mut(&mut fs, &comps[..comps.len() - 1].join("/"))
        .ok_or(FsError::NoParent)?;
    if !parent.is_dir() {
        return Err(FsError::NoParent);
    }
    if let Some(existing) = find_in(&mut parent.children, &name) {
        if existing.is_dir() {
            return Err(FsError::IsDirectory);
        }
        existing.content = content.to_vec();
        existing.modified = ticks();
    } else {
        parent.children.push(Entry::new_file(&name, content));
    }
    Ok(())
}

/// Appends data to a file, creating it if needed.
pub fn append_file(path: &str, content: &[u8]) -> Result<(), FsError> {
    let mut guard = FS.lock();
    let mut fs = guard.as_mut().expect("filesystem not initialized");
    let comps = split_components(path);
    if comps.is_empty() {
        return Err(FsError::IsDirectory);
    }
    let name = comps.last().unwrap().clone();
    let parent = resolve_mut(&mut fs, &comps[..comps.len() - 1].join("/"))
        .ok_or(FsError::NoParent)?;
    if !parent.is_dir() {
        return Err(FsError::NoParent);
    }
    if let Some(existing) = find_in(&mut parent.children, &name) {
        if existing.is_dir() {
            return Err(FsError::IsDirectory);
        }
        existing.content.extend_from_slice(content);
        existing.modified = ticks();
    } else {
        parent.children.push(Entry::new_file(&name, content));
    }
    Ok(())
}

/// Creates a directory. The parent must exist.
pub fn create_dir(path: &str) -> Result<(), FsError> {
    let mut guard = FS.lock();
    let mut fs = guard.as_mut().expect("filesystem not initialized");
    let comps = split_components(path);
    if comps.is_empty() {
        return Err(FsError::AlreadyExists);
    }
    let name = comps.last().unwrap().clone();
    let parent = resolve_mut(&mut fs, &comps[..comps.len() - 1].join("/"))
        .ok_or(FsError::NoParent)?;
    if !parent.is_dir() {
        return Err(FsError::NoParent);
    }
    if find_in(&mut parent.children, &name).is_some() {
        return Err(FsError::AlreadyExists);
    }
    parent.children.push(Entry::new_dir(&name));
    Ok(())
}

/// Removes an empty directory or a file.
pub fn remove(path: &str) -> Result<(), FsError> {
    let mut guard = FS.lock();
    let mut fs = guard.as_mut().expect("filesystem not initialized");
    let comps = split_components(path);
    if comps.is_empty() {
        return Err(FsError::NotFound);
    }
    let name = comps.last().unwrap().clone();
    let parent = resolve_mut(&mut fs, &comps[..comps.len() - 1].join("/"))
        .ok_or(FsError::NotFound)?;
    let pos = parent.children.iter().position(|e| e.name == name).ok_or(FsError::NotFound)?;
    if parent.children[pos].is_dir() && !parent.children[pos].children.is_empty() {
        return Err(FsError::NotEmpty);
    }
    parent.children.remove(pos);
    Ok(())
}

/// Renames or moves a file/directory.
pub fn rename(old_path: &str, new_path: &str) -> Result<(), FsError> {
    let mut guard = FS.lock();
    let mut fs = guard.as_mut().expect("filesystem not initialized");
    let old_comps = split_components(old_path);
    let new_comps = split_components(new_path);
    let old_name = old_comps.last().ok_or(FsError::NotFound)?.clone();
    let new_name = new_comps.last().ok_or(FsError::NotFound)?.clone();

    let old_parent = resolve_mut(&mut fs, &old_comps[..old_comps.len() - 1].join("/"))
        .ok_or(FsError::NotFound)?;
    let pos = old_parent
        .children
        .iter()
        .position(|e| e.name == old_name)
        .ok_or(FsError::NotFound)?;
    let mut entry = old_parent.children.remove(pos);
    entry.name = new_name;

    let new_parent = resolve_mut(&mut fs, &new_comps[..new_comps.len() - 1].join("/"))
        .ok_or(FsError::NoParent)?;
    new_parent.children.push(entry);
    Ok(())
}

/// Copies a file to a new location.
pub fn copy(src: &str, dst: &str) -> Result<(), FsError> {
    let data = {
        let guard = FS.lock();
    let fs = guard.as_ref().expect("filesystem not initialized");
        let entry = resolve(&fs, src).ok_or(FsError::NotFound)?.clone_entry();
        if entry.kind == EntryKind::Directory {
            return Err(FsError::IsDirectory);
        }
        entry.content
    };
    write_file(dst, &data)
}

impl Entry {
    /// Clones an entry (used by `copy`).
    fn clone_entry(&self) -> Entry {
        Entry {
            name: self.name.clone(),
            kind: self.kind,
            content: self.content.clone(),
            children: Vec::new(),
            created: self.created,
            modified: self.modified,
            executable: self.executable,
        }
    }
}

/// Sets the executable flag of a file.
pub fn set_executable(path: &str, value: bool) -> Result<(), FsError> {
    let mut guard = FS.lock();
    let mut fs = guard.as_mut().expect("filesystem not initialized");
    let entry = resolve_mut(&mut fs, path).ok_or(FsError::NotFound)?;
    if entry.is_dir() {
        return Err(FsError::IsDirectory);
    }
    entry.executable = value;
    Ok(())
}

/// Reports how much space the filesystem uses (approximation: sum of sizes).
pub fn used_bytes() -> usize {
    let guard = FS.lock();
    let fs = guard.as_ref().expect("filesystem not initialized");
    fn walk(e: &Entry, acc: &mut usize) {
        *acc += e.content.len() + e.name.len();
        for child in &e.children {
            walk(child, acc);
        }
    }
    let mut used = 0;
    walk(&fs.root, &mut used);
    used
}

/// Returns the total size of the filesystem in bytes.
pub const fn total_bytes() -> usize {
    1024 * 1024
}
