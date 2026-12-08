//! Independently compiled C tables exercise load-time version rejection before
//! any create/step function is called. No Rust SDK layout is shared with fixtures.
#![cfg(target_os = "linux")]
use composition_compat::Error;
use composition_native::NativeLibrary;
use std::process::Command;

fn compile_table(
    directory: &std::path::Path,
    symbol: &str,
    version: u32,
) -> std::path::PathBuf {
    let source = directory.join(format!("{symbol}.c"));
    let library = directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        symbol,
        std::env::consts::DLL_SUFFIX
    ));
    std::fs::write(
        &source,
        format!(
            r#"
#include <stdint.h>
#include <stdlib.h>
#include <stddef.h>
typedef void (*writer)(void*, const uint8_t*, size_t);
struct api {{
    uint32_t version;
    void* (*create)(void);
    int32_t (*step)(void*, const uint8_t*, size_t, writer, void*);
    void (*destroy)(void*);
}};
static void* create(void) {{ abort(); }}
static int32_t step(void* s, const uint8_t* b, size_t n, writer w, void* u) {{ abort(); }}
static void destroy(void* s) {{ abort(); }}
static const struct api table = {{ {version}, create, step, destroy }};
const struct api* {symbol}(void) {{ return &table; }}
"#
        ),
    )
    .unwrap();
    let compiler = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    let output = Command::new(compiler)
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    library
}

#[test]
#[cfg(target_os = "linux")]
fn legacy_symbol_and_wrong_table_version_are_rejected_without_instantiation() {
    let temp = tempfile::tempdir().unwrap();
    let legacy = compile_table(temp.path(), "composition_module_v1", 1);
    assert!(matches!(
        unsafe { NativeLibrary::open(legacy) },
        Err(Error::UnsupportedAbi(1))
    ));
    let wrong = compile_table(temp.path(), "composition_module_v2", 99);
    assert!(matches!(
        unsafe { NativeLibrary::open(wrong) },
        Err(Error::UnsupportedAbi(99))
    ));
}
