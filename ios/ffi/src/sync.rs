//! Phone Sync's C interface: one sync with the PC, as the core's
//! `sync::phone` does it. The app moves the bytes and nothing else.

use super::*;

/// One sync with the PC (the core's `sync::phone`): the app only moves the
/// bytes. Its own lock, so that files can be handed over from any thread.
pub struct TotemsSync {
    sync: Mutex<totems_core::sync::phone::Sync>,
    /// The playlists the PC offers: name, lines.
    lists: Vec<(String, usize)>,
}

impl TotemsSync {
    fn lock(&self) -> MutexGuard<'_, totems_core::sync::phone::Sync> {
        self.sync.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What a sync would do; nothing has been done.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TotemsSyncTodo {
    pub fetch_bytes: u64,
    pub remove_bytes: u64,
    pub fetch: u32,
    pub remove: u32,
    pub remove_named: u32,
    pub replaced: u32,
    pub dropped: u32,
    pub dropped_changed: u32,
    pub missing: u32,
    pub there: u32,
    pub unplaceable: u32,
    /// 1: the phone is as the PC wants it; a sync would change nothing.
    pub nothing: u32,
}

/// What a sync did.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TotemsSyncDone {
    pub placed: u32,
    pub removed: u32,
    pub left: u32,
    pub playlists: u32,
}

/// # Safety
/// `manifest` is `len` bytes; `root` and `kept` are NUL-terminated strings;
/// `error` is NULL or takes a string to free with `totems_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_plan(manifest: *const u8, len: usize, root: *const c_char, kept: *const c_char, error: *mut *mut c_char) -> *mut TotemsSync {
    use totems_core::sync::{manifest::Manifest, phone::Sync};
    let planned = (|| {
        let (Some(root), Some(kept)) = (text(root), text(kept)) else { return Err("no folder".to_string()) };
        if manifest.is_null() {
            return Err("no list".into());
        }
        // SAFETY: see above.
        let json = unsafe { std::slice::from_raw_parts(manifest, len) };
        let lists = Manifest::parse(json)?.playlists.into_iter().map(|l| (l.name, l.files.len())).collect();
        Ok(TotemsSync { sync: Mutex::new(Sync::plan(json, Path::new(&root), Path::new(&kept))?), lists })
    })();
    match planned {
        Ok(sync) => Box::into_raw(Box::new(sync)),
        Err(why) => {
            if !error.is_null() {
                // SAFETY: see above.
                unsafe { *error = give(clean(&why)) };
            }
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `s` came from `totems_sync_plan`; `out` points to a `TotemsSyncTodo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_todo(s: *const TotemsSync, out: *mut TotemsSyncTodo) {
    // SAFETY: see above.
    let (Some(s), Some(out)) = (unsafe { s.as_ref() }, unsafe { out.as_mut() }) else { return };
    let g = s.lock();
    let t = &g.todo;
    *out = TotemsSyncTodo {
        fetch_bytes: t.fetch_bytes,
        remove_bytes: t.remove_bytes,
        fetch: t.fetch.len() as u32,
        remove: t.remove.len() as u32,
        remove_named: t.remove_named as u32,
        replaced: t.replaced.len() as u32,
        dropped: t.dropped.len() as u32,
        dropped_changed: t.dropped_changed.len() as u32,
        missing: t.missing as u32,
        there: t.there as u32,
        unplaceable: t.unplaceable.len() as u32,
        nothing: t.nothing() as u32,
    };
}

/// # Safety
/// `s` came from `totems_sync_plan`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_names(s: *const TotemsSync, which: u32) -> *mut c_char {
    // SAFETY: see above.
    let Some(s) = (unsafe { s.as_ref() }) else { return std::ptr::null_mut() };
    let g = s.lock();
    let lines: Vec<String> = match which {
        0 => s.lists.iter().map(|(name, files)| format!("{}\t{files}", clean(name))).collect(),
        1 => g.todo.replaced.iter().map(|n| clean(n)).collect(),
        2 => g.todo.dropped_changed.iter().map(|n| clean(n)).collect(),
        3 => g.todo.unplaceable.iter().map(|n| clean(n)).collect(),
        4 => vec![clean(g.pc())],
        _ => Vec::new(),
    };
    give(lines.join("\n"))
}

/// # Safety
/// `s` came from `totems_sync_plan`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_fetch(s: *const TotemsSync, from: u32, max: u32) -> *mut c_char {
    // SAFETY: see above.
    let Some(s) = (unsafe { s.as_ref() }) else { return std::ptr::null_mut() };
    let g = s.lock();
    let lines: Vec<String> = g.todo.fetch.iter().skip(from as usize).take(max as usize).map(|f| format!("{}\t{}", clean(&f.id), f.size)).collect();
    give(lines.join("\n"))
}

/// # Safety
/// `s` came from `totems_sync_plan`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_clear(s: *mut TotemsSync) -> u32 {
    // SAFETY: see above.
    unsafe { s.as_ref() }.map_or(0, |s| s.lock().clear() as u32)
}

/// # Safety
/// `s` came from `totems_sync_plan`; `id` and `tmp` are NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_place(s: *mut TotemsSync, id: *const c_char, tmp: *const c_char) -> *mut c_char {
    // SAFETY: see above.
    let (Some(s), Some(id), Some(tmp)) = (unsafe { s.as_ref() }, text(id), text(tmp)) else { return give("no file".into()) };
    match s.lock().place(&id, Path::new(&tmp)) {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => give(clean(&e.to_string())),
    }
}

/// # Safety
/// `s` came from `totems_sync_plan`; `out` points to a `TotemsSyncDone`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_finish(s: *mut TotemsSync, out: *mut TotemsSyncDone) -> *mut c_char {
    // SAFETY: see above.
    let Some(s) = (unsafe { s.as_ref() }) else { return std::ptr::null_mut() };
    let done = s.lock().finish();
    // SAFETY: see above.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = TotemsSyncDone { placed: done.new as u32, removed: done.removed as u32, left: done.left as u32, playlists: done.playlists as u32 };
    }
    done.error.map_or(std::ptr::null_mut(), |e| give(clean(&e)))
}

/// # Safety
/// `s` came from `totems_sync_plan` and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_free(s: *mut TotemsSync) {
    if !s.is_null() {
        // SAFETY: see above.
        drop(unsafe { Box::from_raw(s) });
    }
}
