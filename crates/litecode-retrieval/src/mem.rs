//! Best-effort heap release back to the OS after cooling heavy indexes/sessions.

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn malloc_trim(pad: usize) -> libc::c_int;
}

pub fn release_heap_to_os() {
    #[cfg(target_os = "linux")]
    unsafe {
        let _ = malloc_trim(0);
    }
}
