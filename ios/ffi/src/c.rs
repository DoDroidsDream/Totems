//! The C interface (`include/totems.h`): each function checks its pointers
//! and hands on to `Totems`.

use super::*;

/// # Safety
/// `root` is a NUL-terminated string or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_start(root: *const c_char) -> *mut Totems {
    match text(root) {
        Some(r) => Box::into_raw(Box::new(start(Path::new(&r)))),
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `root` is a NUL-terminated string or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_start_resting(root: *const c_char) -> *mut Totems {
    match text(root) {
        Some(r) => Box::into_raw(Box::new(start_with(Path::new(&r), true))),
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `t` came from `totems_start` and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_free(t: *mut Totems) {
    if !t.is_null() {
        // SAFETY: see above.
        drop(unsafe { Box::from_raw(t) });
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_front(t: *mut Totems, on: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lookout.front.store(on != 0, SeqCst);
        if let Some(l) = &t.looking {
            l.thread().unpark();
        }
        (t.wake_reader)();
    }
}

/// # Safety
/// `t` came from `totems_start`; `out` points to a `TotemsStatus`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_poll(t: *mut Totems, out: *mut TotemsStatus) {
    // SAFETY: see above.
    if let (Some(t), Some(out)) = unsafe { (t.as_ref(), out.as_mut()) } {
        *out = t.poll();
    }
}

/// # Safety
/// `t` came from `totems_start`; `query` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_search(t: *mut Totems, query: *const c_char, limit: u32) -> *mut c_char {
    // SAFETY: see above.
    let (Some(t), Some(q)) = (unsafe { t.as_ref() }, text(query)) else { return give("error\tBad call".into()) };
    give(t.search(&q, limit as usize).unwrap_or_else(|e| format!("error\t{e}")))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_rows(t: *mut Totems, seq: u32, from: u32, count: u32) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.and_then(|t| t.rows(seq, from as usize, count as usize)).map_or(std::ptr::null_mut(), give)
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_play(t: *mut Totems, seq: u32, row: u32) -> i32 {
    // SAFETY: see above.
    unsafe { t.as_ref() }.is_some_and(|t| t.play(seq, row)) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_select(t: *mut Totems, seq: u32, row: u32) -> i32 {
    // SAFETY: see above.
    let Some(t) = (unsafe { t.as_ref() }) else { return -1 };
    let mut g = t.lock();
    let ticked = if g.seq == seq { g.toggle_tick(row as usize) } else { None };
    ticked.map_or(-1, |on| on as i32)
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_select_clear(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().clear_ticks();
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_selected(t: *mut Totems, seq: u32) -> *mut c_char {
    // SAFETY: see above.
    let Some(t) = (unsafe { t.as_ref() }) else { return std::ptr::null_mut() };
    let g = t.lock();
    if g.seq != seq {
        return std::ptr::null_mut();
    }
    give(g.ticked_rows().iter().map(usize::to_string).collect::<Vec<_>>().join("\n"))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_step(t: *mut Totems, forward: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().step(forward != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_stop(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().player.stop();
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_output_wake(t: *mut Totems) -> i32 {
    // SAFETY: see above.
    unsafe { t.as_ref() }.is_some_and(|t| t.lock().player.wake_output().is_ok()) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_output_rest(t: *mut Totems) -> i32 {
    // SAFETY: see above.
    unsafe { t.as_ref() }.is_some_and(|t| t.lock().player.rest_output().is_ok()) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_seek(t: *mut Totems, secs: f64) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.seek(secs);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_hold(t: *mut Totems, on: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().hold = on != 0;
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_toggle_pause(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.toggle_pause();
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_set_option(t: *mut Totems, option: u32, on: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.set_option(option, on != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_shown(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.and_then(Totems::shown).map_or(std::ptr::null_mut(), give)
}

/// # Safety
/// `t` came from `totems_start`; `minmax` has room for `2 * columns` numbers
/// and `loud` for `columns`;
/// `out` points to a `TotemsWave`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_wave(t: *mut Totems, minmax: *mut f32, loud: *mut f32, columns: u32, out: *mut TotemsWave) {
    // SAFETY: see above.
    let (Some(t), Some(out)) = (unsafe { t.as_ref() }, unsafe { out.as_mut() }) else { return };
    if minmax.is_null() || loud.is_null() {
        return;
    }
    // SAFETY: see above.
    *out = t.wave(unsafe { std::slice::from_raw_parts_mut(minmax, columns as usize * 2) }, unsafe { std::slice::from_raw_parts_mut(loud, columns as usize) });
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_set_volume_db(t: *mut Totems, db: f32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().player.set_volume_db(db);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlists(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.map_or(std::ptr::null_mut(), |t| give(t.playlists()))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlists_reload(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().reload_playlists();
    }
}

/// # Safety
/// `t` came from `totems_start`; `name` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_add(t: *mut Totems, name: *const c_char, all: i32) -> i32 {
    // SAFETY: see above.
    let (Some(t), Some(name)) = (unsafe { t.as_ref() }, text(name)) else { return 0 };
    t.lock().add_to_playlist(&t.indexer, &name, all != 0) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_remove(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().remove_from_playlist(&t.indexer);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_undo(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().undo_remove(&t.indexer);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_move(t: *mut Totems, up: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().move_in_playlist(&t.indexer, up != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_move_to(t: *mut Totems, seq: u32, from: u32, to: u32) -> i32 {
    // SAFETY: see above.
    let Some(t) = (unsafe { t.as_ref() }) else { return 0 };
    let mut g = t.lock();
    (g.seq == seq && g.move_row(&t.indexer, from as usize, to as usize)) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_order(t: *mut Totems, by_name: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().order_by_name(&t.indexer, by_name != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_notice(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    let said = unsafe { t.as_ref() }.and_then(|t| t.lock().notice.take());
    said.map_or(std::ptr::null_mut(), |(error, text)| give(format!("{}\t{}", if error { "error" } else { "info" }, clean(&text))))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_error(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.and_then(Totems::error).map_or(std::ptr::null_mut(), give)
}

/// # Safety
/// `s` came from this library and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: see above.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// # Safety
/// `dir` is a NUL-terminated string or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_seed_demo(dir: *const c_char) -> i32 {
    text(dir).map_or(0, |d| seed_demo(Path::new(&d)) as i32)
}
