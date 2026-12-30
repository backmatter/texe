use std::io::{self, BufRead, BufReader, Read, Write};

use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use serde_json::Value;

const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;

/// Give the files of Shipout's map to the source the names that `name_of` has for
/// them. They are in its first line, and a map that needs no change is not read on.
pub(super) fn with_names(
    bytes: &[u8],
    name_of: impl Fn(&str) -> Option<String>,
) -> io::Result<Vec<u8>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = BufReader::new(GzDecoder::new(bytes)).take(MAX_EXPANDED_BYTES);
    let mut first = Vec::new();
    input.read_until(b'\n', &mut first)?;
    let mut head: Value = serde_json::from_slice(&first)?;
    let mut changed = false;
    for file in head["files"].as_array_mut().into_iter().flatten() {
        if let Some(name) = file.as_str().and_then(&name_of) {
            *file = name.into();
            changed = true;
        }
    }
    if !changed {
        return Ok(bytes.to_vec());
    }
    // Every edit makes this file again, so its time counts more than its size.
    let mut output = GzEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut output, &head)?;
    output.write_all(b"\n")?;
    io::copy(&mut input, &mut output)?;
    if input.limit() == 0 {
        return Err(io::Error::other("the map to the source is too large"));
    }
    output.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(text: &str) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn only_the_names_in_the_first_line_change() {
        let page = "{\"page\":1,\"places\":[1,2]}\n";
        let map = packed(&format!("{{\"files\":[\"a.tex\",\"b.tex\"]}}\n{page}"));
        let moved = with_names(&map, |name| (name == "b.tex").then(|| "c/b.tex".into()));
        let mut text = String::new();
        let moved = moved.unwrap();
        GzDecoder::new(&*moved).read_to_string(&mut text).unwrap();
        let expected = format!("{{\"files\":[\"a.tex\",\"c/b.tex\"]}}\n{page}");
        assert_eq!(text, expected);
        assert_eq!(with_names(&map, |_| None).unwrap(), map);
        assert_eq!(with_names(b"", |_| None).unwrap(), b"");
        assert!(with_names(b"nonsense", |_| None).is_err());
    }
}
