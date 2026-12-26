use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use tokio::runtime::Handle;

use crate::ffi;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    RuntimeDestroyed,
    CannotBlockWithinAsync,
    FailedToCreateRuntime,
}

/// The bindings can call any method from any thread, so the state is behind a lock. That lock is
/// never held while the runtime shuts down: a task that needs it during shutdown would otherwise
/// keep its worker thread from exiting. A separate lock, which tasks never take, is held for the
/// whole shutdown so that every caller of `shutdown` returns only once the runtime has stopped.
/// Nothing panics while holding either lock, so the unwraps of `lock()` can't fail.
pub struct Runtime {
    inner: Mutex<Inner>,
    shutting_down: Mutex<()>,
}

struct Inner {
    /// `None` once the runtime has been shut down
    runtime: Option<tokio::runtime::Runtime>,
    shutdown_timeout: Option<Duration>,
    /// a caller is logging the shutdown, its start and its end
    shutdown_logged: bool,
}

impl Inner {
    /// Whether this caller is the one to log the shutdown
    fn claim_shutdown_log(&mut self) -> bool {
        self.runtime.is_some() && !std::mem::replace(&mut self.shutdown_logged, true)
    }
}

impl Runtime {
    fn new(runtime: tokio::runtime::Runtime) -> Self {
        Self {
            inner: Mutex::new(Inner {
                runtime: Some(runtime),
                shutdown_timeout: None,
                shutdown_logged: false,
            }),
            shutting_down: Mutex::new(()),
        }
    }

    pub(crate) fn handle(&self) -> Result<RuntimeHandle, RuntimeError> {
        let inner = self.inner.lock().unwrap();
        let runtime = inner
            .runtime
            .as_ref()
            .ok_or(RuntimeError::RuntimeDestroyed)?;
        Ok(RuntimeHandle::new(runtime.handle().clone()))
    }

    fn shutdown(&self) -> Result<(), RuntimeError> {
        // tokio panics if a runtime is dropped where blocking isn't allowed, and waiting for
        // another caller's shutdown could wait for this very thread
        if Handle::try_current().is_ok() {
            return match self.inner.lock().unwrap().runtime {
                Some(_) => Err(RuntimeError::CannotBlockWithinAsync),
                None => Ok(()),
            };
        }
        // logging calls the application, which can call `shutdown` again, so no lock is held
        let (log, timeout) = {
            let mut inner = self.inner.lock().unwrap();
            (inner.claim_shutdown_log(), inner.shutdown_timeout)
        };
        if log {
            log_shutdown_start(timeout);
        }
        self.stop();
        if log {
            log_shutdown_complete();
        }
        Ok(())
    }

    /// Stop the runtime, or wait until another caller has
    fn stop(&self) {
        let _shutting_down = self.shutting_down.lock().unwrap();
        let (runtime, timeout) = {
            let mut inner = self.inner.lock().unwrap();
            (inner.runtime.take(), inner.shutdown_timeout)
        };
        if let Some(runtime) = runtime {
            stop(runtime, timeout);
        }
    }

    fn set_shutdown_timeout(&self, timeout: Duration) {
        self.inner.lock().unwrap().shutdown_timeout = Some(timeout);
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap();
        let Some(runtime) = inner.runtime.take() else {
            return;
        };
        if Handle::try_current().is_ok() {
            // a destructor can't report CannotBlockWithinAsync, and blocking here would panic
            tracing::warn!(
                "runtime destroyed within an async context, shutting it down in the background"
            );
            runtime.shutdown_background();
        } else {
            log_shutdown_start(inner.shutdown_timeout);
            stop(runtime, inner.shutdown_timeout);
            log_shutdown_complete();
        }
    }
}

fn stop(runtime: tokio::runtime::Runtime, timeout: Option<Duration>) {
    match timeout {
        Some(timeout) => runtime.shutdown_timeout(timeout),
        None => drop(runtime),
    }
}

fn log_shutdown_start(timeout: Option<Duration>) {
    match timeout {
        Some(timeout) => tracing::info!("beginning runtime shutdown (timeout == {timeout:?})"),
        None => tracing::info!("beginning runtime shutdown (no timeout)"),
    }
}

fn log_shutdown_complete() {
    tracing::info!("runtime shutdown complete");
}

#[derive(Clone)]
pub(crate) struct RuntimeHandle {
    inner: Handle,
}

impl RuntimeHandle {
    pub(crate) fn new(inner: Handle) -> Self {
        Self { inner }
    }

    pub(crate) fn enter(&self) -> tokio::runtime::EnterGuard<'_> {
        self.inner.enter()
    }

    /// Run `future` to completion on the calling thread
    ///
    /// A handle can outlive the runtime's shutdown, and Tokio then still polls the future: I/O
    /// fails, a channel whose task was dropped reports it closed, but a Tokio timer panics, which
    /// aborts the process across the FFI. So `future` must not use Tokio timers.
    pub(crate) fn block_on<F: Future>(&self, future: F) -> Result<F::Output, RuntimeError> {
        if Handle::try_current().is_ok() {
            return Err(RuntimeError::CannotBlockWithinAsync);
        }
        Ok(self.inner.block_on(future))
    }

    pub(crate) fn spawn<F>(&self, future: F) -> Result<(), RuntimeError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.inner.spawn(future);
        Ok(())
    }
}

fn build_runtime<F>(f: F) -> std::result::Result<tokio::runtime::Runtime, std::io::Error>
where
    F: Fn(&mut tokio::runtime::Builder) -> &mut tokio::runtime::Builder,
{
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    f(&mut builder).enable_all().build()
}

pub(crate) unsafe fn runtime_create(
    config: ffi::RuntimeConfig,
) -> Result<*mut crate::runtime::Runtime, RuntimeError> {
    let num_threads = if config.num_core_threads == 0 {
        num_cpus::get()
    } else {
        config.num_core_threads as usize
    };

    tracing::info!("creating runtime with {} threads", num_threads);
    let runtime = build_runtime(|r| r.worker_threads(num_threads))
        .map_err(|_| RuntimeError::FailedToCreateRuntime)?;
    Ok(Box::into_raw(Box::new(Runtime::new(runtime))))
}

pub(crate) unsafe fn runtime_destroy(runtime: *mut crate::runtime::Runtime) {
    if !runtime.is_null() {
        drop(unsafe { Box::from_raw(runtime) });
    };
}

pub(crate) unsafe fn runtime_shutdown(instance: *mut Runtime) -> Result<(), RuntimeError> {
    match unsafe { instance.as_ref() } {
        Some(rt) => rt.shutdown(),
        None => Ok(()),
    }
}

pub(crate) unsafe fn runtime_set_shutdown_timeout(instance: *mut Runtime, timeout: Duration) {
    if let Some(rt) = unsafe { instance.as_ref() } {
        rt.set_shutdown_timeout(timeout);
    }
}
