//! Shared initialization for the system libxml2 reader.

use std::ffi::{c_char, c_int, c_void};
use std::sync::Once;

static INIT: Once = Once::new();

#[link(name = "xml2")]
extern "C" {
    fn xmlInitParser();
    fn xmlReaderForMemory(
        bytes: *const c_char,
        len: c_int,
        url: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> *mut c_void;
}

/// Initialize libxml2 before any reader can enter its encoding registry.
///
/// # Safety
/// `bytes` must address `len` readable bytes that outlive the returned reader.
/// `encoding` must be null or a valid C string.
pub(crate) unsafe fn reader_for_memory(
    bytes: *const c_char,
    len: c_int,
    encoding: *const c_char,
    options: c_int,
) -> *mut c_void {
    // Older system libxml2 can race while lazily initializing its encoding
    // handlers. All reader entry points use this same initialization barrier.
    INIT.call_once(|| unsafe { xmlInitParser() });
    unsafe { xmlReaderForMemory(bytes, len, std::ptr::null(), encoding, options) }
}

#[cfg(test)]
mod tests {
    use crate::tree::Reader;
    use std::{env, process::Command, sync::Barrier, thread};

    #[test]
    fn concurrent_first_read() {
        const CHILD: &str = "GX3SIM_XML_COLD_READ_CHILD";
        if env::var_os(CHILD).is_none() {
            // Each child starts with an uninitialized system XML library.
            for _ in 0..4 {
                let result = Command::new(env::current_exe().unwrap())
                    .args(["--exact", "xml::tests::concurrent_first_read"])
                    .env(CHILD, "1")
                    .output()
                    .unwrap();
                assert!(
                    result.status.success()
                        && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                    "{}\n{}\n{}",
                    result.status,
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr),
                );
            }
            return;
        }

        const THREADS: usize = 12;
        let ready = Barrier::new(THREADS);
        let utf16 = "<body><LD/></body>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        thread::scope(|scope| {
            for index in 0..THREADS {
                let ready = &ready;
                let utf16 = &utf16;
                scope.spawn(move || {
                    let (input, encoding) = if index % 2 == 0 {
                        (&utf16[..], Some(c"UTF-16LE"))
                    } else {
                        (&b"<body><LD/></body>"[..], None)
                    };
                    ready.wait();
                    let mut reader = Reader::new(input, encoding, "test worksheet").unwrap();
                    assert_eq!(reader.element().unwrap(), Some(("body", 0)));
                    assert_eq!(reader.element().unwrap(), Some(("LD", 1)));
                    assert_eq!(reader.element().unwrap(), None);
                });
            }
        });
    }
}
