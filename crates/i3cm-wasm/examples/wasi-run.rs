//! Runs a `wasm32-wasip2` command component (a `wasi:cli/command`, such as a test binary) on the
//! wasmtime engine this crate runs modules and workers on, with the same defaults (wasm stack of
//! 512 KiB, features) except epoch interruption, which the kernel uses only to stop long orders;
//! a hanging test is stopped from outside (`timeout` in `make test-text-wasm`). A test tool: it
//! runs whatever component it is given. Used as the cargo runner for the tests of crates that must also work inside a
//! component (`make test-text-wasm`):
//!
//! ```text
//! CARGO_TARGET_WASM32_WASIP2_RUNNER=target/release/examples/wasi-run \
//!     cargo test -p i3cm-text --target wasm32-wasip2
//! ```
//!
//! The component gets stdout, stderr, its arguments and of the environment only what the test
//! harness reads (`RUST_TEST_*`, `RUST_BACKTRACE`, `RUST_MIN_STACK`, `NO_COLOR`); no other
//! variables (no tokens or keys of the build), no directories, no network. Tests that rely on the
//! stack size (`on_small_stack` in `i3cm-text`) rely on these defaults: keep them. The exit code is the component's: 0, its `exit` status, 1 for an error result, 101
//! for a trap (a panic in a test is a trap: the target aborts on panic).

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::bindings::sync::Command;
use wasmtime_wasi::{I32Exit, WasiCtx, WasiCtxView, WasiView};

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

fn run(args: &[String]) -> wasmtime::Result<i32> {
    // the kernel's engine configuration, without its epoch interruption (see above)
    let engine = Engine::new(&Config::new())?;
    let mut linker = Linker::<State>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    let component = Component::from_file(&engine, &args[0])?;
    let mut wasi = WasiCtx::builder();
    wasi.inherit_stdout().inherit_stderr().args(args);
    for (k, v) in std::env::vars() {
        if k.starts_with("RUST_TEST_") || ["RUST_BACKTRACE", "RUST_MIN_STACK", "NO_COLOR"].contains(&k.as_str()) {
            wasi.env(&k, &v);
        }
    }
    let mut store = Store::new(&engine, State { wasi: wasi.build(), table: ResourceTable::new() });
    let command = Command::instantiate(&mut store, &component, &linker)?;
    match command.wasi_cli_run().call_run(&mut store) {
        Ok(Ok(())) => Ok(0),
        Ok(Err(())) => Ok(1),
        Err(e) => match e.downcast_ref::<I32Exit>() {
            Some(exit) => Ok(exit.0),
            None => Err(e),
        },
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: wasi-run <component.wasm> [args]...");
        std::process::exit(2);
    }
    let code = match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("wasi-run: {}: {e:?}", args[0]);
            101
        }
    };
    std::process::exit(code);
}
