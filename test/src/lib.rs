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

    use super::*;

    fn create() -> *mut Runtime {
        unsafe {
            runtime_create(ffi::RuntimeConfig {
                num_core_threads: 1,
            })
        }
        .unwrap()
    }

    /// Runs `f` on one of the runtime's worker threads, as a callback would be. `None` means `f`
    /// panicked.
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
        rx.recv().ok()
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
}
