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

    /// Spawns a task that blocks its worker thread, as a slow callback would, until the returned
    /// sender sends or is dropped
    fn block_a_worker(runtime: *mut Runtime) -> mpsc::Sender<()> {
        let (release, gate) = mpsc::channel::<()>();
        let handle = unsafe { &*runtime }.handle().unwrap();
        handle
            .spawn(async move {
                let _ = gate.recv();
            })
            .unwrap();
        release
    }

    /// Spawns a task that never completes and reports when it's dropped
    fn pending_task(runtime: *mut Runtime) -> mpsc::Receiver<()> {
        struct Dropped(mpsc::Sender<()>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (tx, rx) = mpsc::channel();
        let dropped = Dropped(tx);
        let handle = unsafe { &*runtime }.handle().unwrap();
        handle
            .spawn(async move {
                let _dropped = dropped;
                std::future::pending::<()>().await;
            })
            .unwrap();
        rx
    }

    /// Waits until a shutdown has taken the runtime. The check runs on another thread because a
    /// shutdown that held the lock would block it.
    fn wait_for_shutdown_to_start(address: usize) {
        let started = in_thread(move || {
            while unsafe { &*(address as *mut Runtime) }.handle().is_ok() {
                std::thread::yield_now();
            }
        });
        assert_eq!(started.recv_timeout(LONG), Ok(()));
    }

    /// Runs `f` on a new thread and returns a receiver for its result
    fn in_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx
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
        assert!(unsafe { &*runtime }.handle().is_ok());
        unsafe { runtime_destroy(runtime) };
    }

    #[test]
    fn destroy_from_a_worker_shuts_down_in_the_background() {
        let runtime = create();
        let dropped = pending_task(runtime);
        let result = on_worker(runtime, |runtime| unsafe { runtime_destroy(runtime) });
        assert_eq!(result, Some(()));
        assert_eq!(dropped.recv_timeout(LONG), Ok(()));
    }

    #[test]
    fn destroy_waits_for_the_runtime_to_stop() {
        let runtime = create();
        let release = block_a_worker(runtime);
        let address = runtime as usize;
        let destroyed = in_thread(move || unsafe { runtime_destroy(address as *mut Runtime) });
        assert_eq!(
            destroyed.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        release.send(()).unwrap();
        assert_eq!(destroyed.recv_timeout(LONG), Ok(()));
    }

    #[test]
    fn shutdown_stops_waiting_at_the_timeout() {
        let runtime = create();
        let _release = block_a_worker(runtime);
        unsafe { runtime_set_shutdown_timeout(runtime, Duration::ZERO) };
        let address = runtime as usize;
        let shutdown = in_thread(move || unsafe { runtime_shutdown(address as *mut Runtime) });
        assert_eq!(shutdown.recv_timeout(LONG), Ok(Ok(())));
        unsafe { runtime_destroy(runtime) };
    }

    #[test]
    fn destroy_stops_waiting_at_the_timeout() {
        let runtime = create();
        let _release = block_a_worker(runtime);
        unsafe { runtime_set_shutdown_timeout(runtime, Duration::ZERO) };
        let address = runtime as usize;
        let destroyed = in_thread(move || unsafe { runtime_destroy(address as *mut Runtime) });
        assert_eq!(destroyed.recv_timeout(LONG), Ok(()));
    }

    #[test]
    fn a_task_can_use_the_runtime_during_shutdown() {
        let runtime = create();
        let address = runtime as usize;
        let (release, gate) = mpsc::channel::<()>();
        let (tx, used) = mpsc::channel();
        let handle = unsafe { &*runtime }.handle().unwrap();
        handle
            .spawn(async move {
                let _ = gate.recv();
                let runtime = unsafe { &*(address as *mut Runtime) };
                let _ = tx.send(runtime.handle().is_ok());
            })
            .unwrap();
        let shutdown = in_thread(move || unsafe { runtime_shutdown(address as *mut Runtime) });
        wait_for_shutdown_to_start(address);
        release.send(()).unwrap();
        assert_eq!(used.recv_timeout(LONG), Ok(false));
        assert_eq!(shutdown.recv_timeout(LONG), Ok(Ok(())));
        unsafe { runtime_destroy(runtime) };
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
        wait_for_shutdown_to_start(address);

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
