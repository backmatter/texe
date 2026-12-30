//! Named pieces of bytes in a row, in which texe and the module talk.

/// What a record is, its name, and its contents.
pub(super) type Record<'a> = (u8, &'a [u8], &'a [u8]);

pub(super) fn add(bytes: &mut Vec<u8>, (kind, name, contents): Record<'_>) {
    bytes.push(kind);
    for part in [name, contents] {
        let size = u32::try_from(part.len()).expect("less than 4 GB");
        bytes.extend(size.to_le_bytes());
    }
    bytes.extend(name);
    bytes.extend(contents);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_has_its_sizes_before_its_name() {
        let mut bytes = Vec::new();
        add(&mut bytes, (b'w', b"a.tex", b"text"));
        assert_eq!(bytes, b"w\x05\0\0\0\x04\0\0\0a.textext");
    }
}
