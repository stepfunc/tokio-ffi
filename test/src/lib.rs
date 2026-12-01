#[allow(dead_code)]
pub mod ffi;
#[allow(dead_code)]
mod runtime;

pub(crate) use runtime::*;

lazy_static::lazy_static! {
    static ref VERSION: std::ffi::CString = std::ffi::CString::new("0.1.0").unwrap();
}

fn version() -> &'static std::ffi::CStr {
    &VERSION
}

impl From<crate::RuntimeError> for std::os::raw::c_int {
    fn from(err: crate::RuntimeError) -> Self {
        match err {
            crate::RuntimeError::FailedToCreateRuntime => {
                crate::ffi::RuntimeError::RuntimeCreateFailed.into()
            }
            crate::RuntimeError::CannotBlockWithinAsync => {
                crate::ffi::RuntimeError::CannotBlockWithinAsync.into()
            }
            crate::RuntimeError::RuntimeDestroyed => {
                crate::ffi::RuntimeError::RuntimeDestroyed.into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn create() -> *mut Runtime {
        unsafe {
            runtime_create(ffi::RuntimeConfig {
                num_core_threads: 1,
            })
        }
        .unwrap()
    }

    /// Long enough for anything that isn't stuck
    const LONG: Duration = Duration::from_secs(5);

    /// Runs `f` on one of the runtime's worker threads, as a callback would be. `None` means `f`
    /// panicked or didn't finish.
    fn on_worker<T: Send + 'static>(
        runtime: *mut Runtime,
        f: impl FnOnce(*mut Runtime) -> T + Send + 'static,
    ) -> Option<T> {
        let handle = unsafe { &*runtime }.handle().unwrap();
        let address = runtime as usize;
        let (tx, rx) = mpsc::channel();
        handle
            .spawn(async move {
                tx.send(f(address as *mut Runtime)).unwrap();
            })
            .unwrap();
        rx.recv_timeout(LONG).ok()
    }

    #[test]
    fn handle_fails_after_shutdown() {
        let runtime = create();
        assert_eq!(unsafe { runtime_shutdown(runtime) }, Ok(()));
        assert_eq!(
            unsafe { &*runtime }.handle().err(),
            Some(RuntimeError::RuntimeDestroyed)
        );
        unsafe { runtime_destroy(runtime) };
    }

    #[test]
    fn shutdown_twice_then_destroy() {
        let runtime = create();
        assert_eq!(unsafe { runtime_shutdown(runtime) }, Ok(()));
        assert_eq!(unsafe { runtime_shutdown(runtime) }, Ok(()));
        unsafe { runtime_destroy(runtime) };
    }

    #[test]
    fn shutdown_from_a_worker_fails() {
        let runtime = create();
        let result = on_worker(runtime, |runtime| unsafe { runtime_shutdown(runtime) });
        assert_eq!(result, Some(Err(RuntimeError::CannotBlockWithinAsync)));
        unsafe { runtime_destroy(runtime) };
    }

    #[test]
    fn destroy_from_a_worker_shuts_down_in_the_background() {
        let runtime = create();
        let result = on_worker(runtime, |runtime| unsafe { runtime_destroy(runtime) });
        assert_eq!(result, Some(()));
    }

    #[test]
    fn concurrent_shutdown_waits_for_the_runtime_to_stop() {
        let runtime = create();
        let handle = unsafe { &*runtime }.handle().unwrap();
        let (release, gate) = mpsc::channel::<()>();
        handle
            .spawn(async move {
                // a callback that doesn't return until the test releases it
                let _ = gate.recv();
            })
            .unwrap();

        let address = runtime as usize;
        let first =
            std::thread::spawn(move || unsafe { runtime_shutdown(address as *mut Runtime) });
        while unsafe { &*runtime }.handle().is_ok() {
            std::thread::yield_now();
        }

        let (tx, second) = mpsc::channel();
        std::thread::spawn(move || {
            tx.send(unsafe { runtime_shutdown(address as *mut Runtime) })
                .unwrap()
        });
        assert_eq!(
            second.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );

        release.send(()).unwrap();
        assert_eq!(second.recv_timeout(LONG), Ok(Ok(())));
        assert_eq!(first.join().unwrap(), Ok(()));
        unsafe { runtime_destroy(runtime) };
    }

    #[test]
    fn shutdown_of_a_stopped_runtime_succeeds_from_a_worker() {
        let runtime = create();
        let other = create();
        assert_eq!(unsafe { runtime_shutdown(runtime) }, Ok(()));
        let address = runtime as usize;
        let result = on_worker(other, move |_| unsafe {
            runtime_shutdown(address as *mut Runtime)
        });
        assert_eq!(result, Some(Ok(())));
        unsafe { runtime_destroy(runtime) };
        unsafe { runtime_destroy(other) };
    }
}
