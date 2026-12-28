//! The list of the packages and fonts that Shipout brings.

use crate::TexeError;

const HEADER: usize = 16;
/// The name and the directory of a file.
const FILE: usize = 8;
/// The size of its contents, and where they are.
const PLACE: usize = 12;
/// The size of a part, and its SHA-256.
const PART: usize = 36;
const NEED: usize = 8;

pub(crate) struct Index {
    bytes: Vec<u8>,
    files: usize,
    parts: usize,
    text: usize,
}

fn number(bytes: &[u8], at: usize) -> usize {
    let bytes = bytes[at..at + 4].try_into().expect("four bytes");
    u32::from_le_bytes(bytes) as usize
}

impl Index {
    pub(super) fn new(bytes: Vec<u8>) -> Result<Self, TexeError> {
        let damaged = || TexeError::Toolchain("the index of Shipout is damaged".into());
        if bytes.len() < HEADER {
            return Err(damaged());
        }
        let count = |at: usize| number(&bytes, at * 4);
        let (files, parts) = (count(0), count(1));
        let text = HEADER + files * (FILE + PLACE) + parts * PART + count(2) * NEED + count(3) * 2;
        if text > bytes.len() {
            return Err(damaged());
        }
        Ok(Self {
            bytes,
            files,
            parts,
            text,
        })
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The SHA-256 and the size of a part.
    pub(super) fn part(&self, part: usize) -> Option<(String, usize)> {
        if part >= self.parts {
            return None;
        }
        let at = HEADER + self.files * (FILE + PLACE) + part * PART;
        let sha256 = hex::encode(&self.bytes[at + 4..at + PART]);
        Some((sha256, number(&self.bytes, at)))
    }

    /// The names of all files, without their directories.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        (0..self.files).filter_map(|file| {
            let start = self.text + number(&self.bytes, HEADER + file * FILE);
            let size = usize::from(*self.bytes.get(start)?);
            let name = self.bytes.get(start + 1..start + 1 + size)?;
            std::str::from_utf8(name).ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_has_names_and_parts() {
        let mut bytes = Vec::new();
        for count in [2_u32, 1, 0, 0] {
            bytes.extend(count.to_le_bytes());
        }
        // Two names in one directory.
        for (name, directory) in [(0_u32, 12_u32), (6, 12)] {
            bytes.extend(name.to_le_bytes());
            bytes.extend(directory.to_le_bytes());
        }
        bytes.extend([0; 2 * PLACE]);
        bytes.extend(7_u32.to_le_bytes());
        bytes.extend([0xab; 32]);
        for text in ["a.sty", "b.sty", "tex/"] {
            bytes.push(u8::try_from(text.len()).unwrap());
            bytes.extend(text.as_bytes());
        }
        let index = Index::new(bytes).unwrap();
        assert_eq!(index.names().collect::<Vec<_>>(), ["a.sty", "b.sty"]);
        assert_eq!(index.part(0), Some(("ab".repeat(32), 7)));
        assert_eq!(index.part(1), None);
        assert!(Index::new(vec![1; 16]).is_err());
    }
}
