# 0.10.0

* Use oo-bindgen 0.9. `shutdown` is now an ordinary method of the runtime, in every language. It fails if called from one of the runtime's threads, such as from a callback, and calling it again does nothing.
* After shutdown, `Runtime::handle()` returns `RuntimeError::RuntimeDestroyed` instead of panicking. `enter()` moves from `Runtime` to `RuntimeHandle`, so host crates call `runtime.handle()?.enter()`.
* Destroying the runtime from one of its own threads shuts it down in the background instead of panicking.

# 0.9.0

* Make `RuntimeHandle` constructible from host crate