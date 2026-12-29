//! Tables, formulas and environments of the source.
//!
//! TeX says where it lost its way, which is often behind the mistake and with
//! other words: an empty line in an `align` is `Paragraph ended before \align
//! was complete`. The source shows which mistake it is. This looks for the
//! proof, in the way of Shipout, and says nothing without one.

use super::source::{Paper, code, command};
use super::{Diagnostic, Span};

/// A line from 1, and the byte in it.
pub(super) type Point = (u32, usize);

/// Something in the source that matters for its structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command,
    /// `\begin{name}`, with the name.
    Begin(String),
    End(String),
    BraceOpen,
    BraceClose,
    /// `$`, `$$`, `\(`, `\)`, `\[` or `\]`.
    Math,
    Tab,
    /// `\\`.
    Row,
    Script,
    /// An empty line.
    Blank,
    Text,
}

#[derive(Clone, Debug)]
pub(super) struct Piece {
    pub at: Point,
    pub text: String,
    pub kind: Kind,
}

/// Read a covered text without its comments.
pub(super) fn pieces(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for (number, all) in (1..).zip(text.lines()) {
        let mut at = 0;
        let line = code(all);
        if all.trim().is_empty() {
            let (text, kind) = (String::new(), Kind::Blank);
            let at = (number, 0);
            pieces.push(Piece { at, text, kind });
            continue;
        }
        while let Some(c) = line.get(at..).and_then(|rest| rest.chars().next()) {
            let rest = &line[at..];
            let from = at;
            let mut kind = Kind::Text;
            let mut length = c.len_utf8();
            match c {
                '\\' => {
                    let name = command(rest).unwrap_or("\\");
                    length = name.len();
                    kind = match name {
                        // The parts of a long table end as rows do.
                        "\\\\" | "\\tabularnewline" | "\\cr" | "\\crcr" | "\\endfirsthead"
                        | "\\endhead" | "\\endfoot" | "\\endlastfoot" => Kind::Row,
                        "\\(" | "\\)" | "\\[" | "\\]" => Kind::Math,
                        _ => Kind::Command,
                    };
                    let argument = rest[length..].trim_start().strip_prefix('{');
                    let argument = argument.and_then(|rest| Some(rest.split_once('}')?.0));
                    if let ("\\begin" | "\\end", Some(name)) = (name, argument) {
                        length = rest.find('}').expect("the end of the name") + 1;
                        kind = if rest.starts_with("\\begin") {
                            Kind::Begin(name.to_owned())
                        } else {
                            Kind::End(name.to_owned())
                        };
                    }
                }
                '{' => kind = Kind::BraceOpen,
                '}' => kind = Kind::BraceClose,
                '&' => kind = Kind::Tab,
                '^' | '_' => kind = Kind::Script,
                '$' => {
                    kind = Kind::Math;
                    length += usize::from(rest.starts_with("$$"));
                }
                c if c.is_whitespace() => {
                    at += length;
                    continue;
                }
                _ => {}
            }
            at += length;
            let text = rest[..length].to_owned();
            let point = (number, from);
            pieces.push(Piece {
                at: point,
                text,
                kind,
            });
        }
    }
    pieces
}

/// An environment or a formula between `\[` and `\]`.
#[derive(Clone, Debug)]
pub(super) struct Part {
    pub name: String,
    pub begin: Point,
    /// Behind its `\end`, or nothing if there is none.
    pub end: Option<Point>,
    /// Behind another end that shows that its own is missing.
    pub until: Option<Point>,
}

impl Part {
    pub fn has(&self, at: Point) -> bool {
        let end = self.end.or(self.until);
        self.begin <= at && end.is_none_or(|end| at <= end)
    }

    fn lines(&self, last: u32) -> (u32, u32) {
        let end = self.end.or(self.until);
        (self.begin.0, end.map_or(last, |(line, _)| line))
    }
}

/// The environments of a text.
#[derive(Default)]
pub(super) struct Outline {
    /// In the order of their beginnings.
    pub parts: Vec<Part>,
    /// The ends of those that have not begun.
    pub strays: Vec<(Point, String)>,
    /// Environments that begin or end in the text of a definition.
    defined: Vec<String>,
}

impl Outline {
    pub fn new(pieces: &[Piece]) -> Self {
        let mut outline = Self::default();
        // What is open, with the number of braces around it.
        let mut open: Vec<(usize, usize)> = Vec::new();
        let mut depth = 0;
        for piece in pieces {
            let (begins, name) = match &piece.kind {
                Kind::BraceOpen => {
                    depth += 1;
                    continue;
                }
                Kind::BraceClose => {
                    depth = usize::saturating_sub(depth, 1);
                    // An end that is not in the same braces is one of a
                    // definition, or something that nobody can be sure of.
                    while let Some((part, _)) = open.pop_if(|(_, braces)| *braces > depth) {
                        let part = &mut outline.parts[part];
                        part.end = Some(piece.at);
                        outline.defined.push(part.name.clone());
                    }
                    continue;
                }
                Kind::Begin(name) => (true, name),
                Kind::End(name) => (false, name),
                Kind::Math if piece.text == "\\[" => (true, &piece.text),
                Kind::Math if piece.text == "\\]" => (false, &"\\[".to_owned()),
                _ => continue,
            };
            if begins {
                open.push((outline.parts.len(), depth));
                outline.parts.push(Part {
                    name: name.clone(),
                    begin: piece.at,
                    end: None,
                    until: None,
                });
                continue;
            }
            let behind = (piece.at.0, piece.at.1 + piece.text.len());
            let begun = open
                .iter()
                .rposition(|(part, braces)| outline.parts[*part].name == *name && *braces == depth);
            match begun {
                Some(begun) => {
                    for (part, _) in open.drain(begun + 1..) {
                        outline.parts[part].until = Some(behind);
                    }
                    let (part, _) = open.pop().expect("the environment");
                    outline.parts[part].end = Some(behind);
                }
                None if depth > 0 => outline.defined.push(name.clone()),
                None => outline.strays.push((piece.at, name.clone())),
            }
        }
        outline
    }

    /// The environments around a place, the outermost first.
    pub fn around(&self, at: Point) -> impl DoubleEndedIterator<Item = &Part> {
        let parts = self.parts.iter();
        parts.filter(move |part| part.name != "document" && part.has(at))
    }

    /// Whether the author has really begun one environment and ended the other.
    pub fn has_wrong_pair(&self, begin: &str, end: &str) -> bool {
        self.strays.iter().any(|(_, name)| name == end)
            || self.unclosed().any(|part| part.name == begin)
    }

    /// Those whose ends are missing for sure.
    fn unclosed(&self) -> impl DoubleEndedIterator<Item = &Part> {
        let parts = self.parts.iter().filter(|part| part.end.is_none());
        parts.filter(|part| !self.defined.contains(&part.name))
    }
}

/// Formulas with a line of their own.
pub(super) fn is_formula(name: &str) -> bool {
    const FORMULAS: [&str; 11] = [
        "\\[",
        "equation",
        "displaymath",
        "math",
        "align",
        "alignat",
        "flalign",
        "gather",
        "multline",
        "eqnarray",
        "dmath",
    ];
    FORMULAS.contains(&name.trim_end_matches('*'))
}

/// Tables, matrices and formulas with columns.
pub(super) fn is_table(name: &str) -> bool {
    const TABLES: [&str; 3] = ["tabular", "tabu", "tblr"];
    const BEGINS: [&str; 5] = ["array", "align", "longtable", "eqnarray", "flalign"];
    const ENDS: [&str; 4] = ["matrix", "matrix*", "cases", "split"];
    TABLES.iter().any(|part| name.contains(part))
        || BEGINS.iter().any(|start| name.starts_with(start))
        || ENDS.iter().any(|end| name.ends_with(end))
}

/// Commands between the rows of a table.
pub(super) const LINES: [&str; 8] = [
    "\\hline",
    "\\toprule",
    "\\midrule",
    "\\bottomrule",
    "\\cline",
    "\\cmidrule",
    "\\specialrule",
    "\\addlinespace",
];

/// Others that can stand there.
const BETWEEN: [&str; 9] = [
    "\\noalign",
    "\\hhline",
    "\\hdashline",
    "\\cdashline",
    "\\arrayrulecolor",
    "\\rowcolor",
    "\\pagebreak",
    "\\nopagebreak",
    "\\newpage",
];

/// The optional arguments of such a command by their brackets, and how many it
/// needs.
fn arguments(name: &str) -> (&'static [&'static str], usize) {
    match name {
        "\\hline" | "\\newpage" => (&[], 0),
        "\\cline" | "\\cdashline" | "\\noalign" | "\\hhline" => (&[], 1),
        "\\cmidrule" => (&["[", "("], 1),
        "\\rowcolor" | "\\arrayrulecolor" => (&["["], 1),
        "\\specialrule" => (&[], 3),
        _ => (&["["], 0),
    }
}

/// How many arguments a common command has, so that a `{` behind them is a group.
pub(super) fn arity(name: &str) -> usize {
    const TWO: [&str; 9] = [
        "\\frac",
        "\\dfrac",
        "\\tfrac",
        "\\cfrac",
        "\\binom",
        "\\dbinom",
        "\\tbinom",
        "\\overset",
        "\\underset",
    ];
    const ONE: [&str; 38] = [
        "\\acute",
        "\\bar",
        "\\bm",
        "\\boldsymbol",
        "\\breve",
        "\\caption",
        "\\check",
        "\\cite",
        "\\ddot",
        "\\dot",
        "\\emph",
        "\\footnote",
        "\\grave",
        "\\hat",
        "\\label",
        "\\mathbb",
        "\\mathbf",
        "\\mathcal",
        "\\mathfrak",
        "\\mathit",
        "\\mathrm",
        "\\mathsf",
        "\\mathtt",
        "\\mbox",
        "\\operatorname",
        "\\overline",
        "\\ref",
        "\\sqrt",
        "\\text",
        "\\textbf",
        "\\textit",
        "\\textrm",
        "\\texttt",
        "\\tilde",
        "\\underline",
        "\\vec",
        "\\widehat",
        "\\widetilde",
    ];
    if ONE.contains(&name) {
        1
    } else if TWO.contains(&name) {
        2
    } else {
        usize::MAX
    }
}

/// The last `{` that is still open where a formula ends, if TeX has stopped there, or
/// else in the formula that it reads.
pub(super) fn open_in_formula(
    pieces: &[Piece],
    at: Point,
    user: impl Fn(usize) -> Option<String>,
) -> Option<(Point, Option<String>)> {
    // The formulas around a piece, each with its first sign and its open braces.
    let mut formulas: Vec<(&str, Vec<usize>)> = Vec::new();
    let read = pieces.iter().take_while(|piece| piece.at < at).count();
    // The braces that have been open at the end of the last formula.
    let mut ended: Option<usize> = None;
    for (index, piece) in pieces[..read].iter().enumerate() {
        let is_last = index + 1 == read;
        let (mark, begins) = match (&piece.kind, &*piece.text) {
            (Kind::Blank, _) => {
                formulas.clear();
                ended = None;
                continue;
            }
            (Kind::BraceOpen, _) => {
                if let Some((_, braces)) = formulas.last_mut() {
                    braces.push(index);
                }
                ended = None;
                continue;
            }
            (Kind::BraceClose, _) => {
                // TeX has read the argument behind the formula up to this one.
                if is_last && let Some(brace) = ended {
                    return Some((pieces[brace].at, user(brace)));
                }
                // A formula that has begun in this argument has no end in it.
                while let Some((_, braces)) = formulas.last_mut() {
                    if braces.pop().is_some() {
                        break;
                    }
                    formulas.pop();
                }
                ended = None;
                continue;
            }
            (Kind::Begin(name), _) if is_formula(name) => (&**name, true),
            (Kind::End(name), _) if is_formula(name) => (&**name, false),
            (Kind::Math, "\\(" | "\\[") => (&*piece.text, true),
            (Kind::Math, "\\)") => ("\\(", false),
            (Kind::Math, "\\]") => ("\\[", false),
            (Kind::Math, mark) => {
                // In a brace, it begins another formula, as in `\mbox{$x$}`, if TeX
                // has not stopped at it.
                let open = formulas.last();
                let is_end = open
                    .is_some_and(|(open, braces)| *open == mark && (braces.is_empty() || is_last));
                (mark, !is_end)
            }
            _ => {
                ended = None;
                continue;
            }
        };
        if begins {
            formulas.push((mark, Vec::new()));
            ended = None;
            continue;
        }
        // Another end is a mistake of its own.
        ended = match formulas.pop() {
            Some((open, braces)) if open == mark => braces.last().copied(),
            _ => None,
        };
    }
    let open = formulas.last().and_then(|(_, braces)| braces.last());
    let brace = ended.or(open.copied())?;
    Some((pieces[brace].at, user(brace)))
}

/// What a file is made of, with the questions that errors are about.
pub(super) struct Structure<'s> {
    paper: &'s Paper<'s>,
    file: String,
    pieces: Vec<Piece>,
    pub outline: Outline,
}

impl<'s> Structure<'s> {
    pub fn new(paper: &'s Paper<'s>, file: &str) -> Self {
        let text = paper.text(file);
        let pieces = text.map_or_else(Vec::new, |text| pieces(&text));
        Self {
            paper,
            file: file.to_owned(),
            outline: Outline::new(&pieces),
            pieces,
        }
    }

    fn span(&self, (line, from): Point, length: usize) -> Option<Span> {
        self.paper.part(&self.file, line, from, from + length)
    }

    /// The `\begin{name}` or `\[` of a part.
    fn begin(&self, part: &Part) -> Option<Span> {
        let around = if part.name.starts_with('\\') {
            0
        } else {
            "\\begin{}".len()
        };
        self.span(part.begin, part.name.len() + around)
    }

    fn is_blank(&self, line: u32) -> bool {
        let text = self.paper.line(&self.file, line);
        text.is_none_or(|text| text.trim().is_empty())
    }

    /// The table around a place, and what its row has before the place, as
    /// pieces.
    fn row(&self, at: Point) -> Option<(&Part, Vec<&Piece>)> {
        let mut around = self.outline.around(at);
        let table = around.rfind(|part| is_table(&part.name) && part.begin < at)?;
        let mut row: Vec<&Piece> = Vec::new();
        let mut inner = 0;
        // The columns of the table and its position come first.
        let mut head = true;
        let mut braces = 0;
        let pieces = self.pieces.iter();
        let mut pieces = pieces
            .skip_while(|piece| piece.at <= table.begin)
            .take_while(|piece| piece.at < at)
            .peekable();
        while let Some(piece) = pieces.next() {
            if head {
                match (&piece.kind, &*piece.text) {
                    (Kind::BraceOpen, _) => braces += 1,
                    (Kind::BraceClose, _) => braces -= 1,
                    (_, "[" | "]") => continue,
                    _ if braces > 0 => continue,
                    _ => {}
                }
                let more = pieces.peek().map(|next| &next.kind);
                head = braces > 0 || more == Some(&Kind::BraceOpen);
                if !matches!(piece.kind, Kind::BraceOpen | Kind::BraceClose) && !head {
                    row.push(piece);
                }
                continue;
            }
            match &piece.kind {
                Kind::Begin(_) => inner += 1,
                Kind::End(_) => inner -= 1,
                Kind::Blank => continue,
                Kind::Row if inner == 0 => {
                    row.clear();
                    // `\\[2pt]`
                    if pieces.next_if(|next| next.text == "[").is_some() {
                        while pieces.next_if(|next| next.text != "]").is_some() {}
                        pieces.next();
                    }
                    continue;
                }
                Kind::Command
                    if inner == 0
                        && (LINES.contains(&&*piece.text) || BETWEEN.contains(&&*piece.text)) =>
                {
                    // If the row before has not ended, that is another mistake.
                    row.clear();
                    // Its arguments, such as `(lr){2-3}`. Other brackets are a cell.
                    let (optional, mut needed) = arguments(&piece.text);
                    let is_open = needed == 0 || piece.text == "\\rowcolor";
                    while let Some(next) = pieces.peek() {
                        let is_optional = optional.contains(&&*next.text);
                        match &*next.text {
                            "{" if needed > 0 => needed -= 1,
                            _ if is_optional && (is_open || needed > 0) => {}
                            _ => break,
                        }
                        let mut depth = 0;
                        for next in pieces.by_ref() {
                            depth += i32::from(matches!(&*next.text, "{" | "(" | "["));
                            depth -= i32::from(matches!(&*next.text, "}" | ")" | "]"));
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    continue;
                }
                _ => {}
            }
            row.push(piece);
        }
        Some((table, row))
    }

    /// Whether the row before a line such as `\hline` has not ended.
    pub fn row_is_open(&self, at: Point) -> bool {
        self.row(at).is_some_and(|(_, row)| !row.is_empty())
    }

    /// The first line up to a place whose row before it has not ended. TeX can
    /// read a whole table, or an argument with one, before it says so.
    pub fn open_rule(&self, at: Point, named: Option<&str>) -> Option<(String, Point, Span)> {
        let outer = self.outline.around(at).next();
        let from = outer.map_or(u32::MAX, |part| part.begin.0);
        let from = from.min(self.paragraph(at.0));
        let pieces = self.pieces.iter().skip_while(|piece| piece.at.0 < from);
        let mut rules = pieces
            .take_while(|piece| piece.at < at)
            .filter(|piece| named.map_or(LINES.contains(&&*piece.text), |name| piece.text == name));
        let rule = rules.find(|rule| self.row_is_open(rule.at))?;
        let span = self.span(rule.at, rule.text.len())?;
        Some((rule.text.clone(), rule.at, span))
    }

    /// The argument at a brace can have taken the `}` of another one: a command
    /// in it has no `}`, and an environment ends in its argument that has begun
    /// before it.
    pub fn taken_brace(&self, brace: Point) -> Option<(Point, Option<String>)> {
        let begin = self.pieces.iter().position(|piece| piece.at == brace)?;
        let mut open: Vec<Option<usize>> = Vec::new();
        for (index, piece) in self.pieces.iter().enumerate().skip(begin + 1) {
            match piece.kind {
                Kind::BraceOpen => open.push(Some(index)),
                Kind::Begin(_) => open.push(None),
                Kind::BraceClose => match open.pop() {
                    Some(Some(_)) => {}
                    _ => return None,
                },
                Kind::End(_) => match open.pop() {
                    Some(None) => {}
                    Some(Some(index)) => return Some((self.pieces[index].at, self.user_of(index))),
                    None => return None,
                },
                _ => {}
            }
        }
        None
    }

    /// The next end of such an environment that has not begun.
    pub fn stray_end(&self, at: Point, is: impl Fn(&str) -> bool) -> Option<Diagnostic> {
        let mut strays = self.outline.strays.iter();
        let (end, name) = strays.find(|(end, _)| *end > at)?;
        self.no_begin(*end, name).filter(|_| is(name))
    }

    /// The last environment before a line that is still open there.
    pub fn open_environment(&self, line: u32, is: impl Fn(&str) -> bool) -> Option<Diagnostic> {
        let mut parts = self.outline.unclosed();
        self.unclosed(parts.rfind(|part| part.begin.0 < line && is(&part.name))?)
    }

    /// Where to write the `\\` that is missing before a place.
    pub fn end_of_row(&self, at: Point) -> Option<Span> {
        let (_, row) = self.row(at)?;
        let last = row.last()?;
        let (line, from) = last.at;
        let end = from + last.text.len();
        self.span((line, end), 0)
    }

    /// Whether the braces and environments in a formula fit together.
    fn is_balanced(&self, formula: &Part) -> bool {
        let mut open: Vec<bool> = Vec::new();
        let pieces = self.pieces.iter();
        let pieces = pieces.skip_while(|piece| piece.at <= formula.begin);
        for piece in pieces.take_while(|piece| formula.end.is_none_or(|end| piece.at < end)) {
            let fits = match piece.kind {
                Kind::BraceOpen | Kind::Begin(_) => {
                    open.push(piece.kind == Kind::BraceOpen);
                    true
                }
                Kind::BraceClose => open.pop() == Some(true),
                // The last one ends the formula.
                Kind::End(_) => open.pop() != Some(true),
                _ => true,
            };
            if !fits {
                return false;
            }
        }
        open.is_empty()
    }

    /// Whether a command of the author can have `\left` or `\right` in it.
    fn has_delimiter_macros(&self) -> bool {
        const DEFINING: [&str; 6] = [
            "\\newcommand",
            "\\renewcommand",
            "\\providecommand",
            "\\def",
            "\\gdef",
            "DocumentCommand",
        ];
        let files = self.paper.files(&["tex", "sty", "cls"]);
        files.iter().any(|file| {
            let Some(text) = self.paper.text(file) else {
                return false;
            };
            // A definition can go on for some lines, but not in the document.
            let mut is_preamble = text.contains("\\begin{document}")
                || [".sty", ".cls"].iter().any(|end| file.ends_with(end));
            text.lines().map(code).any(|line| {
                is_preamble &= !line.contains("\\begin{document}");
                let has = |what: &str| {
                    let mut places = line.match_indices(what);
                    places.any(|(at, _)| command(&line[at..]) == Some(what))
                };
                (is_preamble || DEFINING.iter().any(|word| line.contains(word)))
                    && (has("\\left") || has("\\right"))
            })
        })
    }

    /// `\left` or `\right` without its partner in the formula around a place.
    fn delimiter(&self, at: Point) -> Option<&Piece> {
        let mut around = self.outline.around(at);
        let formula = around.find(|part| is_formula(&part.name))?;
        if !self.is_balanced(formula) || self.has_delimiter_macros() {
            return None;
        }
        let mut open: Vec<(usize, &Piece)> = Vec::new();
        let mut depth = 0;
        let pieces = self.pieces.iter();
        let pieces = pieces.skip_while(|piece| piece.at <= formula.begin);
        for piece in pieces.take_while(|piece| formula.end.is_none_or(|end| piece.at <= end)) {
            let inside = |open: &[(usize, &Piece)], depth| {
                open.last().is_some_and(|(level, _)| *level == depth)
            };
            match (&piece.kind, &*piece.text) {
                (Kind::BraceOpen | Kind::Begin(_), _) => depth += 1,
                (Kind::Command, "\\left") => open.push((depth, piece)),
                (Kind::Command, "\\right") if inside(&open, depth) => drop(open.pop()),
                (Kind::Command, "\\right") => return Some(piece),
                (Kind::BraceClose | Kind::End(_), _) => {
                    if inside(&open, depth) {
                        return open.pop().map(|(_, piece)| piece);
                    }
                    depth = usize::saturating_sub(depth, 1);
                }
                (Kind::Tab | Kind::Row, _) if inside(&open, depth) => {
                    return open.pop().map(|(_, piece)| piece);
                }
                _ => {}
            }
        }
        None
    }

    /// The second of two scripts of one kind behind the same symbol, in the
    /// formula around a place. TeX has read formulas with rows to their ends.
    pub fn second_script(&self, at: Point, mark: &str) -> Option<Span> {
        let mut around = self.outline.around(at);
        let formula = around.find(|part| is_formula(&part.name))?;
        let pieces = self.pieces.iter();
        let mut pieces = pieces
            .skip_while(|piece| piece.at <= formula.begin)
            .take_while(|piece| formula.end.is_none_or(|end| piece.at < end));
        let mut seen: Vec<&str> = Vec::new();
        while let Some(piece) = pieces.next() {
            if piece.kind != Kind::Script {
                // Primes are a superscript that others can follow.
                if piece.text != "'" {
                    seen.clear();
                }
                continue;
            }
            if piece.text == mark && seen.contains(&mark) {
                return self.span(piece.at, 1);
            }
            seen.push(&piece.text);
            let first = pieces.next()?;
            let mut depth = i32::from(first.kind == Kind::BraceOpen);
            while depth > 0 {
                match pieces.next()?.kind {
                    Kind::BraceOpen => depth += 1,
                    Kind::BraceClose => depth -= 1,
                    _ => {}
                }
            }
            // The braces of `^\frac{1}{2}` belong to the command.
            if first.kind == Kind::Command {
                return None;
            }
        }
        None
    }

    /// The braces that are open behind a line, each with the command whose
    /// argument it begins.
    pub fn open_braces(&self, line: u32) -> Vec<(Point, Option<String>)> {
        let mut open: Vec<usize> = Vec::new();
        for (index, piece) in self.pieces.iter().enumerate() {
            match piece.kind {
                _ if piece.at.0 > line => break,
                Kind::BraceOpen => open.push(index),
                Kind::BraceClose => drop(open.pop()),
                _ => {}
            }
        }
        let open = open.into_iter();
        open.map(|index| (self.pieces[index].at, self.user_of(index)))
            .collect()
    }

    /// A `}` in the paragraph up to a place that has no `{`.
    pub fn stray_brace(&self, at: Point) -> Option<Span> {
        let from = self.paragraph(at.0);
        let mut depth = 0;
        for piece in self.pieces.iter().take_while(|piece| piece.at < at) {
            match piece.kind {
                Kind::BraceOpen => depth += 1,
                Kind::BraceClose if depth > 0 => depth -= 1,
                Kind::BraceClose => {
                    let is_near = piece.at.0 >= from;
                    return self.span(piece.at, 1).filter(|_| is_near);
                }
                _ => {}
            }
        }
        None
    }

    /// The command that the argument at a brace belongs to.
    pub fn user_at(&self, brace: Point) -> Option<String> {
        let mut pieces = self.pieces.iter();
        self.user_of(pieces.position(|piece| piece.at == brace)?)
    }

    /// The command that the argument at a brace belongs to. Other arguments and
    /// a star can stand between them.
    fn user_of(&self, brace: usize) -> Option<String> {
        let mut index = brace;
        let mut arguments_before = 0;
        loop {
            index = index.checked_sub(1)?;
            let piece = &self.pieces[index];
            let begins = match &*piece.text {
                "}" => {
                    arguments_before += 1;
                    "{"
                }
                "]" => "[",
                "*" => continue,
                _ if piece.kind == Kind::Command => {
                    let is_word = piece.text.ends_with(|c: char| c.is_ascii_alphabetic());
                    let is_argument = arguments_before < arity(&piece.text);
                    return (is_word && is_argument).then(|| piece.text.clone());
                }
                _ => return None,
            };
            let mut depth = 0;
            loop {
                let text = &*self.pieces[index].text;
                depth += i32::from(text == &*piece.text) - i32::from(text == begins);
                if depth == 0 {
                    break;
                }
                index = index.checked_sub(1)?;
            }
        }
    }

    /// The first line of the paragraph that ends at a line.
    pub fn paragraph(&self, line: u32) -> u32 {
        let mut from = line;
        while from > 1 && self.is_blank(from) {
            from -= 1;
        }
        while from > 1 && !self.is_blank(from - 1) {
            from -= 1;
        }
        from
    }

    /// What begins a formula in the paragraph up to a place and does not end
    /// there: `$`, `$$` or `\(`.
    ///
    /// If one `$` is missing, TeX takes the text between two formulas for one.
    /// So this is where the last formula of TeX begins, not always the mistake.
    fn open_math(&self, at: Point) -> Option<&Piece> {
        let from = self.paragraph(at.0);
        let mut open: Option<&Piece> = None;
        let pieces = self.pieces.iter().skip_while(|piece| piece.at.0 < from);
        for piece in pieces.take_while(|piece| piece.at < at) {
            open = match (&piece.kind, &*piece.text) {
                (Kind::Math, "$" | "$$") if open.is_none() => Some(piece),
                (Kind::Math, "\\(") => Some(piece),
                (Kind::Math, _) => None,
                _ => continue,
            };
        }
        open
    }

    /// The same, if the source has no end of the formula. One that ends later can
    /// have another mistake in it.
    pub fn unclosed_math(&self, at: Point) -> Option<(Span, &str)> {
        let open = self.open_math(at)?;
        let span = self.span(open.at, open.text.len())?;
        (!self.has_end(open.at, &open.text)).then_some((span, &open.text))
    }

    /// The first `_` or `^` in the text of the paragraph up to a place. TeX
    /// stops at it, but reads an argument to its end before that.
    pub fn script_in_text(&self, at: Point) -> Option<(&str, Span)> {
        const TEXTS: [&str; 20] = [
            "\\resizebox",
            "\\scalebox",
            "\\caption",
            "\\title",
            "\\textcolor",
            "\\multicolumn",
            "\\multirow",
            "\\mbox",
            "\\emph",
            "\\textbf",
            "\\textit",
            "\\texttt",
            "\\textsc",
            "\\textsf",
            "\\underline",
            "\\section",
            "\\subsection",
            "\\subsubsection",
            "\\paragraph",
            "\\footnote",
        ];
        // The author can have made them characters like others.
        if self.paper.has_plain_scripts() {
            return None;
        }
        let from = self.paragraph(at.0);
        let pieces = self.pieces.iter().enumerate();
        let pieces = pieces.skip_while(|(_, piece)| piece.at.0 < from);
        let mut texts = Vec::new();
        for (index, piece) in pieces.take_while(|(_, piece)| piece.at < at) {
            match piece.kind {
                Kind::BraceOpen => {
                    let user = self.user_of(index);
                    // Others before the text are a color, a size or a number.
                    let is_text =
                        |user: String| TEXTS.contains(&&*user) && !self.has_next_argument(index);
                    texts.push(user.is_none_or(is_text));
                }
                Kind::BraceClose => drop(texts.pop()),
                Kind::Script if texts.iter().all(|text| *text) && !self.is_math(piece.at) => {
                    return Some((&piece.text, self.span(piece.at, 1)?));
                }
                _ => {}
            }
        }
        None
    }

    /// Whether another argument follows that of a brace.
    fn has_next_argument(&self, brace: usize) -> bool {
        let mut depth = 0;
        let mut rest = self.pieces[brace..].iter().skip_while(|piece| {
            match piece.kind {
                Kind::BraceOpen => depth += 1,
                Kind::BraceClose => depth -= 1,
                _ => {}
            }
            depth > 0
        });
        rest.nth(1).is_some_and(|next| next.kind == Kind::BraceOpen)
    }

    /// How many `$` the paragraph around a line has.
    pub fn dollars(&self, line: u32) -> usize {
        let from = self.paragraph(line);
        let pieces = self.pieces.iter().skip_while(|piece| piece.at.0 < from);
        let pieces = pieces.take_while(|piece| piece.kind != Kind::Blank);
        pieces.filter(|piece| piece.text == "$").count()
    }

    /// Whether the formula that begins at a place has an end in its paragraph.
    fn has_end(&self, (line, from): Point, mark: &str) -> bool {
        let pieces = self.pieces.iter();
        let mut rest = pieces
            .skip_while(|piece| piece.at <= (line, from))
            .take_while(|piece| piece.kind != Kind::Blank);
        match mark {
            // TeX pairs them from the beginning, so one too few is about all.
            "$" => !self.is_shifted(line),
            "$$" => rest.any(|piece| piece.text == "$$"),
            _ => {
                let end = if mark == "\\(" { "\\)" } else { "\\]" };
                let next = rest.find(|piece| piece.text == mark || piece.text == end);
                next.is_some_and(|piece| piece.text == end)
            }
        }
    }

    /// Whether a place is in an argument whose text is no formula, also if the
    /// command is in one: `$\mbox{a}$`.
    pub fn is_in_text_argument(&self, at: Point) -> bool {
        const TEXTS: [&str; 6] = [
            "\\mbox",
            "\\fbox",
            "\\hbox",
            "\\emph",
            "\\footnote",
            "\\caption",
        ];
        const STYLES: [&str; 2] = ["\\textcolor", "\\textstyle"];
        let mut depth = 0;
        let before = self.pieces.iter().enumerate();
        let before = before.take_while(|(_, piece)| piece.at < at);
        let before = before.collect::<Vec<_>>();
        for (index, piece) in before.into_iter().rev() {
            match piece.kind {
                Kind::BraceClose => depth += 1,
                Kind::BraceOpen if depth > 0 => depth -= 1,
                Kind::BraceOpen => {
                    return self.user_of(index).is_some_and(|user| {
                        let user = &*user;
                        TEXTS.contains(&user)
                            || user.starts_with("\\text") && !STYLES.contains(&user)
                    });
                }
                Kind::Math if depth == 0 => return false,
                Kind::Blank => return false,
                _ => {}
            }
        }
        false
    }

    /// Whether a `$` is missing in the paragraph around a line, or one is too
    /// many. TeX then takes the text between two formulas for one, and the
    /// formulas for text.
    pub fn is_shifted(&self, line: u32) -> bool {
        self.dollars(line) % 2 == 1
    }

    /// A `{` that is still open where the last formula up to a place ends.
    pub fn open_in_formula(&self, at: Point) -> Option<(Point, Option<String>)> {
        open_in_formula(&self.pieces, at, |brace| self.user_of(brace))
    }

    /// Whether the author has begun a formula before a place.
    pub fn is_math(&self, at: Point) -> bool {
        let mut around = self.outline.around(at);
        around.any(|part| is_formula(&part.name)) || self.open_math(at).is_some()
    }

    /// Whether a table or matrix is around a place.
    pub fn is_in_table(&self, at: Point) -> bool {
        self.outline.around(at).any(|part| is_table(&part.name))
    }

    /// The innermost list or table around a place, with its name.
    pub fn innermost(&self, at: Point, is: impl Fn(&str) -> bool) -> Option<(String, Span)> {
        let part = self.outline.around(at).rfind(|part| is(&part.name))?;
        let span = self.begin(part)?;
        Some((part.name.clone(), span))
    }

    /// The table around a place, if its `\begin` has no argument.
    pub fn table_without_columns(&self, at: Point) -> Option<(String, Span)> {
        let table = self.outline.around(at).rfind(|part| {
            let columns = ["tabular", "array", "longtable", "tabularx", "tabulary"];
            columns.contains(&part.name.trim_end_matches('*'))
        })?;
        let mut head = self.pieces.iter().skip_while(|p| p.at <= table.begin);
        let is_bare = head.next().is_none_or(|piece| {
            !matches!(piece.kind, Kind::BraceOpen) && !matches!(&*piece.text, "[" | "\\begin")
        });
        let span = self.begin(table)?;
        is_bare.then(|| (table.name.clone(), span))
    }

    /// The script before a place that starts with a command, such as the one of
    /// `x^\sqrt{2}`: its mark, the command and the place of this.
    pub fn bare_script(&self, at: Point) -> Option<(&str, &str, Span)> {
        let before = self.pieces.iter().take_while(|piece| piece.at < at);
        let before = before.collect::<Vec<_>>();
        let index = before
            .iter()
            .rposition(|piece| piece.kind == Kind::Script)?;
        let command = before.get(index + 1)?;
        let is_near = command.kind == Kind::Command && command.at.0 == at.0;
        let span = self.span(command.at, command.text.len())?;
        is_near.then_some((&before[index].text, &command.text, span))
    }

    /// The last command before a place, up to the paragraph that it is in,
    /// whose argument `is` wrong.
    pub fn wrong_argument(
        &self,
        at: Point,
        command: &str,
        is: impl Fn(&str) -> bool,
    ) -> Option<Span> {
        let from = self.paragraph(at.0);
        let mut commands = self.pieces.iter().enumerate().rev();
        commands.find_map(|(index, piece)| {
            if piece.text != command || piece.at.0 < from || piece.at > at {
                return None;
            }
            let rest = self.pieces[index + 1..].iter();
            let inside = rest
                .skip_while(|piece| piece.kind != Kind::BraceOpen)
                .skip(1);
            let inside = inside.take_while(|piece| piece.kind != Kind::BraceClose);
            let text = inside.map(|piece| &*piece.text).collect::<String>();
            is(&text).then(|| self.span(piece.at, command.len()))?
        })
    }

    /// The mistake in the environments around a place, if the source proves one.
    /// `text` is what TeX says there.
    pub fn mistake(&self, at: Point, text: &str) -> Option<Diagnostic> {
        self.empty_line(at)
            .or_else(|| self.without_end(at, text))
            .or_else(|| self.without_end_inside(at, text))
            .or_else(|| self.without_begin(at))
            .or_else(|| self.without_partner(at))
            .or_else(|| self.lonely_dollar(at))
    }

    /// A formula cannot have an empty line.
    fn empty_line(&self, at: Point) -> Option<Diagnostic> {
        if !self.is_blank(at.0) {
            return None;
        }
        let mut around = self.outline.around(at);
        let part = around.find(|part| is_formula(&part.name) && part.end.is_some())?;
        // The first of several.
        let mut line = at.0;
        while line > part.begin.0 + 1 && self.is_blank(line - 1) {
            line -= 1;
        }
        let here = self.span((line, 0), 0);
        let name = &part.name;
        Some(
            Diagnostic::error(
                "blank-line-in-formula",
                format!("TeX stops at an empty line in `{name}`"),
            )
            .at(here.clone(), "this line is empty")
            .related(self.begin(part), "the formula begins here")
            .help("remove the empty line, or write `%` on it")
            .fix("comment out the empty line", here, "%"),
        )
    }

    fn without_end(&self, at: Point, text: &str) -> Option<Diagnostic> {
        // Without its `}`, TeX cannot get out of an older paragraph. So this is
        // something that it does not read as this does, such as code.
        let from = self.paragraph(at.0);
        let mut braces = self.open_braces(u32::MAX).into_iter();
        if !text.contains("ended") && braces.any(|((line, _), _)| line < from) {
            return None;
        }
        let mut unclosed = self.outline.unclosed();
        let part = unclosed.rfind(|part| {
            let name = &part.name;
            // With another name at its end, TeX says so itself.
            let mut strays = self.outline.strays.iter();
            let other = strays.any(|(end, _)| part.has(*end));
            // At the end of the environment around it, TeX would have said so.
            let is_open = part.until.is_none_or(|(line, _)| line >= at.0);
            name != "document" && !name.starts_with('\\') && part.has(at) && !other && is_open
        })?;
        self.unclosed(part)
    }

    /// TeX reads a formula with rows as an argument. It does not find the end if
    /// one of the parts in it has none, and names only the formula.
    fn without_end_inside(&self, at: Point, text: &str) -> Option<Diagnostic> {
        let user = ["before \\", "use of \\", "\\begin{"];
        let mut user = user.iter().filter_map(|word| text.split_once(word));
        let name = user.next()?.1.split(|c: char| !c.is_ascii_alphabetic());
        let name = name.into_iter().next()?;
        let mut parts = self.outline.parts.iter();
        let named = |part: &&Part| part.begin <= at && part.name.trim_end_matches('*') == name;
        let outer = parts.rfind(named)?;
        let mut unclosed = self.outline.unclosed();
        let part = unclosed.find(|part| match outer.end {
            Some(_) => part.until == outer.end,
            None => part.begin == outer.begin,
        });
        self.unclosed(part?)
    }

    fn unclosed(&self, part: &Part) -> Option<Diagnostic> {
        let name = &part.name;
        if self.is_elsewhere(name) {
            return None;
        }
        let until = part.until;
        let until = until.and_then(|(line, _)| self.paper.whole(&self.file, line));
        Some(
            Diagnostic::error(
                "unclosed-environment",
                format!("the environment `{name}` is never closed"),
            )
            .at(self.begin(part), "it begins here")
            .related(until, format!("`{name}` must end before this"))
            .help(format!("add `\\end{{{name}}}`")),
        )
    }

    fn without_begin(&self, at: Point) -> Option<Diagnostic> {
        let last = self.end_of_block(at.0);
        let mut strays = self.outline.strays.iter();
        let ahead = |line: u32| line >= at.0 && line <= last;
        let (end, name) = strays.find(|((line, _), _)| ahead(*line))?;
        self.no_begin(*end, name)
    }

    fn no_begin(&self, end: Point, name: &String) -> Option<Diagnostic> {
        let known = self.outline.defined.contains(name) || self.is_elsewhere(name);
        // `\begin{a}` can have a wrong name as well, which TeX tells.
        let open = self.outline.unclosed().any(|part| part.has(end));
        if known || open || name.starts_with('\\') {
            return None;
        }
        let end = self.span(end, name.len() + 6);
        Some(
            Diagnostic::error(
                "mismatched-environment",
                format!("`\\end{{{name}}}` ends an environment that has not begun"),
            )
            .at(end, "no such environment is open")
            .help(format!("remove it, or add `\\begin{{{name}}}` before it")),
        )
    }

    /// The last line that can belong to the text of a line: that of its
    /// paragraph, or of an environment that this has something of.
    fn end_of_block(&self, line: u32) -> u32 {
        let last = self.paper.last_line(&self.file);
        let mut to = line;
        loop {
            let parts = self.outline.parts.iter();
            let ends = parts
                .filter(|part| part.name != "document")
                .map(|part| part.lines(last))
                .filter(|(begin, end)| (*begin..=*end).contains(&to));
            let end = ends.map(|(_, end)| end).max().unwrap_or(to);
            let goes_on = end < last && !self.is_blank(end + 1);
            let next = end + u32::from(goes_on);
            if next == to {
                return to;
            }
            to = next;
        }
    }

    fn without_partner(&self, at: Point) -> Option<Diagnostic> {
        let piece = self.delimiter(at)?;
        Some(
            Diagnostic::error(
                "unmatched-delimiter",
                "`\\left` and `\\right` do not belong together",
            )
            .at(
                self.span(piece.at, piece.text.len()),
                "this has no partner in the same formula or cell",
            )
            .help("every `\\left` needs a `\\right`; use `\\right.` if nothing should show"),
        )
    }

    /// A `$` in a formula that has begun in another way.
    fn lonely_dollar(&self, at: Point) -> Option<Diagnostic> {
        let mut around = self.outline.around(at);
        let formula = around.find(|part| is_formula(&part.name))?;
        let end = formula.end?;
        let pieces = self.pieces.iter();
        let pieces = pieces.filter(|piece| formula.begin < piece.at && piece.at < end);
        let dollars = pieces.filter(|piece| piece.text == "$").collect::<Vec<_>>();
        let lonely = dollars.last().filter(|_| dollars.len() % 2 == 1)?;
        Some(
            Diagnostic::error("unclosed-math", "a formula begins, but does not end")
                .at(self.span(lonely.at, 1), "this `$` has no partner")
                .related(self.begin(formula), "this is a formula already")
                .help("remove the `$`, or write `\\$` for a dollar sign"),
        )
    }

    /// Whether another file has a part of an environment.
    fn is_elsewhere(&self, name: &str) -> bool {
        let files = self.paper.files(&["tex", "sty", "cls"]);
        let mut files = files.iter().filter(|file| **file != self.file);
        files.any(|file| {
            let Some(text) = self.paper.text(file) else {
                return false;
            };
            let outline = Outline::new(&pieces(&text));
            let mut strays = outline.strays.iter();
            let mut parts = outline.parts.iter();
            strays.any(|(_, other)| other == name)
                || parts.any(|part| part.end.is_none() && part.name == name)
                || outline.defined.iter().any(|other| other == name)
        })
    }
}
