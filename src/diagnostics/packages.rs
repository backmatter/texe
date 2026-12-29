//! Which package defines a command or an environment. These are the ones that
//! people use without loading the package. Shipout has the same list.

/// The package of a command, without its backslash.
pub(super) fn of_command(name: &str) -> Option<&'static str> {
    find(COMMANDS, name)
}

pub(super) fn of_environment(name: &str) -> Option<&'static str> {
    find(ENVIRONMENTS, name.trim_end_matches('*'))
}

fn find(table: &[(&'static str, &str)], name: &str) -> Option<&'static str> {
    let mut rows = table.iter();
    let row = rows.find(|(_, names)| names.split(' ').any(|known| known == name));
    row.map(|(package, _)| *package)
}

/// The commands that some package defines.
pub(super) fn commands() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().flat_map(|(_, names)| names.split(' '))
}

/// Commands of LaTeX that people misspell.
pub(super) fn common() -> impl Iterator<Item = &'static str> {
    const NAMES: &str = "section subsection subsubsection paragraph chapter part textbf textit \
                         texttt textsc textsf textrm textsl emph underline label ref pageref \
                         cite caption footnote item begin end title author date maketitle \
                         tableofcontents bibliography bibliographystyle usepackage \
                         documentclass newcommand renewcommand newenvironment input include \
                         centering hspace vspace newpage clearpage noindent hline cline \
                         multicolumn textwidth linewidth columnwidth frac sqrt sum prod int \
                         infty partial alpha beta gamma delta epsilon varepsilon theta lambda \
                         sigma omega mathbf mathrm mathcal mathit left right cdot times leq geq \
                         neq approx equiv rightarrow leftarrow ldots cdots quad qquad appendix \
                         thanks today verb small large footnotesize";
    NAMES.split_whitespace()
}

/// Whether a command only works in a formula. TeX says `Missing $ inserted` also
/// for a command that does not work in one, so not to know is important here.
pub(super) fn is_math(name: &str) -> bool {
    const NAMES: &str = "frac dfrac tfrac cfrac binom sqrt sum prod coprod int iint iiint oint \
                         bigcup bigcap bigoplus bigotimes lim sup inf max min log ln exp sin cos \
                         tan infty partial nabla forall exists in notin subset subseteq supset \
                         supseteq cup cap setminus emptyset times cdot div pm mp leq geq le ge \
                         neq ne ll gg approx equiv sim simeq cong propto oplus otimes wedge vee \
                         neg to mapsto rightarrow leftarrow Rightarrow Leftarrow leftrightarrow \
                         Leftrightarrow longrightarrow implies iff cdots vdots ddots alpha beta \
                         gamma delta epsilon varepsilon zeta eta theta vartheta iota kappa lambda \
                         mu nu xi pi varpi rho varrho sigma varsigma tau upsilon phi varphi chi \
                         psi omega Gamma Delta Theta Lambda Xi Pi Sigma Upsilon Phi Psi Omega ell \
                         hbar Re Im aleph hat widehat bar overline tilde widetilde vec dot ddot \
                         mathbb mathbf mathrm mathcal mathfrak mathsf mathit mathscr left right \
                         langle rangle lfloor rfloor lceil rceil prime perp parallel mid";
    NAMES.split_whitespace().any(|known| known == name)
}

/// The environments of LaTeX and of the packages here.
pub(super) fn environments() -> impl Iterator<Item = &'static str> {
    let own = LATEX.split(' ');
    own.chain(ENVIRONMENTS.iter().flat_map(|(_, names)| names.split(' ')))
}

const LATEX: &str = "abstract array center description displaymath document enumerate eqnarray \
                     equation figure flushleft flushright itemize list math minipage picture \
                     quotation quote tabbing table tabular thebibliography titlepage verbatim \
                     verse";

const COMMANDS: &[(&str, &str)] = &[
    (
        "amsmath",
        "text eqref dfrac tfrac binom dbinom tbinom boldsymbol operatorname DeclareMathOperator \
         numberwithin intertext substack overset underset xrightarrow xleftarrow iint iiint \
         implies impliedby iff tag notag allowdisplaybreaks cfrac dots dotsc dotsb pmb \
         varinjlim varprojlim lvert rvert lVert rVert",
    ),
    (
        "amssymb",
        "mathbb mathfrak checkmark blacksquare square nexists varnothing leqslant geqslant \
         lesssim gtrsim triangleq trianglelefteq subsetneq supsetneq nmid nsubseteq \
         rightsquigarrow twoheadrightarrow hookrightarrow curvearrowright complement \
         therefore because lozenge bigstar ltimes rtimes Vdash vDash nleq ngeq hbar",
    ),
    (
        "mathtools",
        "coloneqq eqqcolon DeclarePairedDelimiter mathclap prescript xmapsto",
    ),
    (
        "amsthm",
        "theoremstyle newtheoremstyle qedhere swapnumbers qedsymbol",
    ),
    ("bm", "bm"),
    ("mathrsfs", "mathscr"),
    ("dsfont", "mathds"),
    ("bbm", "mathbbm"),
    ("cancel", "cancel bcancel xcancel cancelto"),
    ("physics", "dv pdv bra ket braket ketbra expval"),
    ("siunitx", "SI si num qty unit qtyrange SIrange ang sisetup"),
    (
        "graphicx",
        "includegraphics graphicspath rotatebox scalebox resizebox reflectbox",
    ),
    (
        "xcolor",
        "textcolor color colorbox fcolorbox definecolor rowcolors colorlet",
    ),
    ("colortbl", "rowcolor columncolor cellcolor arrayrulecolor"),
    (
        "hyperref",
        "url href hyperref autoref hypersetup nameref texorpdfstring phantomsection hyperlink \
         hypertarget nolinkurl",
    ),
    ("cleveref", "cref Cref crefrange crefname Crefname"),
    (
        "natbib",
        "citep citet citealt citealp citeauthor citeyear citeyearpar bibpunct",
    ),
    (
        "biblatex",
        "addbibresource printbibliography textcite parencite autocite footcite fullcite",
    ),
    (
        "booktabs",
        "toprule midrule bottomrule cmidrule addlinespace",
    ),
    ("multirow", "multirow"),
    ("makecell", "makecell thead"),
    ("caption", "captionsetup captionof"),
    ("subcaption", "subcaption subcaptionbox subref"),
    ("subfig", "subfloat"),
    ("float", "floatstyle newfloat restylefloat"),
    ("enumitem", "setlist newlist"),
    ("geometry", "geometry newgeometry restoregeometry"),
    (
        "setspace",
        "onehalfspacing doublespacing singlespacing setstretch",
    ),
    (
        "fancyhdr",
        "fancyhf fancyhead fancyfoot fancypagestyle lhead chead rhead lfoot cfoot rfoot",
    ),
    ("titlesec", "titleformat titlespacing"),
    (
        "listings",
        "lstinputlisting lstset lstinline lstdefinestyle lstdefinelanguage",
    ),
    ("minted", "mintinline inputminted setminted usemintedstyle"),
    ("tikz", "tikz usetikzlibrary tikzset draw node"),
    ("pgfplots", "pgfplotsset addplot"),
    ("soul", "hl ul st sethlcolor"),
    ("ulem", "sout uline uwave normalem"),
    ("csquotes", "enquote textquote blockquote"),
    ("todonotes", "todo missingfigure listoftodos"),
    ("lipsum", "lipsum"),
    ("blindtext", "blindtext Blindtext"),
    ("xspace", "xspace"),
    ("textcomp", "texttrademark textdegree"),
    ("gensymb", "degree celsius ohm micro"),
    ("eurosym", "euro"),
    ("pdfpages", "includepdf"),
    ("lscape", "landscape"),
    ("appendix", "appendixpage"),
    (
        "fontspec",
        "setmainfont setsansfont setmonofont fontspec newfontfamily",
    ),
    ("unicode-math", "setmathfont"),
    (
        "fontawesome5",
        "faGithub faEnvelope faPhone faLinkedin faIcon",
    ),
    ("algorithm2e", "SetKwInOut SetAlgoLined KwData KwResult"),
    (
        "algpseudocode",
        "State Require Ensure For EndFor If EndIf While EndWhile Procedure Return",
    ),
    (
        "glossaries",
        "gls Gls glspl newacronym newglossaryentry makeglossaries printglossaries",
    ),
    ("microtype", "microtypesetup textls"),
    ("nicefrac", "nicefrac"),
    ("tabularx", "newcolumntype"),
];

const ENVIRONMENTS: &[(&str, &str)] = &[
    (
        "amsmath",
        "align gather multline split aligned gathered cases matrix pmatrix bmatrix Bmatrix \
         vmatrix Vmatrix smallmatrix flalign alignat subequations",
    ),
    ("mathtools", "dcases rcases"),
    ("amsthm", "proof"),
    ("listings", "lstlisting"),
    ("minted", "minted"),
    ("tikz", "tikzpicture scope"),
    ("tikz-cd", "tikzcd"),
    ("pgfplots", "axis semilogyaxis loglogaxis"),
    ("algorithm", "algorithm"),
    ("algpseudocode", "algorithmic"),
    ("tabularx", "tabularx"),
    ("longtable", "longtable"),
    ("tabularray", "tblr longtblr"),
    ("threeparttable", "threeparttable tablenotes"),
    ("subcaption", "subfigure subtable"),
    ("wrapfig", "wrapfigure wraptable"),
    ("multicol", "multicols"),
    ("lscape", "landscape"),
    ("rotating", "sidewaysfigure sidewaystable"),
    ("tcolorbox", "tcolorbox"),
    ("comment", "comment"),
    ("adjustbox", "adjustbox"),
    ("setspace", "spacing singlespace onehalfspace doublespace"),
    ("appendix", "appendices"),
    ("mdframed", "mdframed"),
    ("fancyvrb", "Verbatim"),
];

/// The nearest of some names, if one is so near that it is probably meant.
pub(super) fn nearest<'n>(
    wrong: &str,
    names: impl IntoIterator<Item = &'n str>,
) -> Option<&'n str> {
    let limit = (wrong.chars().count() / 3).clamp(1, 3);
    let names = names.into_iter().filter(|name| *name != wrong);
    let near = names.filter_map(|name| {
        let distance = distance(wrong, name);
        (distance <= limit).then_some((distance, name))
    });
    near.min().map(|(_, name)| name)
}

/// How many letters to insert, remove, change or swap with their neighbor.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 3 {
        return usize::MAX;
    }
    let mut above: Vec<usize> = (0..=b.len()).collect();
    let mut before = above.clone();
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, y) in b.iter().enumerate() {
            let change = usize::from(!x.eq_ignore_ascii_case(y));
            let mut least = (above[j] + change).min(above[j + 1] + 1).min(row[j] + 1);
            if i > 0 && j > 0 && a[i - 1] == *y && *x == b[j - 1] {
                least = least.min(before[j - 1] + 1);
            }
            row.push(least);
        }
        before = std::mem::replace(&mut above, row);
    }
    above[b.len()]
}

/// Popular packages and classes, whose names people misspell.
pub(super) const KNOWN: &str = "algorithm algorithm2e algorithmic algpseudocode amsfonts amsmath \
     amssymb amsthm appendix article babel beamer biblatex bm booktabs book calc cancel caption \
     cleveref color colortbl csquotes enumerate enumitem epsfig etoolbox eurosym fancyhdr \
     fancyvrb float fontenc fontspec footmisc geometry glossaries graphics graphicx hyperref \
     ifthen inputenc lastpage letter lipsum listings lmodern longtable lscape makecell makeidx \
     mathptmx mathrsfs mathtools memoir microtype minted multicol multirow natbib nicefrac \
     ntheorem parskip pdflscape pdfpages pgfplots physics placeins polyglossia report \
     revtex4-2 rotating scrartcl scrbook scrreprt setspace siunitx soul standalone stmaryrd \
     subcaption subfig tabularx tabularray tcolorbox textcomp tikz tikz-cd times titlesec \
     tocloft todonotes ulem unicode-math url verbatim wrapfig xcolor xspace";
