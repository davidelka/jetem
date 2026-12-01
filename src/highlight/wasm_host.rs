//! WebAssembly engine for the [`Highlighter`] seam, on **wasmtime**.
//!
//! A WASM module is portable bytecode; wasmtime JIT-compiles it (via
//! Cranelift) to native code at load time, then calls it like a function.
//! Key ideas:
//!
//! - **Linear memory.** The module has its own flat byte array and cannot
//!   touch ours. We pass a string by asking the guest for space (`alloc`),
//!   *copying* the bytes into its memory, and passing `(ptr, len)` — just
//!   two integers. Results come back the same way. That copy is the price of
//!   the sandbox (Rhai shares Rust values directly; WASM can't).
//! - **Store / Module / Instance.** `Module` = compiled code (shareable);
//!   `Instance` = that code + its memory + globals, living in a `Store`.
//! - **Fuel.** Each executed instruction burns fuel; we refill a fixed amount
//!   per call, so a runaway loop traps instead of freezing the terminal.
//! - **Imports.** We give the guest *none* — no host functions, no WASI — so
//!   it can't print, read files or reach the network. It can only compute.
//!
//! The ABI itself is documented in `examples/highlight-wasm/src/lib.rs`.

use super::{Highlighter, Span};
use anyhow::{anyhow, Context};
use std::path::Path;
use wasmtime::{Config, Engine, Instance, Memory, Module, Store, TypedFunc};

/// Fuel per `highlight()` call (≈ instructions). Plenty for a few regexes
/// over a terminal line; a runaway loop exhausts it in milliseconds.
const FUEL_PER_CALL: u64 = 50_000_000;

pub struct WasmHighlighter {
    store: Store<()>,
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
    highlight: TypedFunc<(u32, u32), u64>,
    /// Report a failing module once, not once per line per frame.
    warned: bool,
}

impl WasmHighlighter {
    pub fn from_file(path: &Path) -> anyhow::Result<Self> {
        Self::from_bytes(&std::fs::read(path)?)
    }

    /// Compile and instantiate a module (binary `.wasm`, or `.wat` text — the
    /// `wat` feature accepts both, which the tests use for tiny modules).
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config)?;
        let module = Module::new(&engine, bytes)?;
        let mut store = Store::new(&engine, ());
        store.set_fuel(FUEL_PER_CALL)?;
        // `&[]` = no imports: the guest gets nothing from us but its exports' calls.
        let instance = Instance::new(&mut store, &module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .context("module exports no `memory`")?;
        let alloc = instance.get_typed_func(&mut store, "alloc")?;
        let highlight = instance.get_typed_func(&mut store, "highlight")?;
        Ok(Self { store, memory, alloc, highlight, warned: false })
    }

    /// One round trip across the sandbox boundary (steps 1–4 of the ABI).
    fn call(&mut self, line: &str) -> anyhow::Result<Vec<Span>> {
        self.store.set_fuel(FUEL_PER_CALL)?;
        let bytes = line.as_bytes();
        let ptr = self.alloc.call(&mut self.store, bytes.len() as u32)?;
        self.memory.write(&mut self.store, ptr as usize, bytes)?;
        let packed = self.highlight.call(&mut self.store, (ptr, bytes.len() as u32))?;
        let (out_ptr, count) = ((packed >> 32) as usize, (packed & 0xffff_ffff) as usize);

        let mut raw = vec![0u8; count.checked_mul(12).ok_or_else(|| anyhow!("bad count"))?];
        self.memory.read(&self.store, out_ptr, &mut raw)?;
        // The guest speaks UTF-8 *byte* offsets; the grid wants *char* columns.
        // Offsets that aren't on a char boundary (a buggy guest) are dropped.
        let col = |b: u32| line.get(..b as usize).map(|s| s.chars().count());
        Ok(raw
            .chunks_exact(12)
            .filter_map(|t| {
                let word = |i: usize| u32::from_le_bytes(t[i..i + 4].try_into().unwrap());
                let c = word(8);
                Some(Span {
                    start: col(word(0))?,
                    end: col(word(4))?,
                    fg: ((c >> 16) as u8, (c >> 8) as u8, c as u8),
                })
            })
            .collect())
    }
}

impl Highlighter for WasmHighlighter {
    fn highlight(&mut self, line: &str) -> Vec<Span> {
        self.call(line).unwrap_or_else(|e| {
            if !self.warned {
                eprintln!("jetem: highlight.wasm failed: {e:#}");
                self.warned = true;
            }
            Vec::new()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Build the example guest crate to `.wasm` (needs the target:
    /// `rustup target add wasm32-unknown-unknown`) and return its bytes.
    fn example_module() -> Vec<u8> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/highlight-wasm");
        let status = Command::new(env!("CARGO"))
            .args(["build", "--release", "--target", "wasm32-unknown-unknown", "--manifest-path"])
            .arg(format!("{dir}/Cargo.toml"))
            .status()
            .expect("run cargo");
        assert!(status.success(), "building the example wasm guest failed");
        std::fs::read(format!("{dir}/target/wasm32-unknown-unknown/release/highlight.wasm")).unwrap()
    }

    #[test]
    fn example_module_passes_conformance() {
        let mut h = WasmHighlighter::from_bytes(&example_module()).unwrap();
        super::super::conformance::check(&mut h);
    }

    /// A minimal hand-written module in WAT (WASM's text form): one memory,
    /// an `alloc` that always answers 0, and a `highlight` body we choose.
    fn wat(highlight_body: &str) -> String {
        format!(
            r#"(module
                 (memory (export "memory") 1)
                 (func (export "alloc") (param i32) (result i32) i32.const 0)
                 (func (export "highlight") (param i32 i32) (result i64) {highlight_body}))"#
        )
    }

    #[test]
    fn runaway_module_runs_out_of_fuel_not_hangs() {
        let mut h = WasmHighlighter::from_bytes(wat("(loop (br 0)) unreachable").as_bytes()).unwrap();
        assert_eq!(h.highlight("x"), vec![]);
        assert!(h.warned);
        // The store keeps working: the next call gets fresh fuel (and loops again).
        assert_eq!(h.highlight("y"), vec![]);
    }

    #[test]
    fn out_of_bounds_result_is_an_error_not_a_crash() {
        // Claims a million triples at the end of its 64 KiB memory.
        let body = "i64.const 0x0000FFF0000F4240";
        let mut h = WasmHighlighter::from_bytes(wat(body).as_bytes()).unwrap();
        assert_eq!(h.highlight("abc"), vec![]);
        assert!(h.warned);
    }

    #[test]
    fn module_missing_exports_fails_to_load() {
        assert!(WasmHighlighter::from_bytes(b"(module)").is_err());
    }
}
