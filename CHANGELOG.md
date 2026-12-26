# 0.10.0

* Use oo-bindgen 0.9. `shutdown` is now an ordinary method of the runtime, in every language. Every caller waits until the runtime has stopped, and calling it again afterwards does nothing. Called from a Tokio context, such as a callback, it fails while the runtime is still running instead of panicking.
* After shutdown, `Runtime::handle()` returns `RuntimeError::RuntimeDestroyed` instead of panicking. `enter()` moves from `Runtime` to `RuntimeHandle`: keep the handle in a variable, enter it, and move it into the host object once the guard is dropped.
* Destroying the runtime from a Tokio context shuts it down in the background instead of panicking.
* Correct the shutdown timeout's documentation: threads that outlive the timeout keep running, they aren't terminated.
* `shutdown` holds no lock while it logs, so a logger that calls `shutdown` no longer waits forever. The documentation says that `shutdown` can wait forever in a callback on the application's own thread.
* The code compiles without warnings in crates that use Rust edition 2024.

# 0.9.0

* Make `RuntimeHandle` constructible from host crate