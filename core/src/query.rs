//! Search syntax and the parallel search engine.
//!
//! Syntax (familiar to anyone who has used a desktop file search tool):
//!   foo bar        AND
//!   foo | bar      OR (binds tighter than AND)
//!   !foo           NOT
//!   < ... >        grouping
//!   "a b"          literal phrase (spaces, | ! < > kept)
//!   *.wav  k?ck    wildcards match the whole name
//!   dir\name       a term with a path separator matches the full path
//!   ext:wav;flac   extension list
//!   size:>1mb      size compare: > >= < <= = and ranges 1mb..5mb, or
//!                  empty|tiny|small|medium|large|huge|gigantic
//!   path: case: nocase: nopath: regex:   per-term modifiers
//!   pl:Impacts;Vox a playlist's files (`pl:` alone: every playlist)
//!   F:\a b\c.wav   a whole query starting with a drive (or \\server) is one
//!                  literal path, so a pasted path finds its file
//!   "F:\a" "F:\b"  a query of quoted paths only: each of them (what Ctrl+C
//!                  copies from several rows)

use crate::index::{AUDIO_EXTS, Index};
use crate::playlist::Playlists;
use memchr::memmem;
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    pub match_case: bool,
    pub match_path: bool,
    pub regex: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    Name,
    Path,
    Size,
    Modified,
    /// The playlist's own order (a `pl:` search); otherwise Name.
    Playlist,
}

enum Node {
    And(Vec<Node>),
    Or(Vec<Node>),
    Not(Box<Node>),
    Term(Term),
}

enum Term {
    /// `*`: every file. Folded away while parsing, never evaluated per file
    /// unless nothing else is left to do.
    All,
    /// `dirs`: a path term's slot in `Tables::dirs`, set by `Query::parse`.
    Text { finder: Box<memmem::Finder<'static>>, case: bool, path: bool, dirs: usize },
    /// `lit`: the pattern's longest run without a wildcard, when matching
    /// lower-cased text. A match has to contain it, so the prefilter can
    /// look for it.
    Glob { pat: Vec<u8>, lit: Option<Box<memmem::Finder<'static>>>, case: bool, path: bool },
    Regex { re: regex::Regex, path: bool },
    /// Bit set of extension ids.
    Ext([u64; 4]),
    Size(u64, u64), // inclusive range
    /// `pl:` term: its slot in `Query::pls`.
    Pl(usize),
}

// --------------------------------------------------------------- lexer

#[derive(Debug, PartialEq)]
enum Tok {
    Open,
    Close,
    Or,
    Not,
    Word(String),
}

const fn curly(c: char) -> bool {
    matches!(c, '\u{201c}' | '\u{201d}' | '\u{201e}')
}

const fn apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2018}' | '\u{2019}')
}

/// Where a pair of curly quotes that opens at `c[at]` ends, if it is one. An
/// iPhone's keyboard makes the quotes one types curly, and `“kick 01”` found
/// nothing. They are quotes where a pair (the second may still be to come)
/// stands round whole words, as in `“kick 01”` or `pl:“Ivory Keys”;Vox`:
/// `ends` says what may follow it. Anywhere else, and between straight
/// quotes, they are characters: `Take “Live”.wav` is a file's name.
fn curly_end(c: &[char], at: usize, ends: impl Fn(char) -> bool) -> Option<usize> {
    let end = c[at + 1..].iter().position(|&x| curly(x) || x == '"').map_or(c.len(), |n| at + 1 + n);
    c.get(end + 1).is_none_or(|&x| ends(x)).then_some(end)
}

fn lex(q: &str) -> Vec<Tok> {
    let c: Vec<char> = q.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut depth = 0i32;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '|' => {
                out.push(Tok::Or);
                i += 1;
                continue;
            }
            '!' => {
                out.push(Tok::Not);
                i += 1;
                continue;
            }
            '<' => {
                out.push(Tok::Open);
                depth += 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        let mut w = String::new();
        let mut quoted = false;
        let mut in_q = false;
        while i < c.len() {
            let ch = c[i];
            if ch == '"' {
                in_q = !in_q;
                quoted = true;
                i += 1;
                continue;
            }
            let names = is_pl(&w);
            let ends = |x: char| x.is_whitespace() || x == '|' || x == '>' && depth > 0 || x == ';' && names;
            // The app's own straight quote, closed on such a keyboard.
            if in_q && curly(ch) && !c[i..].contains(&'"') && c.get(i + 1).is_none_or(|&x| ends(x)) {
                in_q = false;
                i += 1;
                continue;
            }
            if !in_q {
                if ch.is_whitespace() || ch == '|' {
                    break;
                }
                if curly(ch)
                    && (w.is_empty() || w.ends_with(':') || names && w.ends_with(';'))
                    && let Some(end) = curly_end(&c, i, ends)
                {
                    w.extend(&c[i + 1..end]);
                    quoted = true;
                    i = end + 1;
                    continue;
                }
                if ch == '>' && depth > 0 {
                    let next = c.get(i + 1);
                    if next.is_none_or(|n| n.is_whitespace() || matches!(n, '|' | '>' | '<' | '!' | '"') || curly(*n)) {
                        break;
                    }
                }
            }
            w.push(ch);
            i += 1;
        }
        if !w.is_empty() || quoted {
            out.push(Tok::Word(w));
        }
        while i < c.len() && c[i] == '>' && depth > 0 {
            out.push(Tok::Close);
            depth -= 1;
            i += 1;
        }
    }
    out
}

// -------------------------------------------------------------- parser

/// Longest query parsed, in bytes (a pasted path is exempt).
const MAX_QUERY: usize = 8 * 1024;

/// Deepest `< >` nesting accepted. Parsing, evaluation and dropping a
/// query all recurse per level, on the search thread's 2 MiB stack.
const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    opts: &'a Options,
    err: Option<String>,
    depth: usize,
    pls: Vec<Vec<String>>,
}

/// `items` ANDed. A term every file matches adds nothing.
fn all_of(mut items: Vec<Node>) -> Option<Node> {
    let any = !items.is_empty();
    items.retain(|n| !matches!(n, Node::Term(Term::All)));
    match items.len() {
        0 => any.then_some(Node::Term(Term::All)),
        1 => items.pop(),
        _ => Some(Node::And(items)),
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn and(&mut self) -> Option<Node> {
        let mut items = Vec::new();
        while let Some(t) = self.peek() {
            match t {
                Tok::Close => break,
                Tok::Or => {
                    self.pos += 1; // stray '|'
                }
                _ => {
                    if let Some(n) = self.or() {
                        items.push(n);
                    }
                }
            }
        }
        all_of(items)
    }

    fn or(&mut self) -> Option<Node> {
        let mut items: Vec<Node> = self.unary().into_iter().collect();
        while self.peek() == Some(&Tok::Or) {
            self.pos += 1;
            if let Some(n) = self.unary() {
                items.push(n);
            }
        }
        match items.len() {
            0 => None,
            1 => items.pop(),
            // `door|*`: every file (`door|`, still typing, is just `door`).
            _ if items.iter().any(|n| matches!(n, Node::Term(Term::All))) => Some(Node::Term(Term::All)),
            _ => Some(Node::Or(items)),
        }
    }

    fn unary(&mut self) -> Option<Node> {
        let t = self.toks.get(self.pos)?;
        match t {
            Tok::Not => {
                // A run of `!` folds to one NOT or none, without recursing.
                let mut neg = false;
                while self.peek() == Some(&Tok::Not) {
                    neg = !neg;
                    self.pos += 1;
                }
                let word = matches!(self.peek(), Some(Tok::Word(_)));
                let n = self.unary();
                match (neg, n) {
                    (false, n) => n,
                    // `!*`, `!<*>`: nothing.
                    (true, Some(Node::Term(Term::All))) => Some(Node::Or(Vec::new())),
                    (true, Some(n)) => Some(Node::Not(Box::new(n))),
                    // `!""` too matches nothing. A lone `!` (still typing) is ignored.
                    (true, None) if word && self.err.is_none() => Some(Node::Or(Vec::new())),
                    (true, None) => None,
                }
            }
            Tok::Open => {
                self.pos += 1;
                if self.depth >= MAX_DEPTH {
                    self.err.get_or_insert_with(|| format!("Too many nested < > (most is {MAX_DEPTH})"));
                    self.pos = self.toks.len();
                    return None;
                }
                self.depth += 1;
                let n = self.and();
                self.depth -= 1;
                if self.peek() == Some(&Tok::Close) {
                    self.pos += 1;
                }
                n
            }
            Tok::Word(w) => {
                let w = w.clone();
                self.pos += 1;
                match word(&w, self.opts, &mut self.pls) {
                    Ok(n) => n,
                    Err(e) => {
                        // Nothing after it counts: 7 KB of regexes too big
                        // to compile took 22 s to be refused one by one.
                        self.err.get_or_insert(e);
                        self.pos = self.toks.len();
                        None
                    }
                }
            }
            Tok::Or | Tok::Close => None,
        }
    }
}

/// A size in bytes; may be fractional (1.1kb is 1126.4 bytes).
fn parse_size(s: &str) -> Option<f64> {
    let s = s.trim().to_ascii_lowercase();
    let (num, mul) = if let Some(n) = s.strip_suffix("kb").or_else(|| s.strip_suffix('k')) {
        (n, 1u64 << 10)
    } else if let Some(n) = s.strip_suffix("mb").or_else(|| s.strip_suffix('m')) {
        (n, 1 << 20)
    } else if let Some(n) = s.strip_suffix("gb").or_else(|| s.strip_suffix('g')) {
        (n, 1 << 30)
    } else if let Some(n) = s.strip_suffix('b') {
        (n, 1)
    } else {
        (s.as_str(), 1)
    };
    let v: f64 = num.trim().parse().ok()?;
    let bytes = v * mul as f64;
    (bytes.is_finite() && bytes >= 0.0).then_some(bytes)
}

fn size_term(v: &str) -> Result<Term, String> {
    const K: u64 = 1024;
    let named = match v.to_ascii_lowercase().as_str() {
        "empty" => Some((0, 0)),
        "tiny" => Some((0, 10 * K)),
        "small" => Some((10 * K + 1, 100 * K)),
        "medium" => Some((100 * K + 1, K * K)),
        "large" => Some((K * K + 1, 16 * K * K)),
        "huge" => Some((16 * K * K + 1, 128 * K * K)),
        "gigantic" => Some((128 * K * K + 1, u64::MAX)),
        _ => None,
    };
    if let Some((a, b)) = named {
        return Ok(Term::Size(a, b));
    }
    let bad = || format!("Invalid size: {v}");
    // Whole bytes at or above / at or below a possibly fractional size.
    let ceil = |x: f64| if x >= u64::MAX as f64 { u64::MAX } else { x.ceil() as u64 };
    let floor = |x: f64| if x >= u64::MAX as f64 { u64::MAX } else { x.floor() as u64 };
    if let Some((a, b)) = v.split_once("..") {
        let (a, b) = (parse_size(a).ok_or_else(bad)?, parse_size(b).ok_or_else(bad)?);
        return Ok(Term::Size(ceil(a), floor(b)));
    }
    let (op, rest) = ["<=", ">=", "<", ">", "="]
        .iter()
        .find_map(|op| v.strip_prefix(op).map(|r| (*op, r)))
        .unwrap_or(("=", v));
    let n = parse_size(rest).ok_or_else(bad)?;
    // An empty range is (1, 0): nothing is >= 1 and <= 0.
    Ok(match op {
        "<=" => Term::Size(0, floor(n)),
        ">=" => Term::Size(ceil(n), u64::MAX),
        "<" if ceil(n) == 0 => Term::Size(1, 0),
        "<" => Term::Size(0, ceil(n) - 1),
        ">" => Term::Size(floor(n).saturating_add(1), u64::MAX),
        _ => Term::Size(ceil(n), floor(n)),
    })
}

fn text_term(text: &str, case: bool, path: bool, regex: bool) -> Result<Option<Term>, String> {
    if regex {
        let re = regex::RegexBuilder::new(text)
            .case_insensitive(!case)
            .size_limit(1 << 22)
            .build()
            .map_err(|e| e.to_string().lines().last().unwrap_or("Invalid regex").to_string())?;
        return Ok(Some(Term::Regex { re, path }));
    }
    if text.is_empty() {
        return Ok(None);
    }
    let path = path || text.contains('/') || text.contains('\\');
    let mut t = if case { text.to_string() } else { crate::index::lower(text) };
    if path {
        t = t.replace('\\', "/");
    }
    if t.contains('*') || t.contains('?') {
        if t.bytes().all(|b| b == b'*') {
            return Ok(Some(Term::All));
        }
        let lit = t.split(['*', '?']).max_by_key(|l| l.len()).filter(|l| !case && !l.is_empty() && !l.contains('\0'));
        let lit = lit.map(|l| Box::new(memmem::Finder::new(l.as_bytes()).into_owned()));
        return Ok(Some(Term::Glob { pat: t.into_bytes(), lit, case, path }));
    }
    let finder = Box::new(memmem::Finder::new(t.as_bytes()).into_owned());
    Ok(Some(Term::Text { finder, case, path, dirs: 0 }))
}

fn term(word: &str, opts: &Options, pls: &mut Vec<Vec<String>>) -> Result<Option<Term>, String> {
    let (mut case, mut path, mut regex) = (opts.match_case, opts.match_path, false);
    let mut w = word;
    while let Some((m, rest)) = w.split_once(':') {
        match m.to_ascii_lowercase().as_str() {
            "case" => case = true,
            "nocase" => case = false,
            "path" => path = true,
            "nopath" => path = false,
            "regex" => regex = true,
            "ext" => {
                let mut set = [0u64; 4];
                for e in rest.split([';', ',']) {
                    let e = e.trim().trim_start_matches('.');
                    if let Some(i) = AUDIO_EXTS.iter().position(|x| x.eq_ignore_ascii_case(e)) {
                        set[i / 64] |= 1 << (i % 64);
                    }
                }
                return Ok(Some(Term::Ext(set)));
            }
            "size" => return size_term(rest).map(Some),
            "pl" => {
                pls.push(rest.split(';').map(str::trim).filter(|n| !n.is_empty()).map(String::from).collect());
                return Ok(Some(Term::Pl(pls.len() - 1)));
            }
            _ => break,
        }
        w = rest;
    }
    text_term(w, case, path, regex)
}

/// A word's term. With an apostrophe in it, one for each way of writing
/// that: a file is called `don't`, and an iPhone's keyboard types `don’t`
/// (and the other way round). As typed, all alike, or as such a keyboard
/// makes them, `‘n’`.
fn word(w: &str, opts: &Options, pls: &mut Vec<Vec<String>>) -> Result<Option<Node>, String> {
    let t = term(w, opts, pls)?;
    let (text, name) = match &t {
        Some(Term::Text { finder, case, path, .. }) if w.contains(apostrophe) => (finder.needle(), !case && !path),
        Some(Term::Glob { pat, case, path, .. }) if w.contains(apostrophe) => (&pat[..], !case && !path),
        _ => return Ok(t.map(Node::Term)),
    };
    // What every way has in it, for the one quick look at all the names
    // (`prefilter`; one letter finds too many). A wildcard, which isn't
    // highlighted.
    let text = String::from_utf8_lossy(text);
    let same = text.split(|c| apostrophe(c) || matches!(c, '*' | '?')).max_by_key(|s| s.len()).filter(|s| name && s.len() > 1);
    let same = same.map_or(Ok(None), |s| text_term(&format!("*{s}*"), false, false, false))?;

    let mut after = false;
    let typed = w.chars().map(|c| {
        let mark = if after { '\u{2019}' } else { '\u{2018}' };
        after = c.is_alphanumeric();
        if apostrophe(c) { mark } else { c }
    });
    let mut ways = vec![w.to_string(), typed.collect()];
    ways.extend(["'", "\u{2019}", "\u{2018}"].map(|mark| w.replace(apostrophe, mark)));
    ways.sort();
    ways.dedup();
    let mut each = Vec::new();
    for way in ways {
        each.extend(term(&way, opts, pls)?.map(Node::Term));
    }
    Ok(Some(match same {
        Some(same) => Node::And(vec![Node::Term(same), Node::Or(each)]),
        None => Node::Or(each),
    }))
}

/// A compiled query.
pub struct Query {
    root: Option<Node>,
    pub highlights: Vec<String>,
    /// Playlist names of each `pl:` term (empty: every playlist).
    pls: Vec<Vec<String>>,
    /// The whole query is these paths (see `quoted_paths`), and whether
    /// their case counts. `root` is then None.
    paths: Option<(Vec<String>, bool)>,
}

fn is_pl(word: &str) -> bool {
    word.get(..3).is_some_and(|h| h.eq_ignore_ascii_case("pl:"))
}

/// Does the query name a playlist (`pl:` at the start of a word)? Cheap,
/// for the UI: a `pl:` search shows playlist order.
pub fn mentions_playlist(q: &str) -> bool {
    q.split(|c: char| c.is_whitespace() || matches!(c, '<' | '!' | '|' | '"') || curly(c)).any(is_pl)
}

/// A `pl:` word at the start of the query, without its quotes
/// (`pl:"Ivory Keys"`), and the rest after it.
fn leading_pl(q: &str) -> Option<(String, &str)> {
    let q = q.trim_start();
    let mut quoted = false;
    let end = q.find(|c: char| {
        quoted ^= c == '"';
        !quoted && c.is_whitespace()
    });
    let (w, rest) = q.split_at(end.unwrap_or(q.len()));
    is_pl(w).then(|| (w.replace('"', ""), rest.trim_start()))
}

/// The query as one literal Windows path (`F:\x y\z.wav`, `\\server\x`,
/// optionally in quotes, as Explorer's "Copy as path" gives it), if it is
/// one. Paths have spaces and `!`, which would otherwise split the query
/// into name-only words that never match.
fn pasted_path(q: &str) -> Option<&str> {
    let q = q.trim();
    let q = q.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(q);
    let b = q.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let unc = q.starts_with(r"\\") && q.len() > 2;
    // '"' can't appear in a Windows path: anything quoted inside is syntax.
    ((drive || unc) && !q.contains('"')).then_some(q)
}

/// A quoted Windows path at the start of the query (what a bookmark key
/// types: `"F:\sfx\Foley\" `) and the rest of the query after it.
fn leading_path(q: &str) -> Option<(&str, &str)> {
    let (inner, rest) = q.trim_start().strip_prefix('"')?.split_once('"')?;
    let p = pasted_path(inner)?;
    Some((p, rest.trim_start()))
}

/// A query of two or more quoted Windows paths and nothing else (Ctrl+C on
/// several rows): any of them. No name can hold a `"`, so this can't be a
/// regex anyone meant either.
fn quoted_paths(q: &str) -> Option<Vec<String>> {
    let mut rest = q.trim();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (inner, after) = rest.strip_prefix('"')?.split_once('"')?;
        if !after.is_empty() && !after.starts_with(char::is_whitespace) {
            return None;
        }
        out.push(pasted_path(inner)?.to_string());
        rest = after.trim_start();
    }
    (out.len() > 1).then_some(out)
}

/// The files or folders a query names by their whole path: a pasted path, a
/// bookmark with or without words after it, several quoted paths. What
/// `Indexer::look_at` wants to know.
pub fn named_paths(q: &str, opts: &Options) -> Vec<std::path::PathBuf> {
    if !opts.regex
        && let Some(p) = pasted_path(q)
    {
        return vec![p.into()];
    }
    if q.len() > MAX_QUERY {
        return Vec::new();
    }
    match quoted_paths(q) {
        Some(all) => all.into_iter().map(Into::into).collect(),
        None => leading_path(q).map(|(p, _)| p.into()).into_iter().collect(),
    }
}

/// Where the gaps between the paths of a several-quoted-paths query start:
/// the byte offset of the first white-space character after each path but
/// the last. Empty for any other query. The search box draws a divider
/// there.
pub fn path_gaps(q: &str) -> Vec<usize> {
    let mut out = Vec::new();
    // Too long to be searched: nothing to mark either. The search box asks
    // every frame, and 100,000 pasted paths cost 36 ms each time.
    if q.len() > MAX_QUERY || quoted_paths(q).is_none() {
        return out;
    }
    // `rest` and `after` are tails of the query without its trailing space.
    let end = q.trim_end().len();
    let mut rest = q.trim();
    while let Some((_, after)) = rest.strip_prefix('"').and_then(|r| r.split_once('"')) {
        rest = after.trim_start();
        if !rest.is_empty() {
            out.push(end - after.len());
        }
    }
    out
}

/// Entries that are one of `paths`, or inside one that's a folder, in id
/// order. Each path is looked up, not matched against every file, so 80
/// paths cost no more than one.
fn find_paths(ix: &Index, paths: &[String], case: bool) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut dirs = vec![false; ix.dirs.len()];
    let mut any_dir = false;
    for p in paths {
        let path = std::path::Path::new(p);
        let hit = if case { ix.find_exact(path) } else { ix.find(path) };
        if let Some(i) = hit {
            ids.push(i as u32);
            continue;
        }
        let exact = format!("{}/", p.replace('\\', "/").trim_end_matches('/'));
        let key = crate::index::lower(&exact);
        // The folder itself, then its subfolders: a run in sorted order.
        let sorted = ix.sorted_dirs();
        let at = |k: &str| sorted.partition_point(|&d| *ix.dirs_lower[d as usize] < *k);
        let own = &key[..key.len() - 1];
        let own = sorted[at(own)..].iter().take_while(|&&d| *ix.dirs_lower[d as usize] == *own);
        let under = sorted[at(&key)..].iter().take_while(|&&d| ix.dirs_lower[d as usize].starts_with(&*key));
        for &d in own.chain(under) {
            if !case || format!("{}/", ix.dirs[d as usize].replace('\\', "/")).starts_with(&exact) {
                dirs[d as usize] = true;
                any_dir = true;
            }
        }
    }
    if any_dir {
        ids.par_extend((0..ix.len() as u32).into_par_iter().filter(|&i| dirs[ix.dir[i as usize] as usize]));
    }
    ids.par_sort_unstable();
    ids.dedup();
    ids
}

impl Query {
    pub fn parse(q: &str, opts: &Options) -> Result<Query, String> {
        let mut q = Self::parse_terms(q, opts)?;
        if let Some(root) = &mut q.root {
            number_path_terms(root, &mut 0);
        }
        Ok(q)
    }

    fn parse_terms(q: &str, opts: &Options) -> Result<Query, String> {
        if !opts.regex
            && let Some(p) = pasted_path(q)
        {
            let t = text_term(p, opts.match_case, true, false)?;
            return Ok(Query { root: t.map(Node::Term), highlights: vec![], pls: vec![], paths: None });
        }
        // Every term is checked against every file, so a pasted page of text
        // would hold the search thread for seconds.
        if q.len() > MAX_QUERY {
            return Err(format!("Search is too long (most is {} KB)", MAX_QUERY / 1024));
        }
        if let Some(paths) = quoted_paths(q) {
            return Ok(Query { root: None, highlights: vec![], pls: vec![], paths: Some((paths, opts.match_case)) });
        }
        if opts.regex {
            // A quoted path in front (a bookmark), or a `pl:` word, stays a
            // literal filter; only the rest is the regex.
            let mut pls = Vec::new();
            let (folder, rest) = match (leading_path(q), leading_pl(q)) {
                (Some((p, rest)), _) => (text_term(p, opts.match_case, true, false)?, rest),
                (None, Some((w, rest))) => (term(&w, opts, &mut pls)?, rest),
                (None, None) => (None, q),
            };
            let re = text_term(rest, opts.match_case, opts.match_path, !rest.is_empty())?;
            let root = match (folder, re) {
                (Some(f), Some(r)) => Some(Node::And(vec![Node::Term(f), Node::Term(r)])),
                (f, r) => f.or(r).map(Node::Term),
            };
            return Ok(Query { root, highlights: vec![], pls, paths: None });
        }
        let mut p = Parser { toks: lex(q), pos: 0, opts, err: None, depth: 0, pls: Vec::new() };
        let mut items = Vec::new();
        while p.pos < p.toks.len() {
            if let Some(n) = p.and() {
                items.push(n);
            }
            if p.peek() == Some(&Tok::Close) {
                p.pos += 1; // unbalanced '>'
            }
        }
        if let Some(e) = p.err {
            return Err(e);
        }
        // None: every file, which `search_in` has quicker ways for.
        let root = all_of(items).filter(|n| !matches!(n, Node::Term(Term::All)));
        let mut highlights = Vec::new();
        if let Some(r) = &root {
            collect_highlights(r, &mut highlights);
        }
        Ok(Query { root, highlights, pls: p.pls, paths: None })
    }

    /// Does the query have a `pl:` term?
    pub fn has_playlist(&self) -> bool {
        !self.pls.is_empty()
    }

    /// The `pl:` term every result must pass: the root itself, or one of
    /// its ANDed parts. Its playlist order is the results' order.
    fn top_pl(&self) -> Option<usize> {
        match self.root.as_ref()? {
            Node::Term(Term::Pl(s)) => Some(*s),
            Node::And(v) => v.iter().find_map(|n| if let Node::Term(Term::Pl(s)) = n { Some(*s) } else { None }),
            _ => None,
        }
    }
}

fn collect_highlights(n: &Node, out: &mut Vec<String>) {
    match n {
        Node::And(v) | Node::Or(v) => v.iter().for_each(|n| collect_highlights(n, out)),
        Node::Not(_) => {}
        Node::Term(Term::Text { finder, path: false, .. }) => {
            if let Ok(s) = std::str::from_utf8(finder.needle()) {
                out.push(crate::index::lower(s));
            }
        }
        Node::Term(_) => {}
    }
}

// ----------------------------------------------------------- evaluation

fn number_path_terms(n: &mut Node, next: &mut usize) {
    match n {
        Node::And(v) | Node::Or(v) => v.iter_mut().for_each(|n| number_path_terms(n, next)),
        Node::Not(n) => number_path_terms(n, next),
        Node::Term(Term::Text { path: true, dirs, .. }) => {
            *dirs = *next;
            *next += 1;
        }
        Node::Term(_) => {}
    }
}

/// What a file's folder says about whether its path contains a text. Asked
/// once a folder, not once a file: there are some fifty files to a folder.
#[derive(Clone, Copy, PartialEq)]
enum FolderHit {
    /// The folder's own path contains it: so do all its files'.
    Yes,
    /// It starts in the folder's path: the name has to go on with what
    /// follows the text's last '/'.
    Start,
    /// It could only be in the name, and can't be if it has a '/' in it.
    No,
}

/// Path terms that get a table of folders (a byte a folder each). A pasted
/// page of text with Match Path on has over a thousand terms: those past this
/// many are looked for in each file's whole path.
const MAX_FOLDER_TABLES: usize = 32;

/// For each path term (by its slot), each folder's `FolderHit`. None for the
/// slots from `MAX_FOLDER_TABLES` up.
fn folder_hits(n: &Node, ix: &Index, out: &mut Vec<Vec<FolderHit>>) {
    match n {
        Node::And(v) | Node::Or(v) => v.iter().for_each(|n| folder_hits(n, ix, out)),
        Node::Not(n) => folder_hits(n, ix, out),
        Node::Term(Term::Text { finder, case, path: true, dirs }) if *dirs < MAX_FOLDER_TABLES => {
            // Up to and with the last '/'. No name has one, so a match that
            // runs on into the name has its last one where the folder ends.
            let text = finder.needle();
            let head = memchr::memrchr(b'/', text).map(|i| &text[..=i]);
            let hit = |buf: &mut Vec<u8>, d: usize| {
                buf.clear();
                push_dir(buf, ix, d, *case);
                match head {
                    _ if finder.find(buf).is_some() => FolderHit::Yes,
                    Some(h) if buf.ends_with(h) => FolderHit::Start,
                    _ => FolderHit::No,
                }
            };
            out.push((0..ix.dirs.len()).into_par_iter().with_min_len(1024).map_init(Vec::new, hit).collect());
        }
        Node::Term(_) => {}
    }
}

/// A folder's path as path terms see it: '/' between its parts and at its end.
fn push_dir(buf: &mut Vec<u8>, ix: &Index, d: usize, case: bool) {
    if case {
        buf.extend(ix.dirs[d].bytes().map(|b| if b == b'\\' { b'/' } else { b }));
    } else {
        buf.extend_from_slice(ix.dirs_lower[d].as_bytes());
    }
    if buf.last() != Some(&b'/') {
        buf.push(b'/');
    }
}

/// What a query's terms need looked up before files are checked.
#[derive(Clone, Copy)]
struct Tables<'a> {
    /// Each `pl:` term's files, as a bit set.
    sets: &'a [Vec<u64>],
    /// `folder_hits`.
    dirs: &'a [Vec<FolderHit>],
}

#[derive(Default)]
struct Bufs {
    lower_for: usize,
    lower: Vec<u8>,
    case_for: usize,
    case: Vec<u8>,
}

impl Bufs {
    fn new() -> Self {
        Self { lower_for: usize::MAX, case_for: usize::MAX, ..Default::default() }
    }

    fn path<'a>(&'a mut self, ix: &Index, i: usize, case: bool) -> &'a [u8] {
        let (buf, slot) =
            if case { (&mut self.case, &mut self.case_for) } else { (&mut self.lower, &mut self.lower_for) };
        if *slot != i {
            *slot = i;
            buf.clear();
            push_dir(buf, ix, ix.dir[i] as usize, case);
            if case {
                buf.extend_from_slice(ix.name(i).as_bytes());
            } else {
                buf.extend_from_slice(ix.name_lower(i));
            }
        }
        buf
    }
}

/// Length of the UTF-8 sequence starting with byte `b`.
fn char_len(b: u8) -> usize {
    match b {
        0xF0.. => 4,
        0xE0.. => 3,
        0xC0.. => 2,
        _ => 1,
    }
}

/// Wildcard match over UTF-8 bytes; `?` is one character, `*` any run.
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (usize::MAX, 0);
    while si < s.len() {
        if pi < p.len() && p[pi] == b'?' {
            pi += 1;
            si = (si + char_len(s[si])).min(s.len());
        } else if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = pi;
            mark = si;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark = (mark + char_len(s[mark])).min(s.len());
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn eval(n: &Node, ix: &Index, i: usize, b: &mut Bufs, t: Tables) -> bool {
    match n {
        Node::And(v) => v.iter().all(|n| eval(n, ix, i, b, t)),
        Node::Or(v) => v.iter().any(|n| eval(n, ix, i, b, t)),
        Node::Not(n) => !eval(n, ix, i, b, t),
        Node::Term(term) => match term {
            Term::All => true,
            Term::Text { finder, case, path, dirs } => {
                let name = || if *case { ix.name(i).as_bytes() } else { ix.name_lower(i) };
                if !*path {
                    return finder.find(name()).is_some();
                }
                let Some(folders) = t.dirs.get(*dirs) else {
                    return finder.find(b.path(ix, i, *case)).is_some();
                };
                let slash = || memchr::memrchr(b'/', finder.needle());
                match folders[ix.dir[i] as usize] {
                    FolderHit::Yes => true,
                    FolderHit::Start => slash().is_some_and(|s| name().starts_with(&finder.needle()[s + 1..])),
                    FolderHit::No => slash().is_none() && finder.find(name()).is_some(),
                }
            }
            Term::Glob { pat, case, path, .. } => {
                let hay = if *path {
                    b.path(ix, i, *case)
                } else if *case {
                    ix.name(i).as_bytes()
                } else {
                    ix.name_lower(i)
                };
                glob(pat, hay)
            }
            Term::Regex { re, path } => {
                if *path {
                    // The same '/'-separated path every other path term sees.
                    std::str::from_utf8(b.path(ix, i, true)).is_ok_and(|p| re.is_match(p))
                } else {
                    re.is_match(ix.name(i))
                }
            }
            Term::Ext(set) => {
                let e = ix.ext[i] as usize;
                set[e / 64] >> (e % 64) & 1 == 1
            }
            Term::Size(a, z) => (*a..=*z).contains(&ix.size[i]),
            Term::Pl(s) => t.sets[*s][i / 64] >> (i % 64) & 1 == 1,
        },
    }
}

/// Pick a required, case-insensitive name substring to pre-filter with a
/// single SIMD pass over the packed name buffer: a word, or a wildcard
/// term's longest literal (`*_0123.wav` looks for `_0123.wav`; 7.1 ms of
/// matching every name became 0.6 ms over 2.3M files).
fn prefilter(n: &Node) -> Option<&memmem::Finder<'static>> {
    match n {
        Node::Term(Term::Text { finder, case: false, path: false, .. }) => Some(finder),
        Node::Term(Term::Glob { lit: Some(lit), case: false, path: false, .. }) => Some(lit),
        Node::And(v) => v.iter().filter_map(prefilter).max_by_key(|f| f.needle().len()),
        _ => None,
    }
}

const CHUNK: usize = 1 << 14;

/// From this share of the index up (in percent), results are put in place by
/// rank (`scatter`); fewer are sorted. They break even at 50 to 60 %
/// (`bench_scatter`).
const SCATTER_FROM: usize = 60;

#[cfg(any(test, feature = "test-support"))]
pub fn search(ix: &Index, q: &Query, sort: SortKey, ascending: bool) -> Vec<u32> {
    search_in(ix, q, sort, ascending, &Playlists::default()).ids
}

/// What a search found.
#[derive(Default)]
pub struct Found {
    pub ids: Vec<u32>,
    /// Files the query's playlists name that aren't in the index (deleted,
    /// or on a drive that isn't there).
    pub missing: usize,
    /// The playlists every result comes from (the query's top-level `pl:`
    /// term), as named in `Playlists`.
    pub lists: Vec<String>,
    /// With `lists`: the place of each of `ids` in its playlist, from 1 (the
    /// first of `lists` that holds it). Files that are missing count.
    pub places: Vec<u32>,
}

/// One `pl:` term resolved against the index: its files in playlist order
/// (each once) with their places in it, as a bit set too, and the playlists
/// it named.
struct Resolved {
    order: Vec<(u32, u32)>,
    set: Vec<u64>,
    lists: Vec<String>,
}

/// The playlist called `name` but for how its apostrophes are written.
fn any_apostrophe(pls: &Playlists, name: &str) -> Option<usize> {
    let plain = |name: &str| crate::playlist::name_key(name).replace(apostrophe, "'");
    let name = name.contains(apostrophe).then(|| plain(name))?;
    pls.lists.iter().position(|l| plain(&l.name) == name)
}

fn resolve(ix: &Index, pls: &Playlists, names: &[String], missing: &mut usize, counted: &mut Vec<usize>) -> Resolved {
    let mut r = Resolved { order: Vec::new(), set: vec![0; ix.len().div_ceil(64)], lists: Vec::new() };
    let picked: Vec<usize> =
        if names.is_empty() { (0..pls.lists.len()).collect() } else { names.iter().filter_map(|n| pls.position(n).or_else(|| any_apostrophe(pls, n))).collect() };
    for li in picked {
        let l = &pls.lists[li];
        if r.lists.contains(&l.name) {
            continue;
        }
        r.lists.push(l.name.clone());
        // A playlist named twice in one query counts its missing files once.
        let count = !counted.contains(&li);
        counted.push(li);
        // Looking each file up is a binary search plus lower-casing: in
        // parallel, a 10k-file playlist resolves in ~1 ms.
        let found: Vec<Option<usize>> = l.paths.par_iter().with_min_len(256).map(|p| ix.find(p)).collect();
        for (at, f) in found.into_iter().enumerate() {
            match f {
                Some(i) => {
                    if r.set[i / 64] >> (i % 64) & 1 == 0 {
                        r.set[i / 64] |= 1 << (i % 64);
                        r.order.push((i as u32, at as u32 + 1));
                    }
                }
                None if count => *missing += 1,
                None => {}
            }
        }
    }
    r
}

/// `search` with playlists: `pl:` terms resolve against `pls`. Files
/// outside the indexed folders (a playlist's) show only in `pl:` searches.
pub fn search_in(ix: &Index, q: &Query, sort: SortKey, ascending: bool, pls: &Playlists) -> Found {
    let mut places = Vec::new();
    let mut found = find_in(ix, q, sort, ascending, pls, &mut places);
    if sort != SortKey::Playlist && !places.is_empty() {
        places.sort_unstable();
        let place = |id: &u32| places.binary_search_by_key(id, |p| p.0).map_or(0, |i| places[i].1);
        found.places = found.ids.iter().map(place).collect();
    } else {
        found.places = places.into_iter().map(|p| p.1).collect();
    }
    found
}

/// `search_in`. `places`: of a playlist's files found, each with its place,
/// in playlist order.
fn find_in(ix: &Index, q: &Query, sort: SortKey, ascending: bool, pls: &Playlists, places: &mut Vec<(u32, u32)>) -> Found {
    let n = ix.len();
    let mut found = Found::default();
    let mut counted = Vec::new();
    let mut resolved: Vec<Resolved> =
        q.pls.iter().map(|names| resolve(ix, pls, names, &mut found.missing, &mut counted)).collect();
    let sets: Vec<Vec<u64>> = resolved.iter_mut().map(|r| std::mem::take(&mut r.set)).collect();
    let mut dirs = Vec::new();
    if let Some(root) = &q.root {
        folder_hits(root, ix, &mut dirs);
    }
    let tables = Tables { sets: &sets, dirs: &dirs };
    let top = q.top_pl();
    let rank = match sort {
        SortKey::Name | SortKey::Playlist => None,
        SortKey::Path => Some(&ix.rank_path),
        SortKey::Size => Some(&ix.rank_size),
        SortKey::Modified => Some(&ix.rank_mtime),
    };
    let pl_order = sort == SortKey::Playlist && top.is_some();
    // None: every file, with no list made of them yet.
    let hits: Option<Vec<u32>> = match (&q.root, top) {
        (Some(root), Some(t)) => {
            // Only the playlist's files can match: check just those, in
            // playlist order.
            found.lists = std::mem::take(&mut resolved[t].lists);
            let mut b = Bufs::new();
            *places = std::mem::take(&mut resolved[t].order);
            places.retain(|&(i, _)| eval(root, ix, i as usize, &mut b, tables));
            Some(places.iter().map(|p| p.0).collect())
        }
        (None, _) => match &q.paths {
            // Kept apart from "every file" below: it can't be all of them
            // unless the index is tiny.
            Some((paths, case)) => return ordered(ix, q, find_paths(ix, paths, *case), rank, ascending, found),
            None => None,
        },
        (Some(root), None) => Some({
            if let Some(f) = prefilter(root) {
                // Parallel scan of the packed lower-case name buffer.
                let chunks = n.div_ceil(CHUNK);
                let parts: Vec<Vec<u32>> = (0..chunks)
                    .into_par_iter()
                    .map(|c| {
                        let (s, e) = (c * CHUNK, ((c + 1) * CHUNK).min(n));
                        let base = ix.lower_off[s] as usize;
                        let hay = &ix.lower[base..ix.lower_off[e] as usize];
                        let mut out = Vec::new();
                        let mut cur = s;
                        let mut last = usize::MAX;
                        let mut b = Bufs::new();
                        for pos in f.find_iter(hay) {
                            let abs = (base + pos) as u32;
                            while ix.lower_off[cur + 1] <= abs {
                                cur += 1;
                            }
                            if cur == last {
                                continue;
                            }
                            last = cur;
                            if eval(root, ix, cur, &mut b, tables) {
                                out.push(cur as u32);
                            }
                        }
                        out
                    })
                    .collect();
                parts.concat()
            } else {
                let chunks = n.div_ceil(CHUNK);
                let parts: Vec<Vec<u32>> = (0..chunks)
                    .into_par_iter()
                    .map(|c| {
                        let mut b = Bufs::new();
                        (c * CHUNK..((c + 1) * CHUNK).min(n))
                            .filter(|&i| eval(root, ix, i, &mut b, tables))
                            .map(|i| i as u32)
                            .collect()
                    })
                    .collect();
                parts.concat()
            }
        }),
    };
    let mut ids = match hits {
        Some(v) if v.len() < n || pl_order => v,
        // Every file (each id comes up once, so n of them is all of them).
        // In Name order that is 0..n. In another order it is the rank
        // table read backwards, not a sort: 7 ms against 28 ms for 2.3M.
        _ => {
            let mut v: Vec<u32> = (0..n as u32).collect();
            if let Some(r) = rank {
                for (i, &k) in r.iter().enumerate() {
                    v[k as usize] = i as u32;
                }
            }
            if !q.has_playlist() && ix.has_outside() {
                v.retain(|&i| !ix.is_outside(i as usize));
            }
            if !ascending {
                v.reverse();
            }
            found.ids = v;
            return found;
        }
    };
    if pl_order {
        if !q.has_playlist() && ix.has_outside() {
            ids.retain(|&i| !ix.is_outside(i as usize));
        }
        found.ids = ids; // already in playlist order
        return found;
    }
    if top.is_some() {
        ids.par_sort_unstable(); // id order is Name order
    }
    ordered(ix, q, ids, rank, ascending, found)
}

/// `ids` in the order of their `rank`: each put at its rank and the gaps
/// closed, one pass over the index instead of a sort.
fn scatter(ids: &[u32], rank: &[u32]) -> Vec<u32> {
    let mut at = vec![u32::MAX; rank.len()];
    ids.iter().for_each(|&i| at[rank[i as usize] as usize] = i);
    at.retain(|&i| i != u32::MAX);
    at
}

/// `ids` (in id order, which is Name order) without the files outside the
/// indexed folders, in the order asked for.
fn ordered(ix: &Index, q: &Query, mut ids: Vec<u32>, rank: Option<&Vec<u32>>, ascending: bool, mut found: Found) -> Found {
    if !q.has_playlist() && ix.has_outside() {
        ids.retain(|&i| !ix.is_outside(i as usize));
    }
    if let Some(r) = rank {
        if ids.len() * 100 >= ix.len() * SCATTER_FROM {
            ids = scatter(&ids, r);
        } else {
            ids.par_sort_unstable_by_key(|&i| r[i as usize]);
        }
    }
    if !ascending {
        ids.reverse();
    }
    found.ids = ids;
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::RawEntry;

    fn ix() -> Index {
        let dirs = vec!["/lib/Foley".to_string(), "/lib/Ambience".to_string(), "/music".to_string()];
        let e = |dir, name: &str, size| RawEntry { dir, name: name.into(), size, mtime: 0 };
        Index::build(
            dirs,
            vec![
                e(0, "Door Slam 01.wav", 2_000_000),
                e(0, "Door Creak.flac", 50_000),
                e(1, "Forest Birds.wav", 30_000_000),
                e(1, "City Rain.mp3", 5_000),
                e(2, "Rain Song.mp3", 4_000_000),
                e(0, "Footsteps Gravel.aiff", 900_000),
            ],
        )
    }

    fn names(q: &str) -> Vec<String> {
        names_opts(q, Options::default())
    }

    fn names_opts(q: &str, o: Options) -> Vec<String> {
        let ix = ix();
        let q = Query::parse(q, &o).unwrap();
        search(&ix, &q, SortKey::Name, true).iter().map(|&i| ix.name(i as usize).to_string()).collect()
    }

    #[test]
    fn paths_a_query_names() {
        let named = |q: &str| named_paths(q, &Options::default()).iter().map(|p| p.display().to_string()).collect::<Vec<_>>();
        assert_eq!(named(r"F:\Music\Music to sort\Liam_Renders"), [r"F:\Music\Music to sort\Liam_Renders"]);
        assert_eq!(named(r#""F:\a b\" "#), [r"F:\a b\"]);
        assert_eq!(named(r#""F:\a b\" kick !loop"#), [r"F:\a b\"]);
        assert_eq!(named(r#""F:\a" "F:\b""#), [r"F:\a", r"F:\b"]);
        for q in ["", "kick", r"foley\door", r#"pl:"My List""#, r#""door slam""#] {
            assert!(named(q).is_empty(), "{q}");
        }
    }

    #[test]
    fn pasted_path_is_one_literal_term() {
        assert_eq!(pasted_path(r"F:\Big Fish\Vol. 1\(03).wav"), Some(r"F:\Big Fish\Vol. 1\(03).wav"));
        assert_eq!(pasted_path(r#"  "F:\a b\!!x.wav"  "#), Some(r"F:\a b\!!x.wav"));
        assert_eq!(pasted_path("c:/x y"), Some("c:/x y"));
        assert_eq!(pasted_path(r"\\nas\samples\kick 1.wav"), Some(r"\\nas\samples\kick 1.wav"));
        for q in ["door slam", r"foley\door", "ext:wav", "f:", r#""F:\a" kick"#, "size:>1mb"] {
            assert_eq!(pasted_path(q), None, "{q}");
        }
    }

    /// Ctrl+C a row, paste it into search: that file is found. A pasted path
    /// used to split at its spaces into name-only words that matched nothing.
    #[cfg(windows)]
    #[test]
    fn pasting_a_copied_path_finds_the_file() {
        let dirs = vec![r"F:\Samples\Big Fish Audio e-Lab\Vol. 1".to_string(), r"F:\Other".to_string()];
        let e = |dir, name: &str| RawEntry { dir, name: name.into(), size: 1, mtime: 0 };
        let ix = Index::build(dirs, vec![e(0, "(03).wav"), e(0, "(04).wav"), e(1, "(03).wav"), e(0, "!!x y.wav")]);
        let hits = |q: &str| {
            let q = Query::parse(q, &Options::default()).unwrap();
            search(&ix, &q, SortKey::Name, true).iter().map(|&i| ix.full_path(i as usize)).collect::<Vec<_>>()
        };
        let p = std::path::PathBuf::from;
        assert_eq!(
            hits(r"F:\Samples\Big Fish Audio e-Lab\Vol. 1\(03).wav"),
            [p(r"F:\Samples\Big Fish Audio e-Lab\Vol. 1\(03).wav")]
        );
        assert_eq!(hits(r#""f:\samples\big fish audio e-lab\vol. 1\!!x y.wav""#).len(), 1, "quoted, any case, with !");
        assert_eq!(hits(r"F:\Samples\Big Fish Audio e-Lab\Vol. 1").len(), 3, "a folder lists its files");
    }

    /// An iPhone's keyboard types curly quotes: `“kick 01”` and `don’t`
    /// found nothing.
    #[test]
    fn curly_quotes_are_quotes_where_they_stand_for_them() {
        for (q, want) in [
            ("“kick 01”", r#""kick 01""#),
            ("„kick 01“ x", r#""kick 01" x"#),
            ("”kick 01” !“a b”|“c d”", r#""kick 01" !"a b"|"c d""#),
            ("pl:“Ivory Keys” kick", r#"pl:"Ivory Keys" kick"#),
            ("pl:“Ivory Keys”;Vox;“A b” x", r#"pl:"Ivory Keys";Vox;"A b" x"#),
            ("<“a b”>", r#"<"a b">"#),
            ("<a|b>“c d”", r#"<a|b>"c d""#),
            // The second still to come; and one of each kind.
            ("“kick 0", r#""kick 0""#),
            ("“kick 01\" x", r#""kick 01" x"#),
            ("pl:\"Ivory Keys” kick", r#"pl:"Ivory Keys" kick"#),
            ("<pl:\"Ivory Keys;Vox”> kick", r#"<pl:"Ivory Keys;Vox"> kick"#),
            ("“”", r#""""#),
            ("“", r#""""#),
            // Characters: inside a word, round a part of one, between straight quotes.
            ("Track“Live”.wav", r#""Track“Live”.wav""#),
            ("“Live”.wav", r#""“Live”.wav""#),
            ("“Live”;x", r#""“Live”;x""#),
            ("Hey!“Live” x", r#""Hey!“Live”" x"#),
            (r#""a “b c” d" “e f”"#, r#""a “b c” d" "e f""#),
        ] {
            assert!(lex(q) == lex(want), "{q}");
            assert!(Query::parse(q, &Options::default()).is_ok(), "{q}");
        }
        assert!(mentions_playlist("kick “pl:a b”") && mentions_playlist("pl:“a b”"));

        let e = |name: &str| RawEntry { dir: 0, name: name.into(), size: 1, mtime: 0 };
        let names = ["Kick 01.wav", "01 Kick.wav", "Don't.wav", "Don’t Go.wav", "Dont.wav", "Track “Live”.wav", "Rock ‘n’ Roll.wav", "Drum 'n' Bass.wav", "Don’t ‘Mix'.wav"];
        let ix = Index::build(vec!["/lib/Don't".into()], names.map(e).into());
        let opts = Options::default();
        let hits = |q: &str, opts: &Options| {
            let q = Query::parse(q, opts).unwrap();
            search(&ix, &q, SortKey::Name, true).iter().map(|&i| ix.name(i as usize).to_string()).collect::<Vec<_>>()
        };
        assert_eq!(hits("“kick 01”", &opts), ["Kick 01.wav"]);
        assert_eq!(hits("track “live”", &opts), ["Track “Live”.wav"]);
        assert_eq!(hits("“Live”.wav", &opts), ["Track “Live”.wav"]);
        for q in ["don't", "don’t", "DON‘T", "“don’t”", "don’t*", "*on't*"] {
            assert_eq!(hits(q, &opts), ["Don't.wav", "Don’t Go.wav", "Don’t ‘Mix'.wav"], "{q}");
        }
        for q in ["'n'", "‘n’", "’n’", "*'n'*"] {
            assert_eq!(hits(q, &opts), ["Drum 'n' Bass.wav", "Rock ‘n’ Roll.wav"], "{q}");
        }
        // Every file by its own name, however its marks are mixed.
        for name in names {
            assert!(hits(&format!("\"{name}\""), &opts).contains(&name.to_string()), "{name}");
        }
        assert_eq!(hits("!don’t kick", &opts).len(), 2);
        assert_eq!(hits("path:don’t", &opts).len(), names.len(), "the folder's name");
        assert_eq!(hits("don’t", &Options { match_case: true, ..Default::default() }).len(), 0);
        assert_eq!(hits("Don’t", &Options { match_case: true, ..Default::default() }).len(), 3);
        // As quick as another word: the names are looked through once, for `don`.
        for q in ["don’t", "*don't*", "don’t 01"] {
            let q = Query::parse(q, &opts).unwrap();
            assert_eq!(prefilter(q.root.as_ref().unwrap()).unwrap().needle(), b"don");
        }
        assert_eq!(Query::parse("don’t", &opts).unwrap().highlights, ["don't", "don‘t", "don’t"]);

        // A playlist's name, either way round; and each playlist by the search the app makes for it.
        let lists = ["Don't Stop", "Rock ’n’ Roll", "“Live”", "Live", "„Tief“ 2", "A “b”"];
        let list = |name: &str| crate::playlist::Playlist { name: name.into(), file: name.into(), paths: vec![ix.full_path(0)] };
        let pls = Playlists { dir: "/p".into(), lists: lists.map(list).into() };
        let found = |q: &str| search_in(&ix, &Query::parse(q, &opts).unwrap(), SortKey::Playlist, true, &pls).lists;
        for (q, want) in [("pl:“don’t stop”", 0), ("pl:\"Don't Stop\"", 0), ("pl:\"rock 'n' roll\"", 1), ("pl:“rock ‘n’ roll”", 1), ("pl:“live”", 3)] {
            assert_eq!(found(q), [lists[want]], "{q}");
        }
        for name in lists {
            assert_eq!(found(&crate::playlist::playlist_query(&[name])), [name]);
        }
        assert_eq!(found(&crate::playlist::playlist_query(&["“Live”", "Live"])).len(), 2);
    }

    #[test]
    fn path_gaps_sit_between_quoted_paths() {
        let q = "  \"F:\\a b\\x.wav\"  \"F:\\c.wav\"\r\n\"F:\\d.wav\"  ";
        let gaps = path_gaps(q);
        assert_eq!(gaps.len(), 2);
        for g in &gaps {
            assert_eq!(q.as_bytes()[g - 1], b'"', "right after a closing quote");
            assert!(q.as_bytes()[*g].is_ascii_whitespace());
        }
        assert!(gaps[0] < gaps[1]);
        for q in [r#""F:\a.wav""#, r#""F:\a.wav" kick"#, "kick snare", "", r#""F:\a.wav" "#] {
            assert!(path_gaps(q).is_empty(), "{q}");
        }
    }

    #[test]
    fn several_quoted_paths_parse() {
        let two = Some(vec![r"F:\a b\x.wav".to_string(), r"\\nas\y !z.wav".to_string()]);
        assert_eq!(quoted_paths(r#""F:\a b\x.wav" "\\nas\y !z.wav""#), two);
        assert_eq!(quoted_paths("  \"F:\\a b\\x.wav\"\r\n\"\\\\nas\\y !z.wav\" "), two, "one a line, as Explorer copies them");
        for q in [
            "",
            r#""F:\a b\x.wav""#,             // one path: `pasted_path`
            r#""F:\sfx\" door"#,            // a bookmark and a word
            r#""F:\sfx\" "door slam""#,     // a bookmark and a phrase
            r#""F:\sfx\" "F:\b.wav" x"#,
            r#""F:\sfx\" !"F:\b.wav""#,
            r#""F:\a" | "F:\b""#,
            r#""F:\a""F:\b""#,
            r#""F:\a" "F:\b"#,             // still typing
            r"F:\a F:\b",
            r#""door" "slam""#,
        ] {
            assert_eq!(quoted_paths(q), None, "{q}");
        }
    }

    /// Ctrl+C several rows, paste into search: exactly those files.
    #[cfg(windows)]
    #[test]
    fn pasting_several_copied_paths_finds_the_files() {
        let e = |dir, name: &str| RawEntry { dir, name: name.into(), size: 1, mtime: 0 };
        let ix = Index::build(
            vec![r"F:\a b".into(), r"F:\a b\sub".into(), r"F:\a bc".into(), r"F:\".into()],
            vec![e(0, "x.wav"), e(0, "x.wav.wav"), e(0, "!!y (1).wav"), e(1, "x.wav"), e(1, "z.wav"), e(2, "x.wav"), e(3, "root.wav")],
        );
        let hits = |q: &str, o: Options| {
            let q = Query::parse(q, &o).unwrap();
            search(&ix, &q, SortKey::Name, true).iter().map(|&i| ix.full_path(i as usize).display().to_string()).collect::<Vec<_>>()
        };
        let o = Options::default();
        let copied = crate::selection::clipboard_text([r"F:\a b\!!y (1).wav", r"F:\a b\x.wav"].map(Into::into).into_iter());
        let both = [r"F:\a b\!!y (1).wav", r"F:\a b\x.wav"];
        assert_eq!(hits(&copied, o), both);
        assert_eq!(hits(&copied, Options { regex: true, ..o }), both);
        assert_eq!(hits(&copied.to_uppercase(), o), both);
        assert!(hits(&copied.to_uppercase(), Options { match_case: true, ..o }).is_empty());
        assert_eq!(hits(&copied, Options { match_case: true, ..o }), both);
        // A file that's gone finds nothing; named twice, it shows once.
        assert_eq!(hits(r#""F:\gone.wav" "F:\root.wav" "F:\root.wav""#, o), [r"F:\root.wav"]);
        // Folders list what's in them, like a single pasted folder.
        assert_eq!(hits(r#""F:\a b\sub" "F:\root.wav""#, o), [r"F:\root.wav", r"F:\a b\sub\x.wav", r"F:\a b\sub\z.wav"]);
        assert_eq!(hits(r#""F:\a b\" "F:\gone.wav""#, o).len(), 5, "not the folder called 'a bc'");
        assert_eq!(hits(r#""F:\" "F:\gone.wav""#, o).len(), 7);
        // Unchanged: a folder in front of words filters by both.
        assert_eq!(hits(r#""F:\a b\" z"#, o), [r"F:\a b\sub\z.wav"]);
        assert_eq!(hits(r#""F:\a b\" "x.wav.wav""#, o), [r"F:\a b\x.wav.wav"]);
    }

    #[test]
    fn syntax() {
        assert_eq!(names("").len(), 6);
        assert_eq!(names("door"), ["Door Creak.flac", "Door Slam 01.wav"]);
        assert_eq!(names("DOOR slam"), ["Door Slam 01.wav"]);
        assert_eq!(names("door !slam"), ["Door Creak.flac"]);
        assert_eq!(names("creak|birds"), ["Door Creak.flac", "Forest Birds.wav"]);
        assert_eq!(names("rain <city|song> !mp4"), ["City Rain.mp3", "Rain Song.mp3"]);
        assert_eq!(names("\"door s\""), ["Door Slam 01.wav"]);
        assert_eq!(names("*.wav"), ["Door Slam 01.wav", "Forest Birds.wav"]);
        assert_eq!(names("d??r*"), ["Door Creak.flac", "Door Slam 01.wav"]);
        assert_eq!(names("ext:mp3;aiff"), ["City Rain.mp3", "Footsteps Gravel.aiff", "Rain Song.mp3"]);
        assert_eq!(names("size:>1mb"), ["Door Slam 01.wav", "Forest Birds.wav", "Rain Song.mp3"]);
        assert_eq!(names("size:1kb..100kb"), ["City Rain.mp3", "Door Creak.flac"]);
        assert_eq!(names("size:huge"), ["Forest Birds.wav"]);
        assert_eq!(names("ambience\\"), ["City Rain.mp3", "Forest Birds.wav"]);
        assert_eq!(names("path:foley door"), ["Door Creak.flac", "Door Slam 01.wav"]);
        assert_eq!(names("/lib/*/f*"), ["Footsteps Gravel.aiff", "Forest Birds.wav"]);
        assert_eq!(names("case:door"), Vec::<String>::new());
        assert_eq!(names("regex:\"^(door|city)\""), ["City Rain.mp3", "Door Creak.flac", "Door Slam 01.wav"]);
        assert!(Query::parse("regex:(", &Options::default()).is_err());
        let re = Options { regex: true, ..Default::default() };
        assert_eq!(names_opts("^f.*\\.(wav|aiff)$", re), ["Footsteps Gravel.aiff", "Forest Birds.wav"]);
    }

    #[test]
    fn sorting() {
        let ix = ix();
        let q = Query::parse("", &Options::default()).unwrap();
        let by_size = search(&ix, &q, SortKey::Size, false);
        assert_eq!(ix.name(by_size[0] as usize), "Forest Birds.wav");
        let by_path = search(&ix, &q, SortKey::Path, true);
        assert_eq!(ix.dir_str(by_path[0] as usize), "/lib/Ambience");
    }

    fn ix_of(dir: &str, names: &[(&str, u64)]) -> Index {
        Index::build(
            vec![dir.to_string()],
            names.iter().map(|&(n, size)| RawEntry { dir: 0, name: n.into(), size, mtime: 0 }).collect(),
        )
    }

    fn hits(ix: &Index, q: &str) -> Vec<String> {
        let q = Query::parse(q, &Options::default()).unwrap();
        search(ix, &q, SortKey::Name, true).iter().map(|&i| ix.name(i as usize).to_string()).collect()
    }

    /// B24: 1 KB of nested `<` (or a few KB of `!`) overflowed the search
    /// thread's stack and aborted the app.
    #[test]
    fn deep_nesting_does_not_overflow() {
        for q in ["<".repeat(10_000) + "x", "!".repeat(10_000) + "x", "!<".repeat(5_000) + "x"] {
            let ok = std::thread::Builder::new()
                .stack_size(2 << 20) // the app's search thread
                .spawn(move || {
                    let ix = ix();
                    if let Ok(p) = Query::parse(&q, &Options::default()) {
                        search(&ix, &p, SortKey::Name, true);
                    }
                })
                .unwrap()
                .join()
                .is_ok();
            assert!(ok);
        }
        // An even number of `!` cancels out; an odd number negates.
        let ix = ix_of(r"C:\sfx", &[("door.wav", 1), ("rain.wav", 1)]);
        assert_eq!(hits(&ix, "!!door"), ["door.wav"]);
        assert_eq!(hits(&ix, "!!!door"), ["rain.wav"]);
    }

    /// B25: `>` didn't close a group when `<` or `!` followed it directly.
    #[test]
    fn group_close_before_open_or_not() {
        let ix = ix_of(r"C:\sfx", &[("door slam.wav", 1), ("door creak.wav", 1), ("city rain.wav", 1), ("rain song.wav", 1)]);
        assert_eq!(hits(&ix, "<door|city><slam|rain>"), ["city rain.wav", "door slam.wav"]);
        assert_eq!(hits(&ix, "<door|creak>!slam"), ["door creak.wav"]);
    }

    /// B26: glob `?` matched one byte, not one character.
    #[test]
    fn glob_question_mark_is_one_char() {
        let ix = ix_of(r"C:\sfx", &[("café.wav", 1), ("cafe.wav", 1), ("caféé.wav", 1)]);
        assert_eq!(hits(&ix, "caf?.wav"), ["cafe.wav", "café.wav"]);
        assert_eq!(hits(&ix, "caf*é.wav"), ["café.wav", "caféé.wav"]);
    }

    /// B27: lowercasing depends on context for Greek sigma (Σ -> ς at the
    /// end of a word, σ elsewhere), so `Σ` never matched `ΟΔΟΣ`.
    #[test]
    fn final_sigma_case_insensitive() {
        let ix = ix_of(r"C:\sfx", &[("ΟΔΟΣ 01.wav", 1)]);
        assert_eq!(hits(&ix, "Σ"), ["ΟΔΟΣ 01.wav"]);
        assert_eq!(hits(&ix, "οδος"), ["ΟΔΟΣ 01.wav"]);
        if !cfg!(windows) {
            return; // The rest are Windows paths.
        }
        let ix = ix_of(r"C:\ΑΣ", &[("x.wav", 1)]);
        assert_eq!(hits(&ix, r"Σ\x"), ["x.wav"]);
        assert_eq!(ix.find(std::path::Path::new(r"C:\ΑΣ\X.WAV")), Some(0));
    }

    /// B28: `size:<0` matched empty files, fractions were truncated, and
    /// negative or NaN sizes were accepted.
    #[test]
    fn size_edges() {
        let ix = ix_of(r"C:\sfx", &[("empty.wav", 0), ("one.wav", 1)]);
        assert!(hits(&ix, "size:<0").is_empty());
        assert_eq!(hits(&ix, "size:<=0"), ["empty.wav"]);
        let ix = ix_of(r"C:\sfx", &[("a.wav", 1126), ("b.wav", 1127)]); // 1.1 KB = 1126.4 bytes
        assert_eq!(hits(&ix, "size:<1.1kb"), ["a.wav"]);
        assert_eq!(hits(&ix, "size:<=1.1kb"), ["a.wav"]);
        assert_eq!(hits(&ix, "size:>=1.1kb"), ["b.wav"]);
        assert_eq!(hits(&ix, "size:>1.1kb"), ["b.wav"]);
        assert!(hits(&ix, "size:1.1kb").is_empty());
        assert_eq!(hits(&ix, "size:1kb..1.1kb"), ["a.wav"]);
        for bad in ["size:-5", "size:nan", "size:inf", "size:<-1"] {
            assert!(Query::parse(bad, &Options::default()).is_err(), "{bad}");
        }
    }

    /// B29: regex path terms matched the native `C:\` path while every other
    /// path term uses `/`.
    #[test]
    fn regex_path_uses_forward_slash() {
        let ix = ix_of(r"C:\SFX\Foley", &[("Door.wav", 1)]);
        assert_eq!(hits(&ix, "path:regex:foley/door"), ["Door.wav"]);
        assert_eq!(hits(&ix, "path:door"), ["Door.wav"]);
    }

    /// A bookmark key types a quoted folder; with Enable Regex on, the whole
    /// query was one regex, so `\S`, `\F` etc. never matched the folder.
    #[test]
    #[cfg_attr(not(windows), ignore = "Windows paths")]
    fn regex_mode_keeps_a_leading_folder_literal() {
        let e = |dir, n: &str| RawEntry { dir, name: n.into(), size: 1, mtime: 0 };
        let ix = Index::build(
            vec![r"C:\SFX\Foley".into(), r"C:\SFX\Foley 2".into()],
            vec![e(0, "Door.wav"), e(0, "Step.wav"), e(1, "Door 2.wav")],
        );
        let re = Options { regex: true, ..Default::default() };
        let q = |s: &str| {
            let q = Query::parse(s, &re).unwrap();
            search(&ix, &q, SortKey::Name, true).iter().map(|&i| ix.name(i as usize).to_string()).collect::<Vec<_>>()
        };
        assert_eq!(q(r#""C:\SFX\Foley\" "#), ["Door.wav", "Step.wav"]);
        assert_eq!(q(r#""C:\SFX\Foley\" ^d"#), ["Door.wav"]);
        assert_eq!(q(r#""C:\SFX\Foley\" ^(d|s).*\.wav$"#), ["Door.wav", "Step.wav"]);
        assert_eq!(q("^door"), ["Door 2.wav", "Door.wav"]);
        assert!(Query::parse(r#""C:\SFX\Foley\" ("#, &re).is_err());
    }

    /// `!*` and `!""` matched everything (NOT of match-all was dropped);
    /// a lone `!` while typing must still be ignored.
    #[test]
    fn not_of_match_all_matches_nothing() {
        let ix = ix_of(r"C:\sfx", &[("door.wav", 1), ("rain.wav", 1)]);
        assert!(hits(&ix, "!*").is_empty());
        assert!(hits(&ix, r#"!"""#).is_empty());
        assert!(hits(&ix, "door !*").is_empty());
        assert_eq!(hits(&ix, "door !"), ["door.wav"]);
        assert_eq!(hits(&ix, "*"), ["door.wav", "rain.wav"]);
        assert_eq!(hits(&ix, "!!*"), ["door.wav", "rain.wav"]);
    }

    fn pl_index() -> (Index, Playlists) {
        let e = |dir, n: &str| RawEntry { dir, name: n.into(), size: 1, mtime: 0 };
        let mut ix = Index::build(
            vec!["/lib/Foley".into(), "/elsewhere".into()],
            vec![e(0, "Door.wav"), e(0, "Kick.wav"), e(0, "Snare.wav"), e(0, "Zap.wav"), e(1, "Outside.wav")],
        );
        // What the indexer marks: /elsewhere isn't an indexed folder.
        ix.outside = ix.dirs_lower.iter().map(|d| d.starts_with("/elsewhere")).collect();
        let p = |s: &str| std::path::PathBuf::from(s);
        let list = |name: &str, paths: &[&str]| crate::playlist::Playlist {
            name: name.into(),
            file: p(&format!("/pl/{name}.m3u8")),
            paths: paths.iter().map(|s| p(s)).collect(),
        };
        let pls = Playlists {
            dir: p("/pl"),
            lists: vec![
                list("Hits", &["/lib/Foley/Zap.wav", "/lib/Foley/Kick.wav", "/gone/Lost.wav", "/elsewhere/Outside.wav"]),
                list("Vox", &["/lib/Foley/Door.wav", "/lib/Foley/Zap.wav"]),
            ],
        };
        (ix, pls)
    }

    fn pl_hits(q: &str, sort: SortKey, o: Options) -> (Vec<String>, Found) {
        let (ix, pls) = pl_index();
        let f = search_in(&ix, &Query::parse(q, &o).unwrap(), sort, true, &pls);
        (f.ids.iter().map(|&i| ix.name(i as usize).to_string()).collect(), f)
    }

    /// `pl:Name` lists a playlist's files in its own order (or sorted by a
    /// heading), counts the ones not in the index, and searches inside it.
    #[test]
    fn playlist_search_keeps_playlist_order() {
        let o = Options::default();
        let (names, f) = pl_hits("pl:hits", SortKey::Playlist, o);
        assert_eq!(names, ["Zap.wav", "Kick.wav", "Outside.wav"]);
        assert_eq!((f.missing, f.lists), (1, vec!["Hits".to_string()]));
        // Each file's place in its playlist, the missing one counted, in any
        // order and with a search in it.
        assert_eq!(f.places, [1, 2, 4]);
        assert_eq!(pl_hits("pl:hits", SortKey::Name, o).1.places, [2, 4, 1]);
        assert_eq!(pl_hits("pl:Hits k", SortKey::Playlist, o).1.places, [2]);
        assert_eq!(pl_hits("pl:Vox;Hits", SortKey::Playlist, o).1.places, [1, 2, 2, 4]);
        assert!(pl_hits("snare | pl:vox", SortKey::Name, o).1.places.is_empty());
        assert_eq!(pl_hits("pl:hits", SortKey::Name, o).0, ["Kick.wav", "Outside.wav", "Zap.wav"]);
        assert_eq!(pl_hits("pl:Hits k", SortKey::Playlist, o).0, ["Kick.wav"]);
        // Several playlists: one after the other, each file once.
        assert_eq!(pl_hits("pl:Vox;Hits", SortKey::Playlist, o).0, ["Door.wav", "Zap.wav", "Kick.wav", "Outside.wav"]);
        assert_eq!(pl_hits(r#"pl:"Vox; Hits""#, SortKey::Playlist, o).0.len(), 4);
        // A bare `pl:` is every playlist; an unknown name is nothing.
        assert_eq!(pl_hits("pl:", SortKey::Name, o).0.len(), 4);
        assert!(pl_hits("pl:Nope", SortKey::Playlist, o).0.is_empty());
        // Inside other syntax it filters like any term.
        assert_eq!(pl_hits("!pl:hits", SortKey::Name, o).0, ["Door.wav", "Snare.wav"]);
        assert_eq!(pl_hits("snare | pl:vox", SortKey::Name, o).0, ["Door.wav", "Snare.wav", "Zap.wav"]);
        // Regex mode: a leading `pl:` word stays a playlist filter.
        let re = Options { regex: true, ..Default::default() };
        assert_eq!(pl_hits("pl:Hits ^[kz]", SortKey::Playlist, re).0, ["Zap.wav", "Kick.wav"]);
    }

    /// A playlist's file outside the indexed folders shows only in `pl:`
    /// searches, never in ordinary ones.
    #[test]
    fn outside_files_only_show_in_playlist_searches() {
        let o = Options::default();
        assert_eq!(pl_hits("", SortKey::Name, o).0, ["Door.wav", "Kick.wav", "Snare.wav", "Zap.wav"]);
        assert!(pl_hits("outside", SortKey::Name, o).0.is_empty());
        assert_eq!(pl_hits("pl:hits outside", SortKey::Name, o).0, ["Outside.wav"]);
    }

    #[test]
    fn mentions_playlist_spots_pl_words() {
        for q in ["pl:a", "door PL:x", "!pl:a", "<pl:a|b>", r#"pl:"a b""#] {
            assert!(mentions_playlist(q), "{q}");
        }
        for q in ["", "apple:x", "door", "xpl:a", "é"] {
            assert!(!mentions_playlist(q), "{q}");
        }
    }

    /// A pasted page of text held the search thread for seconds.
    #[test]
    fn huge_queries_are_refused() {
        assert!(Query::parse(&"a ".repeat(5000), &Options::default()).is_err());
        assert!(Query::parse(&"a ".repeat(1000), &Options::default()).is_ok());
        let long_path = format!(r"C:\{}\x.wav", "d".repeat(20_000));
        assert!(Query::parse(&long_path, &Options::default()).is_ok(), "pasted paths are exempt");
    }

    /// Text too long to search gets no dividers: working them out for
    /// 100,000 pasted paths took 36 ms, every frame.
    #[test]
    fn too_long_a_paste_has_no_gaps() {
        let paths = |n: usize| (0..n).map(|i| format!("\"F:\\sfx\\file {i:05}.wav\" ")).collect::<String>();
        assert_eq!(path_gaps(&paths(3)).len(), 2);
        assert!(paths(400).len() > MAX_QUERY);
        assert!(path_gaps(&paths(400)).is_empty());
    }

    /// A wildcard term is looked for by its longest literal first: the
    /// results are those of matching every name.
    /// More path terms than get a table of folders: the rest are looked for
    /// in whole paths, with the same result.
    #[test]
    fn path_terms_past_the_cap_find_the_same() {
        let dirs = ["F:\\sfx", "F:\\sfx\\Kick", "G:\\x"];
        let entries = (0..600).map(|i| RawEntry { dir: i % 3, name: format!("Kick {i:03}.wav"), size: 1, mtime: 0 }).collect();
        let ix = Index::build(dirs.iter().map(|d| d.to_string()).collect(), entries);
        let whole = |i: usize, case: bool| {
            let p = format!("{}/{}", ix.dir_str(i).replace('\\', "/"), ix.name(i));
            if case { p } else { crate::index::lower(&p) }
        };
        // Terms that find names, folders, and both ends of the join.
        let texts: Vec<String> = (0..3 * MAX_FOLDER_TABLES)
            .map(|k| match k % 3 {
                0 => format!("Kick\\Kick {k:03}"),
                1 => format!("k {k:03}.wav"),
                _ => format!("x\\kick {k:03}"),
            })
            .collect();
        for case in [false, true] {
            let o = Options { match_case: case, ..Default::default() };
            let hit = |i: usize, t: &str| whole(i, case).contains(&if case { t.into() } else { crate::index::lower(t) }.replace('\\', "/"));
            let find = |q: &str| search(&ix, &Query::parse(q, &o).unwrap(), SortKey::Name, true);
            let ids = |f: &dyn Fn(usize) -> bool| (0..ix.len()).filter(|&i| f(i)).map(|i| i as u32).collect::<Vec<_>>();
            let any = texts.iter().map(|t| format!("path:\"{t}\"")).collect::<Vec<_>>().join("|");
            let want = ids(&|i| texts.iter().any(|t| hit(i, t)));
            assert!(want.len() > 20, "{} found", want.len());
            assert_eq!(find(&any), want, "any, case {case}");
            let none = texts.iter().map(|t| format!("!path:\"{t}\"")).collect::<Vec<_>>().join(" ");
            assert_eq!(find(&none), ids(&|i| !texts.iter().any(|t| hit(i, t))), "none, case {case}");
        }
    }

    /// A path term is settled folder by folder: the same files as looking
    /// for the text in every whole path.
    #[test]
    #[cfg_attr(not(windows), ignore = "Windows paths")]
    fn path_terms_find_the_same_as_whole_paths() {
        let dirs = ["F:\\", "F:\\sfx", "F:\\sfx\\Kick", "F:\\sfx\\Kick\\kick", "G:\\Ünï\\Kick x", "\\\\nas\\sfx"];
        let names = ["kick.wav", "Kick 2.wav", "sfx.wav", "a kick.wav", "x.wav", "ÜNÏ.wav"];
        let entries = (0..dirs.len() * names.len())
            .map(|i| RawEntry { dir: (i / names.len()) as u32, name: names[i % names.len()].into(), size: 1, mtime: 0 })
            .collect();
        let ix = Index::build(dirs.iter().map(|d| d.to_string()).collect(), entries);
        for text in ["kick", "Kick", "\\kick", "kick\\", "kick\\kick", "sfx\\k", "x\\kick\\kick\\k", "F:\\", "f:\\sfx", "F:\\sfx\\Kick\\Kick 2.wav",
            "\\", "x\\x", "k\\a k", "\\\\nas\\sfx\\", "ünï\\", "ünï", "\\ünï.wav", "wav\\", "zzz"] {
            for case in [false, true] {
                for not in [false, true] {
                    let q = format!("{}path:\"{text}\"", if not { "!" } else { "" });
                    let got = search(&ix, &Query::parse(&q, &Options { match_case: case, ..Default::default() }).unwrap(), SortKey::Name, true);
                    let fold = |s: &str| if case { s.replace('\\', "/") } else { crate::index::lower(s).replace('\\', "/") };
                    let whole = |i: u32| {
                        let d = fold(ix.dir_str(i as usize));
                        format!("{}/{}", d.trim_end_matches('/'), fold(ix.name(i as usize)))
                    };
                    let want: Vec<u32> = (0..ix.len() as u32).filter(|&i| whole(i).contains(&fold(text)) != not).collect();
                    assert_eq!(got, want, "{q} case {case}");
                }
            }
        }
    }

    #[test]
    fn wildcards_through_the_prefilter_find_the_same() {
        let names: Vec<String> = (0..3000)
            .map(|i| format!("{}_{}é_{:04}.{}", ["door", "DOOR", "café", "wind"][i % 4], ["a", "bb", "", "ΟΔΟΣ"][i / 4 % 4], i, ["wav", "flac"][i % 2]))
            .collect();
        let entries = names.iter().enumerate().map(|(i, n)| RawEntry { dir: (i % 3) as u32, name: n.clone(), size: i as u64, mtime: 0 }).collect();
        let ix = Index::build(vec![r"C:\a".into(), r"C:\b_0012".into(), r"C:\c".into()], entries);
        let o = Options::default();
        for q in [
            "*_0012.wav", "door*12?.wav", "?oor_*", "caf?_*é_*7.flac", "*é*", "d*r_bb*_00??.wav", "*_00?2.* !door", "wind* *.flac",
            "*οδος*", "*.w?v", "???", "*zzz*", "do*|wi*", "<*_0012.wav|*_0013.flac>", "path:*b_0012*door*", "case:DOOR*_00*",
        ] {
            let query = Query::parse(q, &o).unwrap();
            let root = query.root.as_ref().unwrap();
            let mut b = Bufs::new();
            let brute: Vec<u32> = (0..ix.len()).filter(|&i| eval(root, &ix, i, &mut b, Tables { sets: &[], dirs: &[] })).map(|i| i as u32).collect();
            assert_eq!(search(&ix, &query, SortKey::Name, true), brute, "{q}");
        }
        let lit = |q: &str| match Query::parse(q, &o).unwrap().root {
            Some(Node::Term(Term::Glob { lit, .. })) => lit.map(|f| String::from_utf8_lossy(f.needle()).into_owned()),
            _ => None,
        };
        assert_eq!(lit("Door*_0012?.WAV").as_deref(), Some("_0012"));
        assert_eq!(lit("???*"), None);
        assert_eq!(lit("case:Door*"), None, "the packed names are lower-case");
        assert!(prefilter(Query::parse("a *_0012.wav", &o).unwrap().root.as_ref().unwrap()).is_some_and(|f| f.needle() == b"_0012.wav"));
    }

    /// Every file in another order comes from the rank table, not a sort:
    /// the same list either way.
    #[test]
    fn every_file_in_rank_order_matches_a_sort() {
        let mut ix = ix();
        let n = ix.len() as u32;
        let o = Options::default();
        for outside in [false, true] {
            if outside {
                ix.outside = (0..ix.dirs.len()).map(|d| d == 0).collect();
            }
            for (sort, rank) in [(SortKey::Path, &ix.rank_path), (SortKey::Size, &ix.rank_size), (SortKey::Modified, &ix.rank_mtime), (SortKey::Name, &(0..n).collect())] {
                for asc in [true, false] {
                    let mut want: Vec<u32> = (0..n).filter(|&i| !ix.is_outside(i as usize)).collect();
                    want.sort_by_key(|&i| rank[i as usize]);
                    if !asc {
                        want.reverse();
                    }
                    // No query, and queries every file matches.
                    for q in ["", "*", "size:>=0", "!zzzz"] {
                        assert_eq!(search(&ix, &Query::parse(q, &o).unwrap(), sort, asc), want, "{q:?} {sort:?} asc={asc} outside={outside}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use crate::index::RawEntry;

    /// `ordered`'s two ways, for `SCATTER_FROM`: cargo test --release
    /// bench_scatter -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_scatter() {
        let n = 1_000_000u32;
        let mut x = 0x2545F4914F6CDD1Du64;
        let mut rnd = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
        let mut rank: Vec<u32> = (0..n).collect();
        (1..n as usize).rev().for_each(|i| rank.swap(i, (rnd() % (i as u64 + 1)) as usize));
        for percent in [10, 16, 20, 23, 25, 30, 35, 40, 50, 60, 75, 98] {
            let ids: Vec<u32> = (0..n).filter(|_| rnd() % 100 < percent).collect();
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for _ in 0..41 {
                let mut v = ids.clone();
                let t = std::time::Instant::now();
                v.par_sort_unstable_by_key(|&i| rank[i as usize]);
                a.push(t.elapsed());
                let v2 = ids.clone();
                let t = std::time::Instant::now();
                let v2 = scatter(&v2, &rank);
                b.push(t.elapsed());
                assert!(v == v2);
            }
            a.sort();
            b.sort();
            println!("{percent:>3} % ({:>6} files): sort {:.2?} (best tenth {:.2?}), scatter {:.2?} ({:.2?})", ids.len(), a[20], a[4], b[20], b[4]);
        }
    }

    /// cargo test --release bench_1m -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_1m() {
        let words = ["door", "slam", "whoosh", "impact", "metal", "wood", "rain", "wind", "forest", "city",
            "footstep", "gravel", "glass", "break", "swish", "ui", "click", "beep", "riser", "drone"];
        let exts = ["wav", "flac", "mp3", "aif", "ogg"];
        let mut x = 0x2545F4914F6CDD1Du64;
        let mut rnd = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
        let dirs: Vec<String> = (0..20000).map(|i| format!("/Libraries/Vendor{}/{}/{}", i % 50, words[i % 20], i)).collect();
        let n = 1_000_000;
        let t = std::time::Instant::now();
        let entries: Vec<RawEntry> = (0..n).map(|i| {
            let name = format!("{}_{}_{}_{:03}.{}", words[(rnd() % 20) as usize], words[(rnd() % 20) as usize],
                rnd() % 10000, i % 1000, exts[(rnd() % 5) as usize]);
            RawEntry { dir: (rnd() % 20000) as u32, name, size: rnd() % 50_000_000, mtime: (rnd() % 1_700_000_000) as i64 }
        }).collect();
        let ix = Index::build(dirs, entries);
        println!("build 1M: {:?}", t.elapsed());
        let cp = std::env::temp_dir().join("totems-bench-ix.bin");
        let t = std::time::Instant::now();
        ix.save(&cp, &[], &[]).unwrap();
        println!("cache save: {:?} ({} MB)", t.elapsed(), std::fs::metadata(&cp).unwrap().len() >> 20);
        let t = std::time::Instant::now();
        let back = Index::load(&cp, &[], &[]).unwrap();
        println!("cache load: {:?}", t.elapsed());
        assert_eq!(back.len(), ix.len());
        let _ = std::fs::remove_file(cp);
        for (q, sort) in [
            ("", SortKey::Name), ("", SortKey::Size), ("", SortKey::Path), ("door", SortKey::Name), ("door slam", SortKey::Name),
            ("whoosh !metal ext:wav", SortKey::Modified), ("imp|swi", SortKey::Name), ("*_123.wav", SortKey::Name),
            ("vendor7\\ rain", SortKey::Path), ("size:>40mb", SortKey::Size), ("zzzz", SortKey::Name),
            ("regex:^door_s.*7\\.flac$", SortKey::Name),
            ("\\Libraries\\Vendor7\\", SortKey::Name), ("path:vendor7 rain", SortKey::Name), ("!vendor7\\ door", SortKey::Name),
            ("path:door", SortKey::Name), ("do'r", SortKey::Name), ("*do'r*", SortKey::Name), ("slam\\1", SortKey::Name), ("ext:wav", SortKey::Name), ("!door", SortKey::Name), ("size:>1mb", SortKey::Modified),
            ("size:>37600kb", SortKey::Modified), ("size:>24mb", SortKey::Modified), ("size:>43mb", SortKey::Modified),
        ] {
            let qq = Query::parse(q, &Options::default()).unwrap();
            search(&ix, &qq, sort, true); // warm
            let t = std::time::Instant::now();
            let reps = 5;
            let mut cnt = 0;
            for _ in 0..reps { cnt = search(&ix, &qq, sort, true).len(); }
            println!("{:<28} {:>8} hits  {:>8.2?}", format!("{q:?} {sort:?}"), cnt, t.elapsed() / reps);
        }
        // Several quoted paths (Ctrl+C on several rows), and with a folder.
        let quoted: String = (0..80).map(|k| format!("\"F:{}\" ", ix.full_path(k * 9973 % n).display())).collect();
        let ix_f = Index::build(ix.dirs.iter().map(|d| format!("F:{d}")).collect(), (0..n).map(|i| RawEntry {
            dir: ix.dir[i], name: ix.name(i).into(), size: ix.size[i], mtime: ix.mtime[i],
        }).collect());
        for (what, q) in [("80 paths", &quoted), ("80 paths + a folder", &format!(r#"{quoted} "F:\Libraries\Vendor7""#))] {
            let qq = Query::parse(q, &Options::default()).unwrap();
            search(&ix_f, &qq, SortKey::Name, true);
            let t = std::time::Instant::now();
            let cnt = search(&ix_f, &qq, SortKey::Name, true).len();
            println!("{what:<28} {cnt:>8} hits  {:>8.2?} ({} bytes)", t.elapsed(), q.len());
        }
        drop(ix_f);
        // Playlists: 10k files picked across the index, 100 of them missing.
        let mut paths: Vec<std::path::PathBuf> = (0..10_000).map(|k| ix.full_path(k * 97 % n)).collect();
        paths.extend((0..100).map(|k| std::path::PathBuf::from(format!("/gone/{k}.wav"))));
        let pls = Playlists {
            dir: "/pl".into(),
            lists: vec![crate::playlist::Playlist { name: "Big".into(), file: "/pl/Big.m3u8".into(), paths }],
        };
        for (q, sort) in [("pl:big", SortKey::Playlist), ("pl:big door", SortKey::Playlist), ("pl:big", SortKey::Size), ("door !pl:big", SortKey::Name)] {
            let qq = Query::parse(q, &Options::default()).unwrap();
            search_in(&ix, &qq, sort, true, &pls);
            let t = std::time::Instant::now();
            let reps = 5;
            let mut cnt = 0;
            for _ in 0..reps { cnt = search_in(&ix, &qq, sort, true, &pls).ids.len(); }
            println!("{:<28} {:>8} hits  {:>8.2?}", format!("{q:?} {sort:?}"), cnt, t.elapsed() / reps);
        }
        // An index holding outside files: ordinary searches filter them out.
        let mut ix = ix;
        ix.outside = (0..ix.dirs.len()).map(|d| d % 1000 == 0).collect();
        for q in ["", "door"] {
            let qq = Query::parse(q, &Options::default()).unwrap();
            let t = std::time::Instant::now();
            let cnt = search(&ix, &qq, SortKey::Name, true).len();
            println!("{:<28} {:>8} hits  {:>8.2?}", format!("{q:?} with outside files"), cnt, t.elapsed());
        }
    }

    /// Searches of a 2.3M-file index while real folders are being scanned
    /// (the start-up rescan): the walk has its own thread pool, so a search
    /// must not wait for it. Roots separated by `;`:
    /// `TOTEMS_SCAN='C:\;F:\' cargo test --release bench_search_during_scan -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_search_during_scan() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::time::{Duration, Instant};
        let roots: Vec<std::path::PathBuf> =
            std::env::var("TOTEMS_SCAN").expect("set TOTEMS_SCAN to the folders to scan").split(';').map(Into::into).collect();
        let words = ["door", "slam", "whoosh", "impact", "metal", "wood", "rain", "wind", "forest", "city"];
        let dirs: Vec<String> = (0..20000).map(|i| format!("F:\\Libraries\\Vendor{}\\{}\\{}", i % 50, words[i % 10], i)).collect();
        let entries = (0..2_300_000usize)
            .map(|i| RawEntry {
                dir: (i * 7919 % 20000) as u32,
                name: format!("{}_{}_{i:07}.wav", words[i % 10], words[i / 10 % 10]),
                size: (i * 7919 % 50_000_000) as u64,
                mtime: i as i64,
            })
            .collect();
        let ix = Index::build(dirs, entries);
        let quoted = format!("\"{}\" \"{}\"", ix.full_path(5).display(), ix.full_path(900_000).display());
        let queries = [("door slam", SortKey::Name), ("door", SortKey::Size), ("*_0000123.wav", SortKey::Name), ("", SortKey::Size), (&*quoted, SortKey::Name)];
        let run = |q: &str, sort| {
            let q = Query::parse(q, &Options::default()).unwrap();
            let t = Instant::now();
            let n = search(&ix, &q, sort, true).len();
            (t.elapsed(), n)
        };
        for (q, s) in queries {
            run(q, s);
            let (t, n) = run(q, s);
            println!("idle        {:<14.14} {s:<5?} {n:>8} hits {t:>9.2?}", q);
        }
        let scan = || {
            let t = Instant::now();
            let mut sink = crate::index::ScanSink::default();
            for r in &roots {
                sink.scan(r, &mut |_| true);
            }
            (t.elapsed(), sink.entries.len())
        };
        println!("scan alone: {:?}", scan());
        for (q, s) in queries {
            let done = AtomicBool::new(false);
            std::thread::scope(|sc| {
                let h = sc.spawn(|| {
                    let r = scan();
                    done.store(true, SeqCst);
                    r
                });
                std::thread::sleep(Duration::from_millis(100));
                let mut l = Vec::new();
                while !done.load(SeqCst) {
                    l.push(run(q, s).0);
                    std::thread::sleep(Duration::from_millis(20));
                }
                l.sort();
                println!(
                    "during scan {:<14.14} {s:<5?} median {:>9.2?} worst {:>9.2?} of {} (scan {:?})",
                    q,
                    l[l.len() / 2],
                    l[l.len() - 1],
                    l.len(),
                    h.join().unwrap()
                );
            });
        }
    }
}
