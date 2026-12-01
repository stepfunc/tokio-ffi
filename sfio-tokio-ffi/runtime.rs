use std::future::Future;
use std::sync::{Mutex, MutexGuard};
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
pub struct Runtime {
    inner: Mutex<Inner>,
    shutting_down: Mutex<()>,
}

struct Inner {
    /// `None` once the runtime has been shut down
    runtime: Option<tokio::runtime::Runtime>,
    shutdown_timeout: Option<Duration>,
}

impl Runtime {
    fn new(runtime: tokio::runtime::Runtime) -> Self {
        Self {
            inner: Mutex::new(Inner {
                runtime: Some(runtime),
                shutdown_timeout: None,
            }),
            shutting_down: Mutex::new(()),
        }
    }

    pub(crate) fn handle(&self) -> Result<RuntimeHandle, RuntimeError> {
        let inner = self.lock()?;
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
            return match self.lock()?.runtime {
                Some(_) => Err(RuntimeError::CannotBlockWithinAsync),
                None => Ok(()),
            };
        }
        let _shutting_down = self
            .shutting_down
            .lock()
            .map_err(|_| RuntimeError::RuntimeDestroyed)?;
        let (runtime, timeout) = {
            let mut inner = self.lock()?;
            (inner.runtime.take(), inner.shutdown_timeout)
        };
        if let Some(runtime) = runtime {
            shutdown(runtime, timeout);
        }
        Ok(())
    }

    fn set_shutdown_timeout(&self, timeout: Duration) {
        // a poisoned lock means the runtime can't shut down anyway
        if let Ok(mut inner) = self.lock() {
            inner.shutdown_timeout = Some(timeout);
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Inner>, RuntimeError> {
        // only a panic while holding the lock poisons it, and nothing that holds it can panic
        self.inner
            .lock()
            .map_err(|_| RuntimeError::RuntimeDestroyed)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let Ok(inner) = self.inner.get_mut() else {
            return;
        };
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
            shutdown(runtime, inner.shutdown_timeout);
        }
    }
}

fn shutdown(runtime: tokio::runtime::Runtime, timeout: Option<Duration>) {
    match timeout {
        Some(timeout) => {
            tracing::info!("beginning runtime shutdown (timeout == {timeout:?})");
            runtime.shutdown_timeout(timeout);
        }
        None => {
            tracing::info!("beginning runtime shutdown (no timeout)");
            drop(runtime);
        }
    }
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
        drop(Box::from_raw(runtime));
    };
}

pub(crate) unsafe fn runtime_shutdown(instance: *mut Runtime) -> Result<(), RuntimeError> {
    match instance.as_ref() {
        Some(rt) => rt.shutdown(),
        None => Ok(()),
    }
}

pub(crate) unsafe fn runtime_set_shutdown_timeout(instance: *mut Runtime, timeout: Duration) {
    if let Some(rt) = instance.as_ref() {
        rt.set_shutdown_timeout(timeout);
    }
}
