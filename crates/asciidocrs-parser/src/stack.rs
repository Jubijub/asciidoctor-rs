//! A stack large enough for deeply nested documents.

/// Runs `f` on a thread with a large stack: the parser, the model and the converters recurse
/// into nested blocks and lists, and the main thread's stack (8 MB, 1 MB on Windows) overflows
/// at some hundreds of levels. The memory is only reserved, not used, until it is needed.
pub fn with_large_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    #[cfg(all(target_pointer_width = "64", not(target_family = "wasm")))]
    {
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new()
                .name("main".into())
                .stack_size(1 << 30)
                .spawn_scoped(scope, f)
                .expect("a thread");
            match thread.join() {
                Ok(value) => value,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })
    }
    #[cfg(not(all(target_pointer_width = "64", not(target_family = "wasm"))))]
    f()
}
