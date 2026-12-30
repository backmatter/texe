//! Builds that produce a PDF which is not what the document asks for.
//!
//! LaTeX carries on when the hyphenation patterns of a selected language or
//! the font definition of a selected family are missing: it logs a line and
//! substitutes English patterns or Computer Modern. The build succeeds and
//! the PDF is wrong. A normal build prevents this by locking what was
//! missing; a build that may not change its lock (`--frozen`, `--offline`,
//! a hosted build of an existing lock) cannot, and reports it with the
//! warning codes below instead of leaving it among the layout warnings.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::TexeError;
use crate::build::languages::LanguageRequest;
use crate::diagnostics::Diagnostic;

/// A selected language has no hyphenation patterns in the build.
pub(crate) const MISSING_HYPHENATION: &str = "missing-hyphenation-patterns";
/// A selected font family has no font definition in the build.
pub(crate) const MISSING_FONT_DEFINITION: &str = "missing-font-definition";

/// Whether a warning means that the PDF differs from what the document asks.
pub(crate) fn is_wrong_output(warning: &Diagnostic) -> bool {
    matches!(
        &*warning.code,
        MISSING_HYPHENATION | MISSING_FONT_DEFINITION
    )
}

const MISSES_SCHEMA: &str = "texe.registry-misses/v1";
pub(super) const MISSES_NAME: &str = "registry-misses.json";

/// Names a registry snapshot was asked for and does not have. A snapshot is
/// immutable, so a build asks once: the next one neither repeats the lookup
/// nor reports as missing what TeX Live itself does not ship.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RegistryMisses {
    schema: String,
    /// The registry metadata digest these answers belong to.
    pub(super) registry: String,
    /// Hyphenation language names without an `AddHyphen` declaration.
    pub(super) languages: BTreeSet<String>,
    /// File names no provider ships.
    pub(super) files: BTreeSet<String>,
}

impl RegistryMisses {
    /// The recorded misses for `registry`, or none when the record is
    /// absent, unreadable or about another snapshot.
    pub(super) fn read(path: &Path, registry: &str) -> Self {
        super::generated::read_local(path, super::generated::MAX_METADATA)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|misses| misses.schema == MISSES_SCHEMA && misses.registry == registry)
            .unwrap_or_else(|| Self {
                schema: MISSES_SCHEMA.to_string(),
                registry: registry.to_string(),
                ..Self::default()
            })
    }

    pub(super) fn write(&self, project_root: &Path, path: &Path) -> Result<(), TexeError> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|source| TexeError::Json {
            path: path.to_path_buf(),
            source,
        })?;
        bytes.push(b'\n');
        super::generated::write(project_root, path, &bytes)
    }
}

/// The hyphenation names a request still lacks: neither served by the locked
/// environment nor known to be absent from the registry.
pub(super) fn unserved<'a>(
    request: &'a LanguageRequest,
    available: &BTreeSet<String>,
    misses: &RegistryMisses,
) -> Vec<&'a str> {
    request
        .candidates
        .iter()
        .filter(|name| !available.contains(*name) && !misses.languages.contains(*name))
        .map(String::as_str)
        .collect()
}

/// The language a "no hyphenation patterns" warning names, from Babel
/// (`…were preloaded for (babel) the language 'German'…`) or Polyglossia
/// (``…were loaded for `german'``).
fn languages_without_patterns(log: &str) -> BTreeSet<String> {
    let text = log
        .lines()
        .map(|line| {
            let line = line.trim();
            line.strip_prefix("(babel)")
                .or_else(|| line.strip_prefix("(polyglossia)"))
                .map_or(line, str::trim)
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut languages = BTreeSet::new();
    for (start, _) in text.match_indices("No hyphenation patterns were ") {
        let tail = &text[start..text.floor_char_boundary(start + 240)];
        let Some(open) = tail.find(['\'', '`']) else {
            continue;
        };
        let name = &tail[open + 1..];
        let Some(close) = name.find('\'') else {
            continue;
        };
        let name = name[..close].trim();
        if !name.is_empty() {
            languages.insert(name.to_string());
        }
    }
    languages
}

/// What this build could not honour.
///
/// `requests` are the languages the document selects, `available` the
/// hyphenation names the locked environment serves, and `absent_definitions`
/// the font definitions the final log reports missing.
pub(super) fn warnings(
    log: &str,
    requests: &[LanguageRequest],
    available: &BTreeSet<String>,
    misses: &RegistryMisses,
    absent_definitions: &BTreeSet<String>,
) -> Vec<Diagnostic> {
    let mut warnings = Vec::new();
    let mut unserved_names = BTreeSet::new();
    let mut explained = false;
    for request in requests {
        let lacking = unserved(request, available, misses);
        if lacking.is_empty() {
            // Every name it could use is locked, or TeX Live has none.
            explained |= request
                .candidates
                .iter()
                .all(|name| misses.languages.contains(name));
            continue;
        }
        unserved_names.insert(if lacking.contains(&request.name.as_str()) {
            request.name.clone()
        } else {
            format!("{} ({})", request.name, lacking.join(", "))
        });
    }
    if !unserved_names.is_empty() {
        let names = unserved_names.into_iter().collect::<Vec<_>>().join(", ");
        let message = format!(
            "texe.lock has no hyphenation patterns for {names}, so text in that language is \
             hyphenated with the wrong ones"
        );
        warnings.push(
            Diagnostic::warning(MISSING_HYPHENATION, message)
                .help("run `texe build` without `--frozen` or `--offline` to add them"),
        );
    } else if !explained {
        // Nothing texe looked for is missing, yet the engine says patterns
        // are: a language selected in a way no scan or trace could see.
        let reported = languages_without_patterns(log);
        if !reported.is_empty() {
            let names = reported.into_iter().collect::<Vec<_>>().join(", ");
            let message = format!(
                "there are no hyphenation patterns for the language {names}, so its text is \
                 hyphenated with the wrong ones"
            );
            warnings.push(
                Diagnostic::warning(MISSING_HYPHENATION, message)
                    .help("name the language under `[languages] hyphenation` in texe.toml"),
            );
        }
    }
    let definitions = absent_definitions
        .iter()
        .filter(|name| {
            let folded = name.to_ascii_lowercase();
            !(misses.files.contains(&folded) && (folded == **name || misses.files.contains(*name)))
        })
        .map(String::as_str)
        .collect::<Vec<_>>();
    if !definitions.is_empty() {
        let message = format!(
            "texe.lock has no font definition {}, so LaTeX uses another font",
            definitions.join(", ")
        );
        warnings.push(
            Diagnostic::warning(MISSING_FONT_DEFINITION, message)
                .help("run `texe build` without `--frozen` or `--offline` to add its package"),
        );
    }
    warnings
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        MISSING_FONT_DEFINITION, MISSING_HYPHENATION, RegistryMisses, languages_without_patterns,
        warnings,
    };
    use crate::build::languages::{LanguageRequest, Origin};

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(ToString::to_string).collect()
    }

    fn request(name: &str, candidates: &[&str]) -> LanguageRequest {
        LanguageRequest {
            origin: Origin::Babel,
            name: name.to_string(),
            candidates: names(candidates),
        }
    }

    const BABEL_LOG: &str = "\
Package babel Warning: No hyphenation patterns were preloaded for
(babel)                the language 'German (current orthography)' into the for
mat.
(babel)                Please, configure your TeX system to add them and
(babel)                rebuild the format. Now I will use the patterns
(babel)                preloaded for \\language=0 instead on input line 60.
";

    #[test]
    fn engine_warnings_name_the_language_without_patterns() {
        assert_eq!(
            languages_without_patterns(BABEL_LOG),
            names(&["German (current orthography)"])
        );
        assert_eq!(
            languages_without_patterns(
                "Package polyglossia Warning: No hyphenation patterns were loaded for `french'\n\
                 (polyglossia)                I will use \\language=\\l@nohyphenation instead\n"
            ),
            names(&["french"])
        );
        assert_eq!(
            languages_without_patterns("Overfull \\hbox in paragraph"),
            BTreeSet::new()
        );
    }

    #[test]
    fn a_language_is_found_in_a_log_with_a_character_across_the_searched_part() {
        let log = "No hyphenation patterns were loaded for `french' ";
        let log = format!("{log}{}für", "x".repeat(240 - log.len() - "f".len() - 1));
        assert_eq!(languages_without_patterns(&log), names(&["french"]));
    }

    #[test]
    fn a_selected_language_without_locked_patterns_is_reported() {
        let found = warnings(
            BABEL_LOG,
            &[request("ngerman", &["ngerman", "ngerman-x-latest"])],
            &names(&["english"]),
            &RegistryMisses::default(),
            &BTreeSet::new(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, MISSING_HYPHENATION);
        assert!(found[0].message.contains("ngerman"), "{}", found[0].message);
    }

    #[test]
    fn locked_patterns_and_languages_tex_live_lacks_are_not_reported() {
        let mut misses = RegistryMisses::default();
        misses.languages.insert("austrian".into());
        misses.languages.insert("vietnamese".into());
        let found = warnings(
            // Babel still warns for Vietnamese, as it does under TeX Live.
            "Package babel Warning: No hyphenation patterns were preloaded for\n\
             (babel)                the language 'Vietnamese' into the format.\n",
            &[
                request("austrian", &["austrian", "german"]),
                request("vietnamese", &["vietnamese"]),
            ],
            &names(&["english", "german"]),
            &misses,
            &BTreeSet::new(),
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn an_unexplained_engine_warning_is_reported_by_its_language() {
        let found = warnings(
            BABEL_LOG,
            &[],
            &names(&["english"]),
            &RegistryMisses::default(),
            &BTreeSet::new(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, MISSING_HYPHENATION);
        assert!(found[0].message.contains("German (current orthography)"));
        assert!(
            found[0]
                .help
                .as_ref()
                .unwrap()
                .contains("[languages] hyphenation")
        );
    }

    #[test]
    fn a_missing_font_definition_is_reported_unless_the_registry_lacks_it() {
        let mut misses = RegistryMisses::default();
        misses.files.insert("omsxyz.fd".into());
        misses.files.insert("OMSxyz.fd".into());
        let found = warnings(
            "",
            &[],
            &BTreeSet::new(),
            &misses,
            &names(&["OT1ptm.fd", "OMSxyz.fd"]),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, MISSING_FONT_DEFINITION);
        assert!(found[0].message.contains("OT1ptm.fd"));
        assert!(!found[0].message.contains("OMSxyz.fd"));
    }

    #[test]
    fn recorded_misses_belong_to_one_registry_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(super::MISSES_NAME);
        let mut misses = RegistryMisses::read(&path, "sha256:one");
        assert_eq!(misses.languages, BTreeSet::new());
        misses.languages.insert("vietnamese".into());
        misses.files.insert("omsxyz.fd".into());
        misses.write(directory.path(), &path).unwrap();
        assert_eq!(RegistryMisses::read(&path, "sha256:one"), misses);
        assert!(
            RegistryMisses::read(&path, "sha256:two").files.is_empty(),
            "another snapshot may ship what this one lacks"
        );
    }
}
