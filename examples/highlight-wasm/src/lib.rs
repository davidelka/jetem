//! A jetem output highlighter as a **WebAssembly module** (the "guest").
//!
//! jetem (the "host") runs this inside wasmtime. The guest can't see the
//! host's memory and has no syscalls — it only has its own **linear memory**
//! (one flat byte array) and the functions it exports. So the whole plugin
//! API is a few integers crossing the boundary. The raw ABI:
//!
//! 1. host calls `alloc(len) -> ptr`: guest reserves `len` bytes in its memory
//! 2. host writes the line's UTF-8 bytes at `ptr`
//! 3. host calls `highlight(ptr, len) -> u64`, packed as `(out_ptr << 32) | count`
//! 4. host reads `count` little-endian `u32` triples at `out_ptr`:
//!    `[start_byte, end_byte, 0xRRGGBB]` — **byte** offsets into the line;
//!    the host converts them to char columns.
//!
//! Both buffers are owned by the guest and reused on every call, so nothing
//! leaks and the host never has to free anything.

use regex::Regex;
use std::sync::OnceLock;

const RED: u32 = 0xff5555;
const YELLOW: u32 = 0xf1fa8c;
const CYAN: u32 = 0x8be9fd;

// wasm32-unknown-unknown is single-threaded, so `static mut` buffers are fine;
// we go through raw pointers (`&raw mut`) to stay clear of shared references.
static mut INPUT: Vec<u8> = Vec::new();
static mut OUTPUT: Vec<u32> = Vec::new();

fn rules() -> &'static [(Regex, u32)] {
    static RULES: OnceLock<Vec<(Regex, u32)>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            (r"(?i)\b(error|failed|fatal)\b", RED),
            (r"(?i)\bwarn(ing)?\b", YELLOW),
            (r"/[\w.-]+(/[\w.-]+)*", CYAN),
        ]
        .into_iter()
        .map(|(re, color)| (Regex::new(re).unwrap(), color))
        .collect()
    })
}

#[no_mangle]
pub extern "C" fn alloc(len: u32) -> *mut u8 {
    let input = unsafe { &mut *(&raw mut INPUT) };
    input.resize(len as usize, 0);
    input.as_mut_ptr()
}

#[no_mangle]
pub extern "C" fn highlight(ptr: *const u8, len: u32) -> u64 {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let line = std::str::from_utf8(bytes).unwrap_or("");
    let out = unsafe { &mut *(&raw mut OUTPUT) };
    out.clear();
    for (re, color) in rules() {
        for m in re.find_iter(line) {
            out.extend([m.start() as u32, m.end() as u32, *color]);
        }
    }
    ((out.as_ptr() as u64) << 32) | (out.len() / 3) as u64
}
