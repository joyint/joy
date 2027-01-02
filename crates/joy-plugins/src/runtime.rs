// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The one WebAssembly runtime of this process.

use std::future::Future;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::Duration;

use wasmtime::component::{HasSelf, Linker};
use wasmtime::Engine;

use crate::state::State;

/// How often running plugin code is interrupted so that its time limit can be
/// seen.
const TICK: Duration = Duration::from_millis(10);

pub(crate) struct Runtime {
    pub engine: Engine,
    pub linker: Linker<State>,
    clock: Arc<Clock>,
    tokio: tokio::runtime::Runtime,
}

static RUNTIME: LazyLock<Result<Runtime, String>> =
    LazyLock::new(|| Runtime::start().map_err(|e| format!("the plugin runtime: {e:#}")));

pub(crate) fn runtime() -> Result<&'static Runtime, String> {
    RUNTIME.as_ref().map_err(Clone::clone)
}

impl Runtime {
    fn start() -> wasmtime::Result<Runtime> {
        let mut config = wasmtime::Config::new();
        config.epoch_interruption(true);
        if cfg!(target_os = "macos") {
            config.target("pulley64")?;
        }
        let engine = Engine::new(&config)?;

        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)?;
        crate::bindings::offered::Offered::add_to_linker::<_, HasSelf<State>>(
            &mut linker,
            |state| state,
        )?;

        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));
        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .thread_name("joy-plugins")
            .enable_all()
            .build()?;
        let clock = Arc::new(Clock::default());
        clock.clone().run(engine.clone())?;
        Ok(Runtime {
            engine,
            linker,
            clock,
            tokio,
        })
    }

    /// Waits for `work`, from any thread, also from one that belongs to another
    /// runtime. `None` when it took longer than `limit`.
    pub fn wait<T: Send + 'static>(
        &self,
        limit: Duration,
        work: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        let (answer, answered) = std::sync::mpsc::sync_channel(1);
        let running = self.clock.running();
        self.tokio.spawn(async move {
            let _running = running;
            let _ = answer.send(tokio::time::timeout(limit, work).await.ok());
        });
        answered.recv().ok().flatten()
    }
}

/// Moves the engine's epoch on while plugins run, and rests otherwise.
#[derive(Default)]
struct Clock {
    calls: Mutex<usize>,
    wake: Condvar,
}

struct Running(Arc<Clock>);

impl Clock {
    fn run(self: Arc<Self>, engine: Engine) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("joy-plugins-clock".into())
            .spawn(move || loop {
                let calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
                drop(
                    self.wake
                        .wait_while(calls, |calls| *calls == 0)
                        .unwrap_or_else(|e| e.into_inner()),
                );
                std::thread::sleep(TICK);
                engine.increment_epoch();
            })
            .map(drop)
    }

    fn running(self: &Arc<Self>) -> Running {
        *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.wake.notify_one();
        Running(self.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        *self.0.calls.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
    }
}
