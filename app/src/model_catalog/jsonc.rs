//! Pi models.json允许JSON注释；只做词法剥离，随后仍由严格JSON解析器校验。
use magumu_run_controller::{Error, Result};
pub(super) fn strip_comments(text: &str) -> Result<String> {
    let mut bytes = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .as_bytes()
        .to_vec();
    let mut index = 0;
    let mut quoted = false;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' if quoted => {
                index += 2;
                continue;
            }
            b'"' => quoted = !quoted,
            b'/' if !quoted && bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    bytes[index] = b' ';
                    index += 1;
                }
                continue;
            }
            b'/' if !quoted && bytes.get(index + 1) == Some(&b'*') => {
                let start = index;
                index += 2;
                while index + 1 < bytes.len()
                    && &bytes[index..index + 2] != b"*/"
                {
                    index += 1;
                }
                if index + 1 >= bytes.len() {
                    return Err(Error::Configuration(
                        "Pi JSON注释未闭合".into(),
                    ));
                }
                index += 2;
                for byte in &mut bytes[start..index] {
                    if *byte != b'\n' && *byte != b'\r' {
                        *byte = b' ';
                    }
                }
                continue;
            }
            _ => {}
        }
        index += 1;
    }
    String::from_utf8(bytes)
        .map_err(|_| Error::Configuration("Pi JSON不是UTF-8".into()))
}
