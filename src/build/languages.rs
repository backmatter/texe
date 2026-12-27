//! The hyphenation languages a document asks for.
//!
//! TeX hyphenates with the patterns its format was built with (pdfTeX,
//! `XeTeX`) or finds through `language.dat.lua` at run time (`LuaTeX`). A locked
//! format carries only the languages whose pattern files are in the package
//! lock, and nothing put them there: `\usepackage[ngerman]{babel}` built
//! without error and hyphenated German with English patterns.
//!
//! This module reads which languages a document selects, from three places:
//! `[languages].hyphenation` in `texe.toml`, the Babel and Polyglossia
//! declarations in the project's sources, and the language definitions an
//! engine run actually loaded (which also covers a class that selects the
//! language itself). Each selection becomes the TeX Live hyphenation names
//! that would serve it; the build adds the ones the registry declares to the
//! lock and regenerates the format.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::build::generated;
use crate::package::LockedLanguage;

/// Where a language selection was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Origin {
    /// `[languages].hyphenation` in `texe.toml`.
    Configured,
    Babel,
    Polyglossia,
}

/// One language a document selects, and the hyphenation names serving it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct LanguageRequest {
    pub(super) origin: Origin,
    /// The name as the document or manifest wrote it.
    pub(super) name: String,
    /// TeX Live hyphenation language names or synonyms, any of which the
    /// selection may look up.
    pub(super) candidates: BTreeSet<String>,
}

/// What a project's sources declare, before the names are expanded.
#[derive(Debug, Default, PartialEq, Eq)]
struct Declared {
    babel: BTreeSet<String>,
    /// Document class options: Babel treats the ones it knows as languages.
    class_options: BTreeSet<String>,
    polyglossia: BTreeSet<String>,
    /// `\selectlanguage` and friends, which belong to whichever is loaded.
    selected: BTreeSet<String>,
    babel_loaded: bool,
    polyglossia_loaded: bool,
}

/// The languages the manifest and the scanned project sources select.
///
/// `lock` is the pqty lock, whose scan already lists every package and class
/// with its options and every project source file. `texmf` is the installed
/// package tree, whose Babel locale data maps a language name to its
/// hyphenation rules.
pub(super) fn requested(
    project_root: &Path,
    lock: &Path,
    texmf: &Path,
    configured: &[String],
) -> Vec<LanguageRequest> {
    let mut declared = Declared::default();
    if let Some(lock) = generated::read_local(lock, generated::MAX_METADATA)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    {
        declared_in_lock(&lock, &mut declared);
        for path in lock["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|source| source["path"].as_str())
        {
            if let Ok(bytes) = generated::read(
                project_root,
                project_root,
                &project_root.join(path),
                generated::MAX_METADATA,
            ) {
                declared_in_source(&String::from_utf8_lossy(&bytes), &mut declared);
            }
        }
    }
    let mut requests = BTreeSet::new();
    for name in configured {
        requests.insert(request(Origin::Configured, name, texmf));
    }
    if declared.babel_loaded {
        for name in &declared.babel {
            requests.insert(request(Origin::Babel, name, texmf));
        }
        // A class option is a language only when Babel knows it as one.
        for name in &declared.class_options {
            if babel_knows(texmf, name) {
                requests.insert(request(Origin::Babel, name, texmf));
            }
        }
    }
    if declared.polyglossia_loaded {
        for name in &declared.polyglossia {
            requests.insert(request(Origin::Polyglossia, name, texmf));
        }
    }
    let origin = if declared.babel_loaded {
        Some(Origin::Babel)
    } else if declared.polyglossia_loaded {
        Some(Origin::Polyglossia)
    } else {
        None
    };
    if let Some(origin) = origin {
        for name in &declared.selected {
            requests.insert(request(origin, name, texmf));
        }
    }
    requests.into_iter().collect()
}

/// The languages whose definitions an engine run read, from its recorder
/// file: Babel's `<language>.ldf` and `babel-<tag>.ini`, and Polyglossia's
/// `gloss-<language>.ldf`. This sees what no source scan can, such as a
/// class from the registry that loads Babel with a fixed language. Packages
/// such as glossaries have `.ldf` files too, and those are not languages.
pub(super) fn loaded(recorder: &str, texmf: &Path) -> Vec<LanguageRequest> {
    let mut requests = BTreeSet::new();
    for path in recorder
        .lines()
        .filter_map(|line| line.strip_prefix("INPUT "))
    {
        let path = Path::new(path);
        let Some(stem) = path.file_stem().and_then(std::ffi::OsStr::to_str) else {
            continue;
        };
        match path.extension().and_then(std::ffi::OsStr::to_str) {
            Some("ldf") => {
                if let Some(name) = stem.strip_prefix("gloss-") {
                    if valid_name(name) {
                        requests.insert(request(Origin::Polyglossia, name, texmf));
                    }
                } else if valid_name(stem) && (in_babel_directory(path) || babel_knows(texmf, stem))
                {
                    requests.insert(request(Origin::Babel, stem, texmf));
                }
            }
            Some("ini") => {
                let Some(tag) = stem.strip_prefix("babel-") else {
                    continue;
                };
                if !valid_name(tag) {
                    continue;
                }
                let rules = generated::text_local(path, generated::MAX_METADATA)
                    .ok()
                    .and_then(|ini| ini_hyphenrules(&ini));
                if let Some(rules) = rules {
                    requests.insert(LanguageRequest {
                        origin: Origin::Babel,
                        name: tag.to_string(),
                        candidates: BTreeSet::from([rules]),
                    });
                }
            }
            _ => {}
        }
    }
    requests.into_iter().collect()
}

/// Every hyphenation name the locked environment can serve: the languages
/// whose pattern files are complete in the lock, their synonyms, and the
/// names `language.us` always defines (English as language zero).
pub(super) fn available(languages: &[LockedLanguage], texmf: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for language in languages {
        names.insert(language.declaration.name.clone());
        names.extend(language.declaration.synonyms.iter().cloned());
    }
    match generated::text_local(
        &texmf.join("tex/generic/config/language.us"),
        generated::MAX_METADATA,
    ) {
        Ok(base) => names.extend(defined_names(&base)),
        Err(_) => {
            names.extend(["english", "usenglish", "USenglish", "american"].map(str::to_string));
        }
    }
    names
}

/// The languages and synonyms in the text of a `language.dat`.
pub(super) fn defined_names(language_dat: &str) -> impl Iterator<Item = String> {
    language_dat
        .lines()
        .filter_map(|line| line.split('%').next()?.split_whitespace().next())
        .map(|name| name.trim_start_matches('=').to_string())
}

fn request(origin: Origin, name: &str, texmf: &Path) -> LanguageRequest {
    let mut candidates = BTreeSet::from([name.to_string()]);
    match origin {
        Origin::Polyglossia => {
            candidates.extend(polyglossia_patterns(name).iter().map(ToString::to_string));
        }
        Origin::Babel | Origin::Configured => {
            if let Some(alias) = babel_alias(name) {
                candidates.insert(alias.to_string());
            }
            if let Some(descriptor) = babel_descriptor(texmf, name) {
                // A dialect without patterns of its own falls back to the
                // language whose definition file implements it.
                candidates.extend(descriptor.definition);
                if let Some(rules) = descriptor
                    .tag
                    .and_then(|tag| babel_ini(texmf, &tag))
                    .and_then(|ini| ini_hyphenrules(&ini))
                {
                    candidates.insert(rules);
                }
            }
        }
    }
    LanguageRequest {
        origin,
        name: name.to_string(),
        candidates,
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn declared_in_lock(lock: &serde_json::Value, declared: &mut Declared) {
    let options = |value: &serde_json::Value| {
        value["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    for package in lock["packages"].as_array().into_iter().flatten() {
        match package["name"].as_str() {
            Some("babel") => {
                declared.babel_loaded = true;
                for option in options(package) {
                    declared.babel.extend(babel_option_language(&option));
                }
            }
            Some("polyglossia") => declared.polyglossia_loaded = true,
            _ => {}
        }
    }
    for class in std::iter::once(&lock["document_class"])
        .chain(lock["loaded_classes"].as_array().into_iter().flatten())
    {
        for option in options(class) {
            declared
                .class_options
                .extend(babel_option_language(&option));
        }
    }
}

/// The language a Babel package option names, if it names one: `ngerman`,
/// `main=french`, or `spanish.mexico` (a language with a modifier).
fn babel_option_language(option: &str) -> Option<String> {
    let option = option.trim();
    let name = match option.split_once('=') {
        Some((key, value)) if key.trim() == "main" => value.trim(),
        Some(_) => return None,
        None => option,
    };
    let name = name.split('.').next().unwrap_or(name).trim();
    valid_name(name).then(|| name.to_string())
}

fn names_in(list: &str) -> impl Iterator<Item = String> + '_ {
    list.split(',')
        .map(str::trim)
        .filter(|name| valid_name(name))
        .map(str::to_string)
}

fn declared_in_source(source: &str, declared: &mut Declared) {
    static BABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\\(?:usepackage|RequirePackage)\s*\[([^\]]*)\]\s*\{\s*babel\s*\}|\\PassOptionsToPackage\s*\{([^}]*)\}\s*\{\s*babel\s*\}",
        )
        .expect("valid pattern")
    });
    static BABEL_PROVIDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\babelprovide\s*(?:\[[^\]]*\])?\s*\{([^}]*)\}").expect("valid pattern")
    });
    static POLYGLOSSIA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\set(?:default|main|other)languages?\s*(?:\[[^\]]*\])?\s*\{([^}]*)\}")
            .expect("valid pattern")
    });
    static SELECTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\\(?:selectlanguage|foreignlanguage|begin\s*\{(?:otherlanguage\*?|hyphenrules)\})\s*(?:\[[^\]]*\])?\s*\{([^}]*)\}",
        )
        .expect("valid pattern")
    });
    static LOADS_POLYGLOSSIA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(?:usepackage|RequirePackage)\s*(?:\[[^\]]*\])?\s*\{[^}]*\bpolyglossia\b")
            .expect("valid pattern")
    });
    let source = without_comments(source);
    for capture in BABEL.captures_iter(&source) {
        declared.babel_loaded = true;
        let options = capture.get(1).or_else(|| capture.get(2));
        for option in options.map_or("", |options| options.as_str()).split(',') {
            declared.babel.extend(babel_option_language(option));
        }
    }
    for capture in BABEL_PROVIDE.captures_iter(&source) {
        declared.babel.extend(names_in(&capture[1]));
    }
    if LOADS_POLYGLOSSIA.is_match(&source) {
        declared.polyglossia_loaded = true;
    }
    for capture in POLYGLOSSIA.captures_iter(&source) {
        declared.polyglossia.extend(names_in(&capture[1]));
    }
    for capture in SELECTED.captures_iter(&source) {
        declared.selected.extend(names_in(&capture[1]));
    }
}

/// Source text with TeX comments removed: a `%` not escaped by a backslash
/// ends its line.
fn without_comments(source: &str) -> String {
    let mut text = String::with_capacity(source.len());
    for line in source.lines() {
        let mut escaped = false;
        let mut end = line.len();
        for (index, character) in line.char_indices() {
            match character {
                '\\' => escaped = !escaped,
                '%' if !escaped => {
                    end = index;
                    break;
                }
                _ => escaped = false,
            }
        }
        text.push_str(&line[..end]);
        text.push('\n');
    }
    text
}

/// Whether a file is in one of Babel's own directories, `babel` for the core
/// and `babel-german` and so on for the languages.
fn in_babel_directory(path: &Path) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name.starts_with("babel"))
}

fn babel_knows(texmf: &Path, name: &str) -> bool {
    babel_alias(name).is_some() || babel_descriptor(texmf, name).is_some()
}

struct BabelDescriptor {
    /// The locale tag whose `.ini` describes the language (`de-AT`).
    tag: Option<String>,
    /// The language whose `.ldf` implements this one (`german` for
    /// `austrian`).
    definition: Option<String>,
}

/// Babel's descriptor for a language name, `locale/<dir>/babel-<name>.tex`.
/// Babel ships one for every name it accepts, old spellings included.
fn babel_descriptor(texmf: &Path, name: &str) -> Option<BabelDescriptor> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\BabelBeforeIni\s*\{([A-Za-z0-9-]+)\}").expect("valid pattern")
    });
    static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\BabelDefinitionFile\s*\{[^}]*\}\s*\{([A-Za-z0-9_-]+)\}")
            .expect("valid pattern")
    });
    if !valid_name(name) {
        return None;
    }
    let file = format!("babel-{name}.tex");
    let text = locale_file(texmf, &file)?;
    Some(BabelDescriptor {
        tag: TAG.captures(&text).map(|capture| capture[1].to_string()),
        definition: DEFINITION
            .captures(&text)
            .map(|capture| capture[1].to_string()),
    })
}

fn babel_ini(texmf: &Path, tag: &str) -> Option<String> {
    locale_file(texmf, &format!("babel-{tag}.ini"))
}

/// A file from Babel's locale tree, which holds one directory per language.
fn locale_file(texmf: &Path, name: &str) -> Option<String> {
    let locale = texmf.join("tex/generic/babel/locale");
    let mut directories = std::fs::read_dir(&locale)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    directories.sort();
    directories.into_iter().find_map(|directory| {
        generated::text_local(&directory.join(name), generated::MAX_METADATA).ok()
    })
}

/// `hyphenrules = ukenglish` from a Babel locale `.ini`.
fn ini_hyphenrules(ini: &str) -> Option<String> {
    ini.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        (key.trim() == "hyphenrules" && valid_name(value)).then(|| value.to_string())
    })
}

/// Babel option names that are neither a TeX Live hyphenation name nor
/// described by a locale file: the historical `…b` definition files.
fn babel_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "frenchb" | "francais" | "canadien" | "acadian" => "french",
        "germanb" | "austrian" => "german",
        "ngermanb" | "naustrian" | "nswissgerman" => "ngerman",
        "UKenglish" | "british" | "australian" | "newzealand" => "ukenglish",
        "portuges" | "brazil" | "brazilian" => "portuguese",
        "norsk" | "norwegian" => "bokmal",
        "magyar" => "hungarian",
        "russianb" => "russian",
        "ukraineb" => "ukrainian",
        "bulgarianb" => "bulgarian",
        "polutonikogreek" => "greek",
        "mexican" => "spanish",
        _ => return None,
    })
}

/// The hyphenation names a Polyglossia language can select through its
/// options (`spelling`, `variant`, `script`), all of which TeX Live preloads.
fn polyglossia_patterns(name: &str) -> &'static [&'static str] {
    match name {
        "german" => &["ngerman", "german", "swissgerman"],
        "english" => &["ukenglish", "usenglishmax"],
        "greek" => &["monogreek", "greek", "ancientgreek"],
        "latin" => &["latin", "classiclatin", "liturgicallatin"],
        "norwegian" | "norsk" => &["bokmal", "nynorsk"],
        "nynorsk" => &["nynorsk"],
        "portuguese" | "brazil" => &["portuguese"],
        "serbian" => &["serbian", "serbianc"],
        "mongolian" => &["mongolian", "mongolianlmc"],
        "kurdish" => &["kurmanji"],
        "sorbian" => &["uppersorbian"],
        "magyar" => &["hungarian"],
        "bahasai" | "indonesian" => &["indonesian"],
        "slovene" => &["slovenian"],
        "gaelic" | "scottish" => &["irish"],
        "austrian" => &["ngerman", "german"],
        "british" | "australian" | "newzealand" => &["ukenglish"],
        "american" => &["usenglishmax"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use super::{
        Declared, Origin, available, babel_option_language, declared_in_lock, declared_in_source,
        loaded, requested,
    };

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(ToString::to_string).collect()
    }

    fn locale(texmf: &Path, directory: &str, name: &str, contents: &str) {
        let path = texmf
            .join("tex/generic/babel/locale")
            .join(directory)
            .join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn babel_options_name_languages_only() {
        assert_eq!(babel_option_language("ngerman"), Some("ngerman".into()));
        assert_eq!(
            babel_option_language(" main = french "),
            Some("french".into())
        );
        assert_eq!(
            babel_option_language("spanish.mexico"),
            Some("spanish".into())
        );
        assert_eq!(babel_option_language("shorthands=off"), None);
        assert_eq!(babel_option_language("provide=*"), None);
        assert_eq!(babel_option_language(""), None);
    }

    #[test]
    fn the_package_scan_supplies_babel_and_class_options() {
        let lock = serde_json::json!({
            "document_class": {"name": "scrartcl", "options": ["ngerman", "a4paper"]},
            "packages": [
                {"name": "babel", "options": ["main=french", "english", "shorthands=off"]},
                {"name": "polyglossia", "options": []}
            ]
        });
        let mut declared = Declared::default();
        declared_in_lock(&lock, &mut declared);
        assert!(declared.babel_loaded && declared.polyglossia_loaded);
        assert_eq!(declared.babel, names(&["english", "french"]));
        assert_eq!(declared.class_options, names(&["a4paper", "ngerman"]));
    }

    #[test]
    fn sources_declare_languages_outside_comments() {
        let mut declared = Declared::default();
        declared_in_source(
            r"\usepackage{polyglossia}
\setdefaultlanguage[spelling=new]{german}
\setotherlanguages{french, english}
\setotherlanguage{greek} % \setotherlanguage{klingon}
% \babelprovide{latin}
\babelprovide[import, main]{spanish}
\PassOptionsToPackage{norsk}{babel}
50\% \selectlanguage{italian}
\begin{otherlanguage*}{dutch}\end{otherlanguage*}
\foreignlanguage{polish}{tekst}
",
            &mut declared,
        );
        assert!(declared.polyglossia_loaded && declared.babel_loaded);
        assert_eq!(
            declared.polyglossia,
            names(&["english", "french", "german", "greek"])
        );
        assert_eq!(declared.babel, names(&["norsk", "spanish"]));
        assert_eq!(declared.selected, names(&["dutch", "italian", "polish"]));
    }

    #[test]
    fn babel_names_follow_the_locked_locale_data() {
        let texmf = tempfile::tempdir().unwrap();
        locale(
            texmf.path(),
            "de",
            "babel-austrian.tex",
            "\\BabelBeforeIni{de-AT}{%\n  \\BabelDefinitionFile{0}{german}{}}\n",
        );
        locale(
            texmf.path(),
            "de",
            "babel-de-AT.ini",
            "[identification]\nname.babel = austrian\n[typography]\nhyphenrules = ngerman-x-latest\n",
        );
        locale(
            texmf.path(),
            "en",
            "babel-british.tex",
            "\\BabelBeforeIni{en-GB}{}\n",
        );
        locale(
            texmf.path(),
            "en",
            "babel-en-GB.ini",
            "[typography]\nhyphenrules = ukenglish\n",
        );
        let project = tempfile::tempdir().unwrap();
        fs::write(
            project.path().join("main.tex"),
            "\\selectlanguage{british}\n",
        )
        .unwrap();
        let lock = project.path().join("pqty.lock");
        fs::write(
            &lock,
            serde_json::to_vec(&serde_json::json!({
                "document_class": {"name": "article", "options": ["austrian", "twoside"]},
                "packages": [{"name": "babel", "options": []}],
                "sources": [{"path": "main.tex"}]
            }))
            .unwrap(),
        )
        .unwrap();

        let requests = requested(project.path(), &lock, texmf.path(), &["polish".to_string()]);
        let found = requests
            .iter()
            .map(|request| {
                (
                    request.origin,
                    request.name.as_str(),
                    request.candidates.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            vec![
                (Origin::Configured, "polish", names(&["polish"])),
                (
                    Origin::Babel,
                    "austrian",
                    names(&["austrian", "german", "ngerman-x-latest"])
                ),
                (Origin::Babel, "british", names(&["british", "ukenglish"])),
            ],
            "`twoside` is not a language Babel knows"
        );
    }

    #[test]
    fn polyglossia_languages_cover_their_variants() {
        let project = tempfile::tempdir().unwrap();
        fs::write(
            project.path().join("main.tex"),
            "\\usepackage{polyglossia}\n\\setmainlanguage{german}\n",
        )
        .unwrap();
        let lock = project.path().join("pqty.lock");
        fs::write(
            &lock,
            serde_json::to_vec(&serde_json::json!({
                "packages": [{"name": "polyglossia", "options": []}],
                "sources": [{"path": "main.tex"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let requests = requested(project.path(), &lock, Path::new("/missing-texmf"), &[]);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].origin, Origin::Polyglossia);
        assert_eq!(
            requests[0].candidates,
            names(&["german", "ngerman", "swissgerman"])
        );
    }

    #[test]
    fn an_engine_run_reports_the_definitions_it_loaded() {
        let texmf = tempfile::tempdir().unwrap();
        let ini = texmf
            .path()
            .join("tex/generic/babel/locale/pl/babel-pl.ini");
        fs::create_dir_all(ini.parent().unwrap()).unwrap();
        fs::write(&ini, "[typography]\nhyphenrules = polish\n").unwrap();
        let recorder = format!(
            "PWD /project\n\
             INPUT /tree/tex/generic/babel-german/ngerman.ldf\n\
             INPUT /tree/tex/latex/polyglossia/gloss-french.ldf\n\
             INPUT /babel-paper/tex/latex/glossaries-english/glossaries-english.ldf\n\
             INPUT /tree/tex/latex/datatool/datatool-utf8.ldf\n\
             INPUT /project/frenchb.ldf\n\
             INPUT {}\n\
             INPUT /tree/tex/latex/base/article.cls\n\
             OUTPUT main.log\n",
            ini.display()
        );
        let requests = loaded(&recorder, texmf.path());
        let found = requests
            .iter()
            .map(|request| {
                (
                    request.origin,
                    request.name.as_str(),
                    request.candidates.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            vec![
                (Origin::Babel, "frenchb", names(&["french", "frenchb"])),
                (Origin::Babel, "ngerman", names(&["ngerman"])),
                (Origin::Babel, "pl", names(&["polish"])),
                (Origin::Polyglossia, "french", names(&["french"])),
            ]
        );
    }

    #[test]
    fn english_is_always_available_as_language_zero() {
        let texmf = tempfile::tempdir().unwrap();
        let config = texmf.path().join("tex/generic/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("language.us"),
            "% comment\nenglish hyphen.tex % do not change\n=usenglish\n=USenglish\n=american\n\
             nohyphenation zerohyph.tex\n",
        )
        .unwrap();
        let languages: Vec<crate::package::LockedLanguage> =
            serde_json::from_value(serde_json::json!([{
                "provider": "hyphen-german",
                "declaration": {
                    "name": "ngerman", "synonyms": ["ngerman-alias"],
                    "loader": "tex/l.tex", "patterns": [], "exceptions": [],
                    "left_hyphen_min": 2, "right_hyphen_min": 2, "attributes": []
                }
            }]))
            .unwrap();
        assert_eq!(
            available(&languages, texmf.path()),
            names(&[
                "USenglish",
                "american",
                "english",
                "ngerman",
                "ngerman-alias",
                "nohyphenation",
                "usenglish"
            ])
        );
    }
}
