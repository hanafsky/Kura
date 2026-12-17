//! migemo: find Japanese file names by typing romaji (`kaigi` finds
//! `かいぎ.txt`, `カイギ.md` and, with cmigemo, `会議資料.pptx`).
//!
//! Kana is built in: the romaji typed is read against the kana of a name
//! ([`kana_match`]), with the usual spellings of both Hepburn and
//! Kunrei-shiki (`shi` / `si`, `chi` / `ti`, `tsu` / `tu`, `fu` / `hu`,
//! `ji` / `zi`), `n` / `nn` for ん, a doubled consonant for っ, the long
//! vowel mark ー, and a half-typed last syllable (`kaig` finds `かいぎ`).
//! Kanji come from [cmigemo](https://github.com/koron/cmigemo) when it is
//! installed with its dictionary: one process is started on the first
//! search and asked for each query (`cmigemo -q -d <dict>`, one line in,
//! one regular expression out).
//!
//! `[search] migemo` (`KURA_MIGEMO`): `auto` (default; kanji when cmigemo
//! is there), `kana` (kana only) or `off`. `[search] migemo_dict`
//! (`KURA_MIGEMO_DICT`) names the dictionary.
//!
//! Names of ASCII only are matched as before (ignoring case), so that
//! searching English names is no slower.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};

use crate::i18n::{tt, Text};

/// Environment variable (and `[search] migemo`) choosing the mode.
pub const MODE_ENV: &str = "KURA_MIGEMO";
/// Environment variable (and `[search] migemo_dict`) naming cmigemo's
/// dictionary.
pub const DICT_ENV: &str = "KURA_MIGEMO_DICT";

/// Where cmigemo's (UTF-8) dictionary usually is, tried in order when
/// `[search] migemo_dict` is not given.
pub const DICT_CANDIDATES: &[&str] = &[
    "/opt/homebrew/share/migemo/utf-8/migemo-dict",
    "/usr/local/share/migemo/utf-8/migemo-dict",
    "/usr/share/cmigemo/utf-8/migemo-dict",
    "/usr/share/migemo/utf-8/migemo-dict",
    "/usr/local/share/cmigemo/utf-8/migemo-dict",
];

/// [`Migemo::wait`] by default.
const WAIT: Duration = Duration::from_millis(150);
/// Queries shorter than this (in bytes) are not sent to cmigemo: the
/// pattern of one letter is huge and finds nearly everything.
const CMIGEMO_MIN_LEN: usize = 2;
/// cmigemo reads lines into a buffer of 256 bytes; longer queries are not
/// sent (they would come back as two answers).
const CMIGEMO_MAX_LEN: usize = 200;
/// Longest query read as romaji (one bit per byte in [`kana_match`]).
const KANA_MAX_LEN: usize = 127;
/// Largest compiled pattern of cmigemo kept; bigger ones are dropped.
const REGEX_SIZE_LIMIT: usize = 8 << 20;
/// Cache of the lazy DFA of a pattern. cmigemo's patterns are big
/// alternations; with the default cache (2 MiB) matching falls back to a
/// slow engine (seconds for 5000 names with 20000 words, against
/// milliseconds with this). It grows only as far as needed.
const DFA_SIZE_LIMIT: usize = 16 << 20;
/// Patterns kept by query.
const CACHE_MAX: usize = 32;

/// `[search] migemo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Kana, and kanji when cmigemo is there.
    Auto,
    /// Kana only.
    Kana,
    /// Plain search only.
    Off,
}

impl Mode {
    /// The mode named `value` (any case); `auto` for anything else.
    pub fn parse(value: Option<&str>) -> Mode {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("kana") => Mode::Kana,
            Some("off") => Mode::Off,
            _ => Mode::Auto,
        }
    }
}

/// A search query, ready to be matched against names.
#[derive(Clone, Debug)]
pub struct Search {
    /// The query in lower case.
    lower: String,
    /// Read the query as romaji against kana.
    kana: bool,
    /// cmigemo's pattern for the query.
    regex: Option<Regex>,
}

impl Search {
    /// The plain search: `query` anywhere in the name, ignoring case.
    pub fn plain(query: &str) -> Search {
        Search {
            lower: query.to_lowercase(),
            kana: false,
            regex: None,
        }
    }

    /// The plain search plus kana (when `query` may be romaji).
    pub fn kana(query: &str) -> Search {
        Search {
            kana: is_romaji(query),
            ..Search::plain(query)
        }
    }

    /// Whether `name` matches. Names of ASCII only are matched as in the
    /// plain search.
    pub fn is_match(&self, name: &str) -> bool {
        self.is_match_lowered(name, &name.to_lowercase())
    }

    /// [`Search::is_match`] for a caller that has `lowered`, `name` in
    /// lower case, already.
    pub fn is_match_lowered(&self, name: &str, lowered: &str) -> bool {
        if self.lower.is_empty() {
            return false;
        }
        if lowered.contains(&self.lower) {
            return true;
        }
        if name.is_ascii() || (!self.kana && self.regex.is_none()) {
            return false;
        }
        let name = compose(name);
        if let Some(re) = &self.regex {
            if re.is_match(&name) {
                return true;
            }
        }
        self.kana && kana_match(&self.lower, &name)
    }
}

/// Whether `query` can be read as romaji: ASCII with at least one letter.
fn is_romaji(query: &str) -> bool {
    query.is_ascii()
        && query.len() <= KANA_MAX_LEN
        && query.bytes().any(|b| b.is_ascii_alphabetic())
}

/// `name` with each kana followed by a combining (semi-)voiced sound mark
/// (U+3099 / U+309A, as in the NFD names of macOS) made one character:
/// `き` + U+3099 → `ぎ`. Other characters are kept.
pub fn compose(name: &str) -> String {
    if !name.contains(['\u{3099}', '\u{309A}']) {
        return name.to_owned();
    }
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        match next.and_then(|m| combine(c, m)) {
            Some(composed) => {
                out.push(composed);
                chars.next();
            }
            None => out.push(c),
        }
    }
    out
}

/// The kana `c` with the combining mark `mark` (U+3099 voiced, U+309A
/// semi-voiced), if there is one.
fn combine(c: char, mark: char) -> Option<char> {
    const VOICED: &[(char, char)] = &[
        ('う', 'ゔ'),
        ('か', 'が'),
        ('き', 'ぎ'),
        ('く', 'ぐ'),
        ('け', 'げ'),
        ('こ', 'ご'),
        ('さ', 'ざ'),
        ('し', 'じ'),
        ('す', 'ず'),
        ('せ', 'ぜ'),
        ('そ', 'ぞ'),
        ('た', 'だ'),
        ('ち', 'ぢ'),
        ('つ', 'づ'),
        ('て', 'で'),
        ('と', 'ど'),
        ('は', 'ば'),
        ('ひ', 'び'),
        ('ふ', 'ぶ'),
        ('へ', 'べ'),
        ('ほ', 'ぼ'),
    ];
    const SEMI_VOICED: &[(char, char)] = &[
        ('は', 'ぱ'),
        ('ひ', 'ぴ'),
        ('ふ', 'ぷ'),
        ('へ', 'ぺ'),
        ('ほ', 'ぽ'),
    ];
    let hira = to_hiragana(c);
    let table = match mark {
        '\u{3099}' => VOICED,
        '\u{309A}' => SEMI_VOICED,
        _ => return None,
    };
    let (_, composed) = table.iter().find(|(base, _)| *base == hira)?;
    if hira == c {
        Some(*composed)
    } else {
        // Back to katakana (ゔ → ヴ too).
        char::from_u32(*composed as u32 + 0x60)
    }
}

/// The hiragana of a katakana (ァ..ヶ); other characters as they are.
fn to_hiragana(c: char) -> char {
    match c {
        'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

/// The romaji spellings of one hiragana.
fn single(c: char) -> &'static [&'static str] {
    match c {
        'あ' => &["a"],
        'い' => &["i", "yi"],
        'う' => &["u", "wu", "whu"],
        'え' => &["e"],
        'お' => &["o"],
        'か' => &["ka", "ca"],
        'き' => &["ki"],
        'く' => &["ku", "cu", "qu"],
        'け' => &["ke"],
        'こ' => &["ko", "co"],
        'さ' => &["sa"],
        'し' => &["si", "shi", "ci"],
        'す' => &["su"],
        'せ' => &["se", "ce"],
        'そ' => &["so"],
        'た' => &["ta"],
        'ち' => &["ti", "chi"],
        'つ' => &["tu", "tsu"],
        'て' => &["te"],
        'と' => &["to"],
        'な' => &["na"],
        'に' => &["ni"],
        'ぬ' => &["nu"],
        'ね' => &["ne"],
        'の' => &["no"],
        'は' => &["ha", "wa"],
        'ひ' => &["hi"],
        'ふ' => &["hu", "fu"],
        'へ' => &["he", "e"],
        'ほ' => &["ho"],
        'ま' => &["ma"],
        'み' => &["mi"],
        'む' => &["mu"],
        'め' => &["me"],
        'も' => &["mo"],
        'や' => &["ya"],
        'ゆ' => &["yu"],
        'よ' => &["yo"],
        'ら' => &["ra"],
        'り' => &["ri"],
        'る' => &["ru"],
        'れ' => &["re"],
        'ろ' => &["ro"],
        'わ' => &["wa"],
        'ゐ' => &["wi"],
        'ゑ' => &["we"],
        'を' => &["wo", "o"],
        'が' => &["ga"],
        'ぎ' => &["gi"],
        'ぐ' => &["gu"],
        'げ' => &["ge"],
        'ご' => &["go"],
        'ざ' => &["za"],
        'じ' => &["zi", "ji"],
        'ず' => &["zu"],
        'ぜ' => &["ze"],
        'ぞ' => &["zo"],
        'だ' => &["da"],
        'ぢ' => &["di", "ji", "zi"],
        'づ' => &["du", "zu"],
        'で' => &["de"],
        'ど' => &["do"],
        'ば' => &["ba"],
        'び' => &["bi"],
        'ぶ' => &["bu"],
        'べ' => &["be"],
        'ぼ' => &["bo"],
        'ぱ' => &["pa"],
        'ぴ' => &["pi"],
        'ぷ' => &["pu"],
        'ぺ' => &["pe"],
        'ぽ' => &["po"],
        'ゔ' => &["vu"],
        'ぁ' => &["xa", "la"],
        'ぃ' => &["xi", "li"],
        'ぅ' => &["xu", "lu"],
        'ぇ' => &["xe", "le"],
        'ぉ' => &["xo", "lo"],
        'ゃ' => &["xya", "lya"],
        'ゅ' => &["xyu", "lyu"],
        'ょ' => &["xyo", "lyo"],
        'ゎ' => &["xwa", "lwa"],
        'ゕ' => &["xka", "lka"],
        'ゖ' => &["xke", "lke"],
        _ => &[],
    }
}

/// The romaji spellings of two hiragana read as one sound (`きゃ` → `kya`).
fn pair(a: char, b: char) -> &'static [String] {
    static PAIRS: OnceLock<HashMap<(char, char), Vec<String>>> = OnceLock::new();
    let pairs = PAIRS.get_or_init(|| {
        let mut map: HashMap<(char, char), Vec<String>> = HashMap::new();
        let mut add = |a: char, b: char, spellings: &[&str]| {
            map.entry((a, b))
                .or_default()
                .extend(spellings.iter().map(std::string::ToString::to_string));
        };
        // The i-kana with small ゃ ゅ ぇ ょ, by the starts of their spellings.
        let rows: &[(char, &[&str])] = &[
            ('き', &["ky"]),
            ('ぎ', &["gy"]),
            ('し', &["sy", "sh"]),
            ('じ', &["zy", "jy", "j"]),
            ('ち', &["ty", "cy", "ch"]),
            ('ぢ', &["dy"]),
            ('に', &["ny"]),
            ('ひ', &["hy"]),
            ('び', &["by"]),
            ('ぴ', &["py"]),
            ('み', &["my"]),
            ('り', &["ry"]),
        ];
        for (base, starts) in rows {
            for (small, vowel) in [('ゃ', 'a'), ('ゅ', 'u'), ('ぇ', 'e'), ('ょ', 'o')] {
                let spellings: Vec<String> = starts.iter().map(|s| format!("{s}{vowel}")).collect();
                let refs: Vec<&str> = spellings.iter().map(String::as_str).collect();
                add(*base, small, &refs);
            }
        }
        add('ふ', 'ぁ', &["fa"]);
        add('ふ', 'ぃ', &["fi"]);
        add('ふ', 'ぇ', &["fe"]);
        add('ふ', 'ぉ', &["fo"]);
        add('ふ', 'ゅ', &["fyu"]);
        add('ゔ', 'ぁ', &["va"]);
        add('ゔ', 'ぃ', &["vi"]);
        add('ゔ', 'ぇ', &["ve"]);
        add('ゔ', 'ぉ', &["vo"]);
        add('て', 'ぃ', &["thi", "ti"]);
        add('て', 'ゅ', &["thu"]);
        add('で', 'ぃ', &["dhi", "di"]);
        add('で', 'ゅ', &["dhu"]);
        add('と', 'ぅ', &["twu", "tu"]);
        add('ど', 'ぅ', &["dwu", "du"]);
        add('う', 'ぃ', &["wi"]);
        add('う', 'ぇ', &["we"]);
        add('う', 'ぉ', &["who"]);
        add('つ', 'ぁ', &["tsa"]);
        add('つ', 'ぃ', &["tsi"]);
        add('つ', 'ぇ', &["tse"]);
        add('つ', 'ぉ', &["tso"]);
        add('く', 'ぁ', &["kwa", "qa"]);
        add('ぐ', 'ぁ', &["gwa"]);
        map
    });
    pairs.get(&(a, b)).map_or(&[], Vec::as_slice)
}

/// Whether `c` is a kana (or the long vowel mark) of a name.
fn is_kana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヶ' | 'ー')
}

/// The vowel a spelling ends with.
fn last_vowel(spelling: &str) -> Option<u8> {
    spelling
        .bytes()
        .last()
        .filter(|b| matches!(b, b'a' | b'i' | b'u' | b'e' | b'o'))
}

/// Whether the romaji `query` (lower case, ASCII) reads as part of `name`
/// (composed, see [`compose`]): kana are read with any of their
/// spellings, other characters as themselves (ignoring ASCII case). The
/// end of the query may stop inside the spelling of a kana (`kaig` finds
/// `かいぎ`).
pub fn kana_match(query: &str, name: &str) -> bool {
    let q = query.as_bytes();
    let m = q.len();
    if m == 0 || m > KANA_MAX_LEN || !name.chars().any(is_kana) {
        return false;
    }
    let chars: Vec<char> = name
        .chars()
        .map(|c| to_hiragana(c.to_ascii_lowercase()))
        .collect();
    let n = chars.len();
    // reach[i]: the bits of the query positions that can be reached just
    // before the character i of the name. Every character may start a match.
    let mut reach = vec![1u128; n + 1];
    for i in 0..n {
        let states = reach[i];
        let step = |len: usize, spelling: &str, reach: &mut [u128]| -> bool {
            let sp = spelling.as_bytes();
            for p in 0..m {
                if states & (1u128 << p) == 0 {
                    continue;
                }
                let rest = &q[p..];
                if rest.starts_with(sp) {
                    let to = p + sp.len();
                    if to == m {
                        return true;
                    }
                    reach[i + len] |= 1u128 << to;
                } else if sp.starts_with(rest) {
                    // The query ends half-way through this kana.
                    return true;
                }
            }
            false
        };
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if !is_kana(c) {
            let mut buf = [0u8; 4];
            if step(1, c.encode_utf8(&mut buf), &mut reach) {
                return true;
            }
            continue;
        }
        if let Some(b) = next {
            for sp in pair(c, b) {
                if step(2, sp, &mut reach) {
                    return true;
                }
            }
        }
        match c {
            'ん' => {
                // A single `n` also before a vowel or `y` (`kanai` finds
                // かんあい): a search is looser than an IME, which reads
                // `na`, `nya` as な行 (those are tried too).
                for sp in ["nn", "n'", "xn", "n"] {
                    if step(1, sp, &mut reach) {
                        return true;
                    }
                }
                // Before な行 one `n` may stand for both (`konichiha`).
                if next.is_some_and(|b| single(b).iter().any(|sp| sp.starts_with('n')))
                    && step(1, "", &mut reach)
                {
                    return true;
                }
            }
            'っ' => {
                for sp in ["xtu", "ltu", "xtsu", "ltsu"] {
                    if step(1, sp, &mut reach) {
                        return true;
                    }
                }
                // The consonant of the next kana, doubled (`kk`, `tch`).
                let mut follow: Vec<&str> = Vec::new();
                if let Some(b) = next {
                    follow.extend(single(b));
                    if let Some(after) = chars.get(i + 2) {
                        follow.extend(pair(b, *after).iter().map(String::as_str));
                    }
                }
                for p in 0..m {
                    if states & (1u128 << p) == 0 {
                        continue;
                    }
                    let rest = &q[p..];
                    let doubled = follow.iter().any(|sp| {
                        let sp = sp.as_bytes();
                        let first = sp[0];
                        let consonant = !b"aiueon".contains(&first);
                        (consonant && rest.first() == Some(&first))
                            || (sp.starts_with(b"ch") && rest.first() == Some(&b't'))
                    });
                    if doubled {
                        if p + 1 == m {
                            return true;
                        }
                        reach[i + 1] |= 1u128 << (p + 1);
                    }
                }
            }
            'ー' => {
                // `-`, nothing, or the vowel before it again (`ou`, `ei` too).
                let mut spellings = vec!["-", ""];
                let before = i
                    .checked_sub(1)
                    .and_then(|j| single(chars[j]).first().copied())
                    .and_then(last_vowel);
                let vowel_spelling = |v: u8| match v {
                    b'a' => "a",
                    b'i' => "i",
                    b'u' => "u",
                    b'e' => "e",
                    _ => "o",
                };
                if let Some(v) = before {
                    spellings.push(vowel_spelling(v));
                    if v == b'o' {
                        spellings.push("u");
                    }
                    if v == b'e' {
                        spellings.push("i");
                    }
                }
                // After a sound of two kana (`ピュー`), its vowel is the
                // small kana's.
                if let Some(j) = i.checked_sub(1) {
                    if let Some(v) = match chars[j] {
                        'ゃ' | 'ぁ' => Some(b'a'),
                        'ゅ' | 'ぅ' => Some(b'u'),
                        'ょ' | 'ぉ' => Some(b'o'),
                        'ぇ' => Some(b'e'),
                        'ぃ' => Some(b'i'),
                        _ => None,
                    } {
                        spellings.push(vowel_spelling(v));
                    }
                }
                for sp in spellings {
                    if step(1, sp, &mut reach) {
                        return true;
                    }
                }
            }
            _ => {
                for sp in single(c) {
                    if step(1, sp, &mut reach) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// cmigemo's dictionary: `explicit` (from the setting) when given, or the
/// first of `candidates` that is a file.
pub fn find_dict(explicit: Option<&Path>, candidates: &[&str]) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then(|| path.to_path_buf());
    }
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

/// A running cmigemo: queries go to its stdin, answers come back through
/// a thread reading its stdout and compiling them (a pattern of a short
/// query can be big: compiling it does not hold up the keys).
struct Process {
    child: Child,
    stdin: ChildStdin,
    answers: Receiver<Option<Regex>>,
    /// Queries sent and not answered yet, oldest first.
    pending: VecDeque<String>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// migemo for the searches of the app: the mode from the settings, and
/// cmigemo once it was needed.
pub struct Migemo {
    /// The cmigemo program (a fake one in tests).
    pub program: OsString,
    /// The mode; `None` reads [`MODE_ENV`] and `[search] migemo`.
    pub mode: Option<Mode>,
    /// The dictionary given; `None` reads [`DICT_ENV`] and `[search]
    /// migemo_dict` (tests set it).
    #[expect(clippy::option_option, reason = "not given / given as none / a file")]
    pub dict: Option<Option<PathBuf>>,
    /// The places tried for the dictionary when none is given.
    pub candidates: &'static [&'static str],
    /// How long a keystroke waits for cmigemo's answer before going on
    /// with kana only (the answer is kept for the next time).
    pub wait: Duration,
    process: Option<Process>,
    /// The dictionary setting the process (or the failure) is for.
    #[expect(
        clippy::option_option,
        reason = "the same as `dict`; `None`: not started"
    )]
    started_for: Option<Option<PathBuf>>,
    /// cmigemo could not be started, or stopped, for `started_for`.
    failed: bool,
    /// cmigemo's patterns by query (`None`: it gave none that compiles).
    cache: HashMap<String, Option<Regex>>,
}

impl Default for Migemo {
    fn default() -> Self {
        Migemo {
            program: "cmigemo".into(),
            mode: None,
            dict: None,
            candidates: DICT_CANDIDATES,
            wait: WAIT,
            process: None,
            started_for: None,
            failed: false,
            cache: HashMap::new(),
        }
    }
}

impl Migemo {
    /// The mode in use.
    pub fn mode(&self) -> Mode {
        self.mode
            .unwrap_or_else(|| Mode::parse(crate::config::env_or(MODE_ENV).as_deref()))
    }

    fn dict_setting(&self) -> Option<PathBuf> {
        match &self.dict {
            Some(dict) => dict.clone(),
            None => crate::config::env_os_or(DICT_ENV).map(PathBuf::from),
        }
    }

    /// Start cmigemo (in `auto`) unless it runs or failed already, so that
    /// its dictionary loads while the query is typed. Says so when the
    /// dictionary given is not there.
    pub fn warm_up(&mut self) -> Option<Text> {
        if self.mode() != Mode::Auto {
            self.stop();
            return None;
        }
        let dict = self.dict_setting();
        if self.started_for.as_ref() == Some(&dict) {
            return None;
        }
        self.stop();
        self.started_for = Some(dict.clone());
        let found = find_dict(dict.as_deref(), self.candidates);
        if let (Some(given), None) = (&dict, &found) {
            self.failed = true;
            let path = given.display();
            return Some(tt!(
                "migemo dictionary not found: {path}",
                "migemo の辞書が見つからない: {path}"
            ));
        }
        match self.spawn(found.as_deref()) {
            Ok(process) => self.process = Some(process),
            Err(_) => self.failed = true,
        }
        None
    }

    fn stop(&mut self) {
        self.process = None;
        self.started_for = None;
        self.failed = false;
        self.cache.clear();
    }

    /// Run `cmigemo -q [-d dict]`. Without a dictionary, newer versions
    /// look for their own.
    fn spawn(&self, dict: Option<&Path>) -> std::io::Result<Process> {
        let mut cmd = Command::new(&self.program);
        cmd.arg("-q");
        if let Some(dict) = dict {
            cmd.arg("-d").arg(dict);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(std::io::Error::other("no pipes"));
        };
        let (tx, answers) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(compile(&line)).is_err() {
                    break;
                }
            }
        });
        Ok(Process {
            child,
            stdin,
            answers,
            pending: VecDeque::new(),
        })
    }

    /// The search for `query` in the mode in use, and anything to tell
    /// the user. `japanese` says whether any name searched is not ASCII:
    /// cmigemo is only asked then.
    pub fn search(&mut self, query: &str, japanese: bool) -> (Search, Option<Text>) {
        let mode = self.mode();
        match mode {
            Mode::Off => return (Search::plain(query), None),
            Mode::Kana => {
                self.stop();
                return (Search::kana(query), None);
            }
            Mode::Auto => {}
        }
        let mut search = Search::kana(query);
        if !japanese || !search.kana || query.len() < CMIGEMO_MIN_LEN {
            return (search, None);
        }
        let note = self.warm_up();
        if query.len() <= CMIGEMO_MAX_LEN && !query.contains(['\n', '\r']) {
            search.regex = self.ask(query);
        }
        (search, note)
    }

    /// cmigemo's pattern for `query`, waiting at most [`WAIT`].
    fn ask(&mut self, query: &str) -> Option<Regex> {
        if self.failed {
            return None;
        }
        if let Some(re) = self.cache.get(query) {
            return re.clone();
        }
        let process = self.process.as_mut()?;
        if !process.pending.iter().any(|q| q == query) {
            if writeln!(process.stdin, "{query}")
                .and_then(|()| process.stdin.flush())
                .is_err()
            {
                self.failed = true;
                self.process = None;
                return None;
            }
            process.pending.push_back(query.to_owned());
        }
        let deadline = Instant::now() + self.wait;
        loop {
            let process = self.process.as_mut()?;
            let left = deadline.saturating_duration_since(Instant::now());
            match process.answers.recv_timeout(left) {
                Ok(regex) => {
                    let Some(asked) = process.pending.pop_front() else {
                        continue;
                    };
                    if self.cache.len() >= CACHE_MAX {
                        self.cache.clear();
                    }
                    self.cache.insert(asked.clone(), regex);
                    if asked == query {
                        return self.cache.get(query).cloned().flatten();
                    }
                }
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {
                    self.failed = true;
                    self.process = None;
                    return None;
                }
            }
        }
    }
}

/// cmigemo's pattern as a regular expression (ignoring case), or `None`
/// when it does not compile or is too big.
fn compile(pattern: &str) -> Option<Regex> {
    if pattern.is_empty() {
        return None;
    }
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(DFA_SIZE_LIMIT)
        .build()
        .ok()
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// A fake cmigemo: answers `kaigi` with a pattern for 会議, other
    /// queries with themselves; records its arguments in `args`.
    fn fake_cmigemo(dir: &Path) -> PathBuf {
        let script = dir.join("cmigemo");
        let args = dir.join("args");
        crate::document::tests::write_script(
            &script,
            &format!(
                "echo \"$@\" >> '{}'\nwhile IFS= read -r q; do\n  case \"$q\" in\n    kaigi) echo '(kaigi|会議|かいぎ|カイギ)';;\n    *) echo \"$q\";;\n  esac\ndone",
                args.display()
            ),
        );
        script
    }

    /// migemo with a fake cmigemo in `dir` (and an empty dictionary).
    pub fn engine(dir: &Path) -> Migemo {
        let dict = dir.join("migemo-dict");
        std::fs::write(&dict, "").unwrap();
        Migemo {
            program: fake_cmigemo(dir).into(),
            mode: Some(Mode::Auto),
            dict: Some(Some(dict)),
            wait: Duration::from_secs(5),
            ..Migemo::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::engine;
    use super::*;

    fn hit(query: &str, name: &str) -> bool {
        Search::kana(query).is_match(name)
    }

    #[test]
    fn mode_parse() {
        assert_eq!(Mode::parse(None), Mode::Auto);
        assert_eq!(Mode::parse(Some("auto")), Mode::Auto);
        assert_eq!(Mode::parse(Some(" Kana ")), Mode::Kana);
        assert_eq!(Mode::parse(Some("OFF")), Mode::Off);
        assert_eq!(Mode::parse(Some("what")), Mode::Auto);
    }

    #[test]
    fn romaji_finds_hiragana_and_katakana() {
        assert!(hit("kaigi", "かいぎ.txt"));
        assert!(hit("kaigi", "カイギ.md"));
        assert!(hit("kaigi", "2024_かいぎメモ"));
        assert!(hit("KAIGI", "かいぎ"));
        assert!(!hit("kaigi", "かいき"));
        assert!(!hit("kaigi", "会議"));
        // ASCII as before.
        assert!(hit("read", "README.md"));
        assert!(hit("me.m", "README.md"));
        assert!(!hit("kaigi", "kaig.txt"));
    }

    #[test]
    fn hepburn_and_kunrei_spellings() {
        for (q, name) in [
            ("shiryou", "しりょう"),
            ("siryou", "しりょう"),
            ("syo", "しょ"),
            ("sho", "ショ"),
            ("chizu", "ちず"),
            ("tizu", "ちず"),
            ("cha", "ちゃ"),
            ("tya", "ちゃ"),
            ("tsukue", "つくえ"),
            ("tukue", "つくえ"),
            ("fune", "ふね"),
            ("hune", "ふね"),
            ("jikan", "じかん"),
            ("zikan", "じかん"),
            ("ja", "じゃ"),
            ("zya", "じゃ"),
            ("jya", "じゃ"),
            ("kyou", "きょう"),
            ("fairu", "ファイル"),
            ("wo", "を"),
            ("dhi", "ディ"),
            ("vu", "ヴ"),
            ("xtu", "っ"),
            ("ltsu", "ッ"),
        ] {
            assert!(hit(q, name), "{q} → {name}");
        }
    }

    #[test]
    fn n_for_n_and_nn() {
        assert!(hit("hon", "ほん"));
        assert!(hit("honn", "ほん"));
        assert!(hit("hon'ya", "ほんや"));
        assert!(hit("honnya", "ほんや"));
        assert!(hit("konnichiha", "こんにちは"));
        // Looser than an IME: one `n` before a vowel is ん too.
        assert!(hit("konichiha", "こんにちは"));
        assert!(hit("koniti", "コンニチ"));
        assert!(hit("kanai", "かんあい"));
        assert!(hit("kantan", "カンタン"));
        assert!(hit("minna", "みんな"));
        // As an IME reads it, too.
        assert!(hit("kana", "かな"));
        assert!(hit("kanya", "かにゃ"));
        assert!(!hit("kanu", "かんい"));
        assert!(hit("kanna", "かんな"));
    }

    #[test]
    fn small_tsu_by_a_doubled_consonant() {
        assert!(hit("kekka", "けっか"));
        assert!(hit("kitte", "キッテ"));
        assert!(hit("matcha", "まっちゃ"));
        assert!(hit("maccha", "まっちゃ"));
        assert!(hit("zasshi", "ざっし"));
        assert!(hit("zassi", "ざっし"));
        assert!(hit("kextuka", "けっか"));
        assert!(!hit("keka", "けっか"));
        // Half-typed after it.
        assert!(hit("kek", "けっか"));
        assert!(hit("kekk", "けっか"));
    }

    #[test]
    fn long_vowel_mark() {
        assert!(hit("konpyu-ta-", "コンピューター"));
        assert!(hit("konpyuutaa", "コンピューター"));
        assert!(hit("konpyuta", "コンピューター"));
        assert!(hit("ko-hi-", "コーヒー"));
        assert!(hit("kouhii", "コーヒー"));
        assert!(hit("ke-ki", "ケーキ"));
        assert!(hit("keiki", "ケーキ"));
        assert!(hit("sa-ba-", "サーバー"));
        assert!(hit("saba", "サーバー"));
    }

    #[test]
    fn half_typed_last_syllable() {
        assert!(hit("kaig", "かいぎ"));
        assert!(hit("k", "かいぎ"));
        assert!(hit("ky", "きょう"));
        assert!(hit("sh", "しりょう"));
        assert!(hit("shiry", "しりょう"));
        assert!(hit("kan", "かな"));
        assert!(hit("ts", "つ"));
        assert!(!hit("kaib", "かいぎ"));
    }

    #[test]
    fn other_characters_are_read_as_they_are() {
        assert!(hit("kaigi_2024", "かいぎ_2024.txt"));
        assert!(hit("memo kaigi", "Memo かいぎ"));
        assert!(hit("2024kaigi", "2024かいぎ"));
        assert!(!hit("kaigi_2025", "かいぎ_2024.txt"));
    }

    #[test]
    fn nfd_names_of_macos() {
        // き + U+3099 = ぎ, ハ + U+309A = パ.
        let nfd = "かいき\u{3099}.txt";
        assert!(hit("kaigi", nfd));
        assert!(hit("pasokon", "ハ\u{309A}ソコン"));
        assert!(hit("baka", "は\u{3099}か"));
        assert!(hit("dou", "と\u{3099}う"));
        assert!(hit("vu", "ウ\u{3099}"));
        assert_eq!(compose("か\u{3099}"), "が");
        assert_eq!(compose("ツ\u{3099}"), "ヅ");
        assert_eq!(compose("あ\u{3099}"), "あ\u{3099}");
        assert_eq!(compose("abc"), "abc");
    }

    #[test]
    fn plain_and_kana_searches() {
        let plain = Search::plain("kaigi");
        assert!(!plain.is_match("かいぎ"));
        assert!(plain.is_match("KAIGI.md"));
        // A query with Japanese is not romaji, but still found as it is.
        assert!(hit("かいぎ", "かいぎ.txt"));
        assert!(!hit("かいぎ", "カイギ.txt"));
        assert!(!hit("", "かいぎ"));
        // No letters: not romaji.
        assert!(!Search::kana("2024").kana);
    }

    #[test]
    fn find_dict_takes_the_given_one_or_the_first_found() {
        let tmp = tempfile::tempdir().unwrap();
        let dict = tmp.path().join("migemo-dict");
        std::fs::write(&dict, "").unwrap();
        let missing = tmp.path().join("missing");
        let found = dict.to_str().unwrap();
        let gone = missing.to_str().unwrap();
        assert_eq!(find_dict(Some(&dict), &[]), Some(dict.clone()));
        assert_eq!(find_dict(Some(&missing), &[found]), None);
        assert_eq!(find_dict(None, &[gone, found]), Some(dict.clone()));
        assert_eq!(find_dict(None, &[gone]), None);
    }

    #[test]
    fn cmigemo_finds_kanji() {
        let tmp = tempfile::tempdir().unwrap();
        let mut migemo = engine(tmp.path());
        let search = migemo.search("kaigi", true).0;
        assert!(search.is_match("会議資料.pptx"));
        assert!(search.is_match("かいぎ"));
        assert!(!search.is_match("資料.pptx"));
        // One process for all queries, started with the dictionary.
        let _ = migemo.search("kaig", true);
        let _ = migemo.search("kaigi", true);
        let args = std::fs::read_to_string(tmp.path().join("args")).unwrap();
        assert_eq!(args.lines().count(), 1, "{args}");
        assert!(args.starts_with("-q -d "), "{args}");
        assert!(args.trim_end().ends_with("migemo-dict"), "{args}");
    }

    #[test]
    fn cmigemo_is_not_asked_without_need() {
        let tmp = tempfile::tempdir().unwrap();
        let mut migemo = engine(tmp.path());
        // English names only, one letter, a Japanese query, kana mode.
        let _ = migemo.search("kaigi", false);
        let _ = migemo.search("k", true);
        let _ = migemo.search("かいぎ", true);
        migemo.mode = Some(Mode::Kana);
        let (search, _) = migemo.search("kaigi", true);
        assert!(search.regex.is_none());
        assert!(search.is_match("かいぎ"));
        assert!(!tmp.path().join("args").exists());
        migemo.mode = Some(Mode::Off);
        let (search, _) = migemo.search("kaigi", true);
        assert!(!search.is_match("かいぎ"));
    }

    #[test]
    fn without_cmigemo_or_its_dictionary_kana_still_works() {
        let tmp = tempfile::tempdir().unwrap();
        let mut migemo = engine(tmp.path());
        migemo.program = tmp.path().join("no-such-cmigemo").into();
        let (search, note) = migemo.search("kaigi", true);
        assert!(note.is_none());
        assert!(search.is_match("かいぎ"));
        assert!(!search.is_match("会議"));

        let mut migemo = engine(tmp.path());
        migemo.dict = Some(Some(tmp.path().join("missing-dict")));
        let (search, note) = migemo.search("kaigi", true);
        let note = note.expect("says the dictionary is missing");
        assert!(note.en.contains("missing-dict"), "{}", note.en);
        assert!(search.is_match("かいぎ"));
        // Said once.
        assert!(migemo.search("kaigi", true).1.is_none());
    }

    /// How long a big pattern (like cmigemo's for a short query) takes to
    /// compile: `cargo test --release migemo_compile_bench -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "a benchmark, run with --release"]
    fn migemo_compile_bench() {
        for words in [1_000, 5_000, 20_000] {
            let pattern: Vec<String> = (0..words)
                .map(|i| {
                    let c = |k: u32| char::from_u32(0x4E00 + (i * 7 + k) % 20000).unwrap();
                    format!("{}{}{}", c(0), c(1), c(2))
                })
                .collect();
            let pattern = format!("(ka|か|カ|{})", pattern.join("|"));
            let start = Instant::now();
            let re = compile(&pattern);
            let took = start.elapsed();
            let names: Vec<String> = (0..5000).map(|i| format!("{i:04}_会議資料.pptx")).collect();
            let start = Instant::now();
            let found = re
                .as_ref()
                .map_or(0, |re| names.iter().filter(|n| re.is_match(n)).count());
            println!(
                "{words:6} words, {:7} bytes: compiled {} in {took:?}, 5000 names in {:?} ({found} found)",
                pattern.len(),
                re.is_some(),
                start.elapsed()
            );
        }
    }

    /// `cargo test --release migemo_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "a benchmark, run with --release"]
    fn migemo_bench() {
        let ascii: Vec<String> = (0..5000)
            .map(|i| format!("report_{i:04}_final.txt"))
            .collect();
        let japanese: Vec<String> = (0..5000)
            .map(|i| format!("{i:04}_かいぎしりょう_コンピューター.pptx"))
            .collect();
        for (label, names) in [("ascii", &ascii), ("japanese", &japanese)] {
            for query in ["k", "ka", "kai", "kaigx", "zzzz"] {
                let search = Search::kana(query);
                let start = Instant::now();
                let found = names.iter().filter(|n| search.is_match(n)).count();
                let plain_start = Instant::now();
                let plain = Search::plain(query);
                let _ = names.iter().filter(|n| plain.is_match(n)).count();
                println!(
                    "{label:8} {query:6} migemo {:?} plain {:?} ({found} found)",
                    plain_start - start,
                    plain_start.elapsed()
                );
            }
        }
    }
}
