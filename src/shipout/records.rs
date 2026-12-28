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

/// The records in some bytes. Anything else ends the list.
fn read(mut bytes: &[u8]) -> impl Iterator<Item = Record<'_>> {
    std::iter::from_fn(move || {
        let (kind, rest) = bytes.split_first()?;
        let (sizes, rest) = rest.split_at_checked(8)?;
        let size = |at: usize| {
            let size = sizes[at..at + 4].try_into().expect("four bytes");
            u32::from_le_bytes(size) as usize
        };
        let (name, rest) = rest.split_at_checked(size(0))?;
        let (contents, rest) = rest.split_at_checked(size(4))?;
        bytes = rest;
        Some((*kind, name, contents))
    })
}

/// A file that TeX has written, from the state that a session leaves.
pub(crate) fn auxiliary_file<'a>(state: &'a [u8], file: &str) -> Option<&'a [u8]> {
    let mut records = read(state);
    records.find_map(|(kind, name, contents)| {
        (kind == b'f' && name == file.as_bytes()).then_some(contents)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_come_back() {
        let records: [Record<'_>; 3] = [
            (b'v', b"", b"name"),
            (b'f', b"main.bcf", b"<x/>"),
            (0, b"", b""),
        ];
        let mut bytes = Vec::new();
        for record in records {
            add(&mut bytes, record);
        }
        assert_eq!(read(&bytes).collect::<Vec<_>>(), records);
        assert_eq!(read(&bytes[..bytes.len() - 1]).count(), 2);
        assert_eq!(auxiliary_file(&bytes, "main.bcf"), Some(&b"<x/>"[..]));
        assert_eq!(auxiliary_file(&bytes, "main.aux"), None);
    }
}
