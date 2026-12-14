// SPDX-License-Identifier: GPL-3.0-or-later
//! hexdump — display file contents in hex/decimal/octal/ascii
//! (util-linux hexdump-compatible, BSD format-string engine).
//!
//! Faithful port of util-linux text-utils/hexdump-{parse,display,conv}.c:
//! -e/-f format specs (count/size "fmt" units), preset layouts -b/-c/-C/-d/-o/-x,
//! identical-block suppression, end-address trailer, -n/-s/-v.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

// ------------------------------------------------------------------
// Format model
// ------------------------------------------------------------------

/// Print-unit flag kinds.
#[allow(missing_docs)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrFlags {
    Address,
    Bpad,
    C,
    Char,
    Dbl,
    Int,
    P,
    Str,
    Text,
    U,
    UInt,
}

/// One print unit: optional literal prefix + one conversion spec.
#[derive(Debug, Clone)]
pub struct Pr {
    /// conversion kind
    pub flags: PrFlags,
    /// input bytes consumed per print
    pub bcnt: usize,
    /// rendered format: literal text + printf conversion spec
    pub fmt: String,
    /// byte index of the conversion character inside `fmt`
    /// (runtime-swapped for %_c/%_u between 'c'/'s'/'x')
    pub cpos: usize,
    /// last whitespace byte in fmt (nospace handling)
    pub nospace: Option<usize>,
}

/// Format unit (one reps/bcnt "fmt" triple).
#[derive(Debug, Clone)]
pub struct Fu {
    /// repetition count
    pub reps: usize,
    /// explicit /N byte count
    pub bcnt_explicit: Option<usize>,
    /// derived total bytes per rep (sum of pr bcnts, or explicit)
    pub bcnt: usize,
    /// raw format string (consumed by rewrite_rules)
    pub fmt: String,
    /// contains %_A → endfu
    pub ignore: bool,
    /// explicit repetition count given
    pub setrep: bool,
    /// print units
    pub prlist: Vec<Pr>,
}

/// One format spec (a list of format units).
#[derive(Debug, Clone)]
pub struct Fs {
    /// format units
    pub fus: Vec<Fu>,
    /// block_size() result for this fs
    pub bcnt: usize,
}

/// Errors from format parsing.
#[derive(Debug, thiserror::Error)]
pub enum HexError {
    /// Malformed format specification.
    #[error("bad format {{{}}}", .0)]
    BadFormat(String),
    /// Unknown conversion character (C prints "%" + the spec fragment).
    #[error("bad conversion character %{0}")]
    BadConv(String),
    /// Conversion used with an invalid byte count.
    #[error("bad byte count for conversion character {0}")]
    BadCnt(String),
    /// %s without precision or byte count.
    #[error("%s requires a precision or a byte count")]
    BadSfmt,
    /// Byte count with multiple conversions.
    #[error("byte count with multiple conversion characters")]
    MultiConv,
    /// -f file could not be opened (err() during arg parse).
    #[error("can't read {path}: {err}")]
    CantRead {
        /// file path
        path: String,
        /// strerror text
        err: String,
    },
}

/// hexdump configuration + parsed format specs.
#[derive(Debug, Default)]
pub struct Hexdump {
    /// parsed format specs (one Fs per -e/-f/preset unit)
    pub fs: Vec<Fs>,
    /// -n: max input bytes (None = unlimited)
    pub length: Option<u64>,
    /// -s: bytes to skip (handled by caller per file)
    pub skip: u64,
    /// -v: disable identical-block suppression
    pub no_squeeze: bool,
    /// rewrite_rules already applied (idempotence guard)
    pub rewritten: bool,
}

// ------------------------------------------------------------------
// -e/-f format spec parsing (add_fmt)
// ------------------------------------------------------------------

fn escape_fmt(s: &mut String) {
    let b = s.as_bytes().to_vec();
    let mut out = String::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            if i + 1 >= b.len() {
                break; // trailing backslash: C stores NUL here, fmt ends
            }
            i += 1;
            match b[i] {
                b'a' => out.push('\x07'),
                b'b' => out.push('\x08'),
                b'f' => out.push('\x0c'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'v' => out.push('\x0b'),
                c => out.push(c as char),
            }
            i += 1;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    *s = out;
}

fn skip_space(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn next_number(b: &[u8], i: usize) -> Option<(i64, usize)> {
    let mut v: i64 = 0;
    let mut any = false;
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((b[j] - b'0') as i64);
        any = true;
        j += 1;
    }
    if any {
        Some((v, j))
    } else {
        None
    }
}

/// Parse one format spec (an -e argument or one -f line) into an Fs.
pub fn add_fmt(spec: &str, hex: &mut Hexdump) -> Result<(), HexError> {
    let b = spec.as_bytes();
    let mut i = 0;
    let mut fus = Vec::new();
    loop {
        i = skip_space(b, i);
        if i >= b.len() {
            break;
        }
        let mut fu = Fu {
            reps: 1,
            bcnt_explicit: None,
            bcnt: 0,
            fmt: String::new(),
            ignore: false,
            setrep: false,
            prlist: Vec::new(),
        };
        // leading digits → repetition count
        if b[i].is_ascii_digit() {
            match next_number(b, i) {
                Some((v, ni)) => {
                    fu.reps = v.max(0) as usize;
                    i = ni;
                    if i >= b.len() || (!(b[i] as char).is_ascii_whitespace() && b[i] != b'/') {
                        return Err(HexError::BadFormat(spec.to_string()));
                    }
                    fu.setrep = true;
                    i = skip_space(b, i + 1);
                }
                None => return Err(HexError::BadFormat(spec.to_string())),
            }
        }
        // optional slash separator
        if i < b.len() && b[i] == b'/' {
            i = skip_space(b, i + 1);
        }
        // byte count
        if i < b.len() && b[i].is_ascii_digit() {
            match next_number(b, i) {
                Some((v, ni)) => {
                    if ni >= b.len() || !(b[ni] as char).is_ascii_whitespace() {
                        return Err(HexError::BadFormat(spec.to_string()));
                    }
                    fu.bcnt_explicit = Some(v.max(0) as usize);
                    i = skip_space(b, ni + 1);
                }
                None => return Err(HexError::BadFormat(spec.to_string())),
            }
        }
        // quoted format string
        if i >= b.len() || b[i] != b'"' {
            return Err(HexError::BadFormat(spec.to_string()));
        }
        i += 1;
        let start = i;
        while i < b.len() && b[i] != b'"' {
            i += 1;
        }
        if i >= b.len() {
            return Err(HexError::BadFormat(spec.to_string()));
        }
        let mut fmt = String::from_utf8_lossy(&b[start..i]).into_owned();
        escape_fmt(&mut fmt);
        fu.fmt = fmt;
        i += 1;
        fus.push(fu);
    }
    hex.fs.push(Fs { fus, bcnt: 0 });
    Ok(())
}

/// Load format specs from a file (one per line; blank/# lines skipped).
/// Mirrors addfile(): fopen failure is fatal; read errors end input.
pub fn addfile(path: &str, hex: &mut Hexdump) -> Result<(), HexError> {
    use std::io::BufRead;
    let f = std::fs::File::open(path).map_err(|e| HexError::CantRead {
        path: path.to_string(),
        err: e.to_string(),
    })?;
    let mut r = std::io::BufReader::new(f);
    loop {
        let mut buf = Vec::new();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if buf.last() == Some(&b'\n') {
                    buf.pop();
                }
                let t = buf;
                // skip leading whitespace like C's isspace loop
                let mut k = 0;
                while k < t.len() && matches!(t[k], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
                    k += 1;
                }
                if k >= t.len() || t[k] == b'#' {
                    continue;
                }
                let line = String::from_utf8_lossy(&t[k..]).into_owned();
                add_fmt(&line, hex)?;
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------
// block_size / rewrite_rules
// ------------------------------------------------------------------

const SPEC_FULL: &str = ".#-+ 0123456789"; // includes '.'
const SPEC_NOT_DOT: &str = "#-+ 0123456789"; // spec+1 in C

fn in_spec_full(c: u8) -> bool {
    SPEC_FULL.contains(c as char)
}
fn in_spec_not_dot(c: u8) -> bool {
    SPEC_NOT_DOT.contains(c as char)
}

/// block_size(): data bytes consumed per repetition of this fs.
pub fn block_size(fs: &Fs) -> Result<usize, HexError> {
    let mut cursize = 0usize;
    for fu in &fs.fus {
        if let Some(bc) = fu.bcnt_explicit.filter(|&b| b != 0) {
            cursize += bc * fu.reps;
            continue;
        }
        let mut bcnt = 0usize;
        let mut prec = 0usize;
        let fb = fu.fmt.as_bytes();
        let mut i = 0;
        while i < fb.len() {
            if fb[i] != b'%' {
                i += 1;
                continue;
            }
            i += 1;
            while i < fb.len() && in_spec_not_dot(fb[i]) {
                i += 1;
            }
            if i < fb.len() && fb[i] == b'.' {
                i += 1;
                if i < fb.len() && fb[i].is_ascii_digit() {
                    if let Some((v, ni)) = next_number(fb, i) {
                        prec = v.max(0) as usize;
                        i = ni;
                    }
                }
            }
            if i >= fb.len() {
                return Err(HexError::BadFormat(fu.fmt.clone()));
            }
            let c = fb[i] as char;
            match c {
                'd' | 'i' | 'o' | 'u' | 'x' | 'X' => bcnt += 4,
                'e' | 'f' | 'g' | 'E' | 'G' => bcnt += 8,
                's' => bcnt += prec,
                'c' => bcnt += 1,
                '_' if i + 1 < fb.len() && matches!(fb[i + 1] as char, 'c' | 'p' | 'u') => {
                    bcnt += 1;
                }
                _ => {}
            }
            i += 1;
        }
        cursize += bcnt * fu.reps;
    }
    Ok(cursize)
}

/// rewrite_rules(): expand each fu->fmt into prlist print units,
/// derive fu->bcnt, adjust last-fu reps to fill blocksize, set nospace.
pub fn rewrite_rules(hex: &mut Hexdump) -> Result<(), HexError> {
    if hex.rewritten {
        return Ok(());
    }
    // pass 1: block_size for every fs (may badfmt) before any rewrite
    for fs in hex.fs.iter_mut() {
        fs.bcnt = block_size(fs)?;
    }
    let blocksize = hex.fs.iter().map(|f| f.bcnt).max().unwrap_or(0);
    let mut endfu_set = false;
    for fsi in 0..hex.fs.len() {
        for fui in 0..hex.fs[fsi].fus.len() {
            let fu = &mut hex.fs[fsi].fus[fui];
            rewrite_fu(fu)?;
            if fu.bcnt_explicit.filter(|&b| b != 0).is_none() {
                fu.bcnt = fu.prlist.iter().map(|p| p.bcnt).sum();
            } else {
                fu.bcnt = fu.bcnt_explicit.unwrap();
            }
            if fu.ignore {
                endfu_set = true;
            }
        }
        // rep adjustment applies to LAST fu of the fs
        let fs_bcnt = hex.fs[fsi].bcnt;
        if let Some(last_fu) = hex.fs[fsi].fus.last_mut() {
            if fs_bcnt < blocksize && !last_fu.setrep && last_fu.bcnt > 0 {
                last_fu.reps += (blocksize - fs_bcnt) / last_fu.bcnt;
            }
        }
        // nospace: C's loop leaves p2 = &last_char iff the last char of
        // the last pr's fmt is whitespace — only then is nospace set.
        for fu in hex.fs[fsi].fus.iter_mut() {
            if fu.reps > 1 {
                if let Some(pr) = fu.prlist.last_mut() {
                    if let Some(&last) = pr.fmt.as_bytes().last() {
                        if last.is_ascii_whitespace() {
                            pr.nospace = Some(pr.fmt.len() - 1);
                        }
                    }
                }
            }
        }
    }
    let _ = endfu_set;
    hex.rewritten = true;
    Ok(())
}

fn rewrite_fu(fu: &mut Fu) -> Result<(), HexError> {
    fu.prlist.clear();
    let fb = fu.fmt.clone().into_bytes();
    let mut i = 0usize; // fmtp: start of unconsumed region
    let mut nconv = 0usize;
    // C's fu->bcnt is the explicit /N count; 0 means "unspecified".
    let bcnt_exp = fu.bcnt_explicit.filter(|&b| b != 0);
    while i < fb.len() {
        // find next '%'
        let mut p1 = i;
        while p1 < fb.len() && fb[p1] != b'%' {
            p1 += 1;
        }
        if p1 >= fb.len() {
            let text = String::from_utf8_lossy(&fb[i..]).into_owned();
            if !text.is_empty() {
                fu.prlist.push(Pr {
                    flags: PrFlags::Text,
                    bcnt: 0,
                    fmt: text,
                    cpos: 0,
                    nospace: None,
                });
            }
            break;
        }
        // conversion char position
        let mut q = p1 + 1;
        let mut prec_seen: Option<usize> = None;
        if bcnt_exp.is_some() {
            // skip using FULL spec (includes '.')
            while q < fb.len() && in_spec_full(fb[q]) {
                q += 1;
            }
        } else {
            while q < fb.len() && in_spec_not_dot(fb[q]) {
                q += 1;
            }
            if q < fb.len() && fb[q] == b'.' {
                q += 1;
                if q < fb.len() && fb[q].is_ascii_digit() {
                    if let Some((v, ni)) = next_number(&fb, q) {
                        prec_seen = Some(v.max(0) as usize);
                        q = ni;
                    }
                }
            }
        }
        if q >= fb.len() {
            return Err(HexError::BadFormat(
                String::from_utf8_lossy(&fb).into_owned(),
            ));
        }
        let cs_pos = q;
        let cs_ch = fb[cs_pos] as char;
        let mut p2 = cs_pos + 1;

        let mut pr = Pr {
            flags: PrFlags::Text,
            bcnt: 0,
            fmt: String::new(),
            cpos: 0,
            nospace: None,
        };
        let spec_part = &fb[p1..cs_pos];
        let lit = &fb[i..p1];

        let cs: String;
        match cs_ch {
            'c' => {
                pr.flags = PrFlags::Char;
                pr.bcnt = match bcnt_exp {
                    None | Some(1) => 1,
                    Some(_) => return Err(HexError::BadCnt("c".into())),
                };
                cs = "c".into();
            }
            'd' | 'i' => {
                pr.flags = PrFlags::Int;
                pr.bcnt = int_bcnt(bcnt_exp, cs_ch)?;
                cs = format!("ll{}", cs_ch);
            }
            'o' | 'u' | 'x' | 'X' => {
                pr.flags = PrFlags::UInt;
                pr.bcnt = int_bcnt(bcnt_exp, cs_ch)?;
                cs = format!("ll{}", cs_ch);
            }
            'e' | 'f' | 'g' | 'E' | 'G' => {
                pr.flags = PrFlags::Dbl;
                pr.bcnt = match bcnt_exp {
                    None => 8,
                    Some(4) | Some(8) => bcnt_exp.unwrap(),
                    Some(_) => return Err(HexError::BadCnt(cs_ch.to_string())),
                };
                cs = cs_ch.to_string();
            }
            's' => {
                pr.flags = PrFlags::Str;
                pr.bcnt = match bcnt_exp {
                    Some(b) => b,
                    None => match prec_seen {
                        Some(p) => p,
                        None => return Err(HexError::BadSfmt),
                    },
                };
                cs = "s".into();
            }
            '_' => {
                if cs_pos + 1 >= fb.len() {
                    return Err(HexError::BadConv("_".into()));
                }
                let sub = fb[cs_pos + 1] as char;
                match sub {
                    'A' | 'a' => {
                        pr.flags = PrFlags::Address;
                        pr.bcnt = 0;
                        // need p1[2] in "dox"; C's first_letter is
                        // strchr() which matches '\0' — a missing radix
                        // at end-of-format is silently accepted (conv '\0',
                        // prints nothing). A present non-dox char errors.
                        if cs_pos + 2 >= fb.len() {
                            cs = "ll".into();
                            p2 = fb.len();
                        } else {
                            let r = fb[cs_pos + 2] as char;
                            if !matches!(r, 'd' | 'o' | 'x') {
                                return Err(HexError::BadConv(format!("_{}{}", sub, r)));
                            }
                            cs = format!("ll{}", r);
                            p2 = cs_pos + 3;
                        }
                        if sub == 'A' {
                            fu.ignore = true;
                        }
                    }
                    'c' | 'p' | 'u' => {
                        pr.flags = match sub {
                            'c' => PrFlags::C,
                            'p' => PrFlags::P,
                            _ => PrFlags::U,
                        };
                        pr.bcnt = match bcnt_exp {
                            None | Some(1) => 1,
                            Some(_) => {
                                return Err(HexError::BadCnt(format!("_{}", sub)));
                            }
                        };
                        cs = if sub == 'p' { "c".into() } else { "_".into() };
                        p2 = cs_pos + 2;
                    }
                    _ => {
                        return Err(HexError::BadConv(format!("_{}", sub)));
                    }
                }
            }
            _ => return Err(HexError::BadConv(cs_ch.to_string())),
        }

        // _L[..] color spec: skip to LAST ']' (strrchr); colors only emit
        // with -L/--color which we treat as plain output.
        if p2 < fb.len() && fb[p2] == b'_' && p2 + 1 < fb.len() && fb[p2 + 1] == b'L' {
            match fb[p2..].iter().rposition(|&c| c == b']') {
                Some(close) => p2 += close + 1,
                None => return Err(HexError::BadConv("_L".into())),
            }
        }

        // pr->fmt = literal + spec_part + cs
        let mut fmt = String::new();
        fmt.push_str(&String::from_utf8_lossy(lit));
        fmt.push_str(&String::from_utf8_lossy(spec_part));
        fmt.push_str(&cs);
        pr.fmt = fmt;
        pr.cpos = lit.len() + spec_part.len() + cs.len() - 1;

        // explicit byte count allows only one conversion (addresses exempt)
        if bcnt_exp.is_some() && !matches!(pr.flags, PrFlags::Address) && nconv > 0 {
            return Err(HexError::MultiConv);
        }
        if bcnt_exp.is_some() && !matches!(pr.flags, PrFlags::Address) {
            nconv += 1;
        }
        fu.prlist.push(pr);
        i = p2;
    }
    Ok(())
}

fn int_bcnt(bcnt_exp: Option<usize>, conv: char) -> Result<usize, HexError> {
    match bcnt_exp {
        None => Ok(4),
        Some(1) | Some(2) | Some(4) | Some(8) => Ok(bcnt_exp.unwrap()),
        Some(_) => Err(HexError::BadCnt(conv.to_string())),
    }
}

// ------------------------------------------------------------------
// Display engine
// ------------------------------------------------------------------

/// Identical-block suppression state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VFlag {
    /// nothing printed yet
    First,
    /// inside a run of identical blocks
    Dup,
    /// last block differed
    Wait,
    /// -v: print everything
    All,
}

fn byte_at(buf: &[u8], i: usize) -> u8 {
    *buf.get(i).unwrap_or(&0)
}
fn bytes4(buf: &[u8], i: usize) -> [u8; 4] {
    [
        byte_at(buf, i),
        byte_at(buf, i + 1),
        byte_at(buf, i + 2),
        byte_at(buf, i + 3),
    ]
}

// ------------------------------------------------------------------
// Conversion helpers (hexdump-conv.c) — byte-oriented
// ------------------------------------------------------------------

/// Payload produced by %_c/%_u conversions.
enum ConvOut {
    /// printed via %s (escape names, octal escapes)
    Str(Vec<u8>),
    /// printed via %c (raw byte)
    Byte(u8),
    /// printed via %x (raw byte value as integer)
    Num(u64),
}

fn conv_c_val(c: u8) -> (char, ConvOut) {
    let esc: Option<&[u8]> = match c {
        0 => Some(b"\\0"),
        7 => Some(b"\\a"),
        8 => Some(b"\\b"),
        12 => Some(b"\\f"),
        b'\n' => Some(b"\\n"),
        b'\r' => Some(b"\\r"),
        b'\t' => Some(b"\\t"),
        11 => Some(b"\\v"),
        _ => None,
    };
    if let Some(s) = esc {
        ('s', ConvOut::Str(s.to_vec()))
    } else if c.is_ascii_graphic() || c == b' ' {
        ('c', ConvOut::Byte(c))
    } else {
        ('s', ConvOut::Str(format!("{:03o}", c).into_bytes()))
    }
}

fn conv_u_val(c: u8) -> (char, ConvOut) {
    const NAMES: [&[u8]; 32] = [
        b"nul", b"soh", b"stx", b"etx", b"eot", b"enq", b"ack", b"bel", b"bs", b"ht", b"lf", b"vt",
        b"ff", b"cr", b"so", b"si", b"dle", b"dc1", b"dc2", b"dc3", b"dc4", b"nak", b"syn", b"etb",
        b"can", b"em", b"sub", b"esc", b"fs", b"gs", b"rs", b"us",
    ];
    if c <= 0x1f {
        ('s', ConvOut::Str(NAMES[c as usize].to_vec()))
    } else if c == 0x7f {
        ('s', ConvOut::Str(b"del".to_vec()))
    } else if c.is_ascii_graphic() || c == b' ' {
        ('c', ConvOut::Byte(c))
    } else {
        ('x', ConvOut::Num(c as u64))
    }
}

/// Conversion value for a print unit.
enum PrVal {
    Addr(u64),
    Str(Vec<u8>),
    Byte(u8),
    I64(i64),
    U64(u64),
    F64(f64),
}

fn conv_value(pr: &Pr, buf: &[u8], bp: usize) -> PrVal {
    match pr.flags {
        PrFlags::Char | PrFlags::P => {
            let c = byte_at(buf, bp);
            let c = if pr.flags == PrFlags::P && !(c.is_ascii_graphic() || c == b' ') {
                b'.'
            } else {
                c
            };
            PrVal::Byte(c)
        }
        PrFlags::Int => match pr.bcnt {
            1 => PrVal::I64(byte_at(buf, bp) as i8 as i64),
            2 => PrVal::I64(i16::from_le_bytes([byte_at(buf, bp), byte_at(buf, bp + 1)]) as i64),
            4 => PrVal::I64(i32::from_le_bytes(bytes4(buf, bp)) as i64),
            _ => {
                let b8: [u8; 8] = std::array::from_fn(|k| byte_at(buf, bp + k));
                PrVal::I64(i64::from_le_bytes(b8))
            }
        },
        PrFlags::UInt => match pr.bcnt {
            1 => PrVal::U64(byte_at(buf, bp) as u64),
            2 => PrVal::U64(u16::from_le_bytes([byte_at(buf, bp), byte_at(buf, bp + 1)]) as u64),
            4 => PrVal::U64(u32::from_le_bytes(bytes4(buf, bp)) as u64),
            _ => {
                let b8: [u8; 8] = std::array::from_fn(|k| byte_at(buf, bp + k));
                PrVal::U64(u64::from_le_bytes(b8))
            }
        },
        PrFlags::Str => {
            // printf %s reads until NUL; cap at end of block buffer
            let avail = buf.len().saturating_sub(bp);
            let n = buf[bp..bp + avail]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(avail);
            PrVal::Str(buf[bp..bp + n].to_vec())
        }
        PrFlags::Dbl => {
            if pr.bcnt == 4 {
                PrVal::F64(f32::from_le_bytes(bytes4(buf, bp)) as f64)
            } else {
                let b8: [u8; 8] = std::array::from_fn(|k| byte_at(buf, bp + k));
                PrVal::F64(f64::from_le_bytes(b8))
            }
        }
        _ => PrVal::U64(0),
    }
}

fn render_pr(
    pr: &Pr,
    buf: &[u8],
    bp: usize,
    addr: u64,
    eaddress: Option<u64>,
    is_last_rep: bool,
    out: &mut Vec<u8>,
) {
    // past-end blank padding (bpad)
    if let Some(ea) = eaddress {
        if addr >= ea && !matches!(pr.flags, PrFlags::Text | PrFlags::Bpad) {
            let s = bpad_fmt(&pr.fmt, pr.cpos);
            let rendered = mini_printf(&s, PrVal::Str(Vec::new()));
            out.extend_from_slice(&rendered);
            return;
        }
    }
    // nospace: last rep of a multi-rep fu drops the last whitespace char
    let fmt_owned;
    let fmt: &str = if is_last_rep {
        if let Some(sp) = pr.nospace {
            fmt_owned = pr.fmt[..sp].to_string();
            &fmt_owned
        } else {
            &pr.fmt
        }
    } else {
        &pr.fmt
    };
    match pr.flags {
        PrFlags::Text => out.extend_from_slice(fmt.as_bytes()),
        PrFlags::Address => {
            let s = mini_printf(fmt, PrVal::Addr(addr));
            out.extend_from_slice(&s);
        }
        PrFlags::Bpad => {
            let s = mini_printf(fmt, PrVal::Str(Vec::new()));
            out.extend_from_slice(&s);
        }
        PrFlags::C | PrFlags::U => {
            let c = byte_at(buf, bp);
            let (kind, payload) = if pr.flags == PrFlags::C {
                conv_c_val(c)
            } else {
                conv_u_val(c)
            };
            let val = match payload {
                ConvOut::Str(v) => PrVal::Str(v),
                ConvOut::Byte(b) => PrVal::Byte(b),
                ConvOut::Num(n) => PrVal::U64(n),
            };
            // swap the conversion char at cpos
            let mut fb = fmt.as_bytes().to_vec();
            if pr.cpos < fb.len() {
                fb[pr.cpos] = kind as u8;
            }
            let f2 = String::from_utf8_lossy(&fb).into_owned();
            let rendered = mini_printf(&f2, val);
            out.extend_from_slice(&rendered);
        }
        _ => {
            let val = conv_value(pr, buf, bp);
            let rendered = mini_printf(fmt, val);
            out.extend_from_slice(&rendered);
        }
    }
}

/// State carried across get() calls (display driver).
pub struct DumpState {
    /// suppression state (First/Dup/Wait/All)
    pub vflag: VFlag,
    /// current input address (octal-printed by %_a/%_A)
    pub address: u64,
    /// previous block for dedup
    pub prev: Vec<u8>,
    /// whether prev holds a real block
    pub have_prev: bool,
    /// end-of-data address (set by last partial block)
    pub eaddress: Option<u64>,
}

impl Default for DumpState {
    fn default() -> Self {
        DumpState {
            vflag: VFlag::First,
            address: 0,
            prev: Vec::new(),
            have_prev: false,
            eaddress: None,
        }
    }
}

/// Process one input stream; state persists across calls.
pub fn dump_chunk(
    hex: &mut Hexdump,
    data: &[u8],
    state: &mut DumpState,
    out: &mut Vec<u8>,
) -> Result<(), HexError> {
    if hex.fs.is_empty() {
        return Ok(());
    }
    rewrite_rules(hex)?;
    let blocksize = hex.fs.iter().map(|f| f.bcnt).max().unwrap_or(0);
    if hex.no_squeeze {
        state.vflag = VFlag::All;
    }
    let limit = hex.length.unwrap_or(u64::MAX).min(data.len() as u64) as usize;
    let mut idx = 0usize;
    if blocksize > 0 {
        loop {
            if idx >= limit {
                break;
            }
            let end = (idx + blocksize).min(limit);
            let chunk = &data[idx..end];
            let full = chunk.len() == blocksize;
            let mut buf = chunk.to_vec();
            if !full {
                buf.resize(blocksize, 0);
            }
            let eaddress = if full {
                None
            } else {
                let ea = state.address + chunk.len() as u64;
                state.eaddress = Some(ea);
                Some(ea)
            };

            // identical-block suppression (full blocks only)
            if full && state.vflag != VFlag::All {
                if state.have_prev && state.prev == buf {
                    if state.vflag == VFlag::Wait {
                        out.extend_from_slice(b"*\n");
                    }
                    state.vflag = VFlag::Dup;
                    state.address += blocksize as u64;
                    idx += blocksize;
                    continue;
                }
                state.vflag = VFlag::Wait;
            }
            state.prev = buf.clone();
            state.have_prev = true;

            for fs in &hex.fs {
                let mut bp = 0usize;
                let mut addr = state.address;
                for fu in &fs.fus {
                    if fu.ignore {
                        break;
                    }
                    for rep in 0..fu.reps {
                        let last_rep = rep + 1 == fu.reps;
                        for pr in &fu.prlist {
                            render_pr(pr, &buf, bp, addr, eaddress, last_rep, out);
                            addr += pr.bcnt as u64;
                            bp += pr.bcnt;
                        }
                    }
                }
            }
            state.address += blocksize as u64;
            idx += blocksize;
            if !full {
                break;
            }
        }
    }

    // endfu: the LAST fu containing %_A prints the end address
    let mut endfu: Option<&Fu> = None;
    for fs in &hex.fs {
        for fu in &fs.fus {
            if fu.ignore {
                endfu = Some(fu);
            }
        }
    }
    if let Some(fu) = endfu {
        // C: if (!eaddress) { if (!address) return; eaddress = address; }
        let show = state.eaddress.is_some() || state.address != 0;
        if show {
            let addr = state.eaddress.unwrap_or(state.address);
            for pr in &fu.prlist {
                match pr.flags {
                    PrFlags::Address => {
                        let s = mini_printf(&pr.fmt, PrVal::Addr(addr));
                        out.extend_from_slice(&s);
                    }
                    PrFlags::Text => out.extend_from_slice(pr.fmt.as_bytes()),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

/// Convenience: dump an in-memory buffer completely.
pub fn dump(data: &[u8], hex: &mut Hexdump) -> Result<Vec<u8>, HexError> {
    let mut state = DumpState::default();
    let mut out = Vec::new();
    dump_chunk(hex, data, &mut state, &mut out)?;
    Ok(out)
}

// ------------------------------------------------------------------
// printf subset — byte-oriented output
// ------------------------------------------------------------------

fn bpad_fmt(fmt: &str, cpos: usize) -> String {
    // C bpad(): keep fmt, delete flag chars " -0+#" right after '%',
    // and set the conversion char (tracked via cpos) to 's'.
    let b = fmt.as_bytes();
    if let Some(pct) = b.iter().position(|&c| c == b'%') {
        let mut i = pct + 1;
        while i < b.len() && matches!(b[i], b' ' | b'-' | b'0' | b'+' | b'#') {
            i += 1;
        }
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&b[..=pct]);
        for (k, &ch) in b[i..].iter().enumerate() {
            if i + k == cpos {
                out.push(b's');
            } else {
                out.push(ch);
            }
        }
        return String::from_utf8_lossy(&out).into_owned();
    }
    fmt.to_string()
}

fn mini_printf(fmt: &str, val: PrVal) -> Vec<u8> {
    let b = fmt.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            let start = i;
            while i < b.len() && b[i] != b'%' {
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        i += 1;
        if i < b.len() && b[i] == b'%' {
            out.push(b'%');
            i += 1;
            continue;
        }
        let mut minus = false;
        let mut plus = false;
        let mut space_f = false;
        let mut zero = false;
        let mut hash = false;
        loop {
            match b.get(i) {
                Some(b'-') => minus = true,
                Some(b'+') => plus = true,
                Some(b' ') => space_f = true,
                Some(b'0') => zero = true,
                Some(b'#') => hash = true,
                _ => break,
            }
            i += 1;
        }
        let mut width = 0usize;
        while i < b.len() && b[i].is_ascii_digit() {
            width = width
                .saturating_mul(10)
                .saturating_add((b[i] - b'0') as usize);
            i += 1;
        }
        let mut prec: Option<usize> = None;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            let mut p = 0usize;
            while i < b.len() && b[i].is_ascii_digit() {
                p = p.saturating_mul(10).saturating_add((b[i] - b'0') as usize);
                i += 1;
            }
            prec = Some(p);
        }
        while i < b.len() && b[i] == b'l' {
            i += 1;
        }
        if i >= b.len() {
            // glibc: a format ending mid-spec discards ALL output
            return Vec::new();
        }
        let conv = b[i] as char;
        i += 1;
        out.extend_from_slice(&format_one(
            conv, width, prec, minus, plus, space_f, zero, hash, &val,
        ));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn format_one(
    conv: char,
    width: usize,
    prec: Option<usize>,
    minus: bool,
    plus: bool,
    space_f: bool,
    zero: bool,
    hash: bool,
    val: &PrVal,
) -> Vec<u8> {
    let body: Vec<u8> = match conv {
        'd' | 'i' => {
            let v = match val {
                PrVal::I64(x) => *x,
                PrVal::U64(x) => *x as i64,
                PrVal::Addr(x) => *x as i64,
                _ => 0,
            };
            if prec == Some(0) && v == 0 {
                return pad_body(Vec::new(), width, minus, zero, conv, prec);
            }
            let neg = v < 0;
            let digits = v.unsigned_abs().to_string();
            let min_d = prec.unwrap_or(0);
            let d = if digits.len() < min_d {
                "0".repeat(min_d - digits.len()) + &digits
            } else {
                digits
            };
            let sign = if neg {
                "-"
            } else if plus {
                "+"
            } else if space_f {
                " "
            } else {
                ""
            };
            format!("{}{}", sign, d).into_bytes()
        }
        'o' | 'u' | 'x' | 'X' => {
            let v = match val {
                PrVal::U64(x) => *x,
                PrVal::I64(x) => *x as u64,
                PrVal::Addr(x) => *x,
                _ => 0,
            };
            if prec == Some(0) && v == 0 {
                // %#.0o of 0 still yields "0"
                let empty = if hash && conv == 'o' {
                    b"0".to_vec()
                } else {
                    Vec::new()
                };
                return pad_body(empty, width, minus, zero, conv, prec);
            }
            let mut s = match conv {
                'o' => format!("{:o}", v),
                'u' => v.to_string(),
                'x' => format!("{:x}", v),
                _ => format!("{:X}", v),
            };
            if let Some(p) = prec {
                while s.len() < p {
                    s.insert(0, '0');
                }
            }
            if hash && v != 0 {
                s = match conv {
                    'o' => format!("0{}", s),
                    'x' => format!("0x{}", s),
                    'X' => format!("0X{}", s),
                    _ => s,
                };
            }
            s.into_bytes()
        }
        'c' => match val {
            PrVal::Byte(c) => vec![*c],
            PrVal::Str(s) => s.first().copied().into_iter().collect(),
            _ => Vec::new(),
        },
        's' => {
            let mut t = match val {
                PrVal::Str(s) => s.clone(),
                _ => Vec::new(),
            };
            if let Some(p) = prec {
                t.truncate(p);
            }
            t
        }
        'e' | 'E' | 'f' | 'g' | 'G' => {
            let v = match val {
                PrVal::F64(x) => *x,
                _ => 0.0,
            };
            let p = prec.unwrap_or(6);
            c_float(conv, p, v, hash, plus, space_f).into_bytes()
        }
        _ => Vec::new(),
    };
    pad_body(body, width, minus, zero, conv, prec)
}

#[allow(clippy::too_many_arguments)]
fn pad_body(
    body: Vec<u8>,
    width: usize,
    minus: bool,
    zero: bool,
    conv: char,
    prec: Option<usize>,
) -> Vec<u8> {
    let blen = body.len();
    if blen >= width {
        return body;
    }
    let pad = width - blen;
    // '0' flag: ignored for c/s always, and for integer conversions when
    // a precision is given (C11 7.21.6.1).
    let int_conv = matches!(conv, 'd' | 'i' | 'o' | 'u' | 'x' | 'X');
    let zero_ok = zero && !matches!(conv, 'c' | 's') && !(int_conv && prec.is_some());
    if minus {
        let mut o = body;
        o.extend(std::iter::repeat(b' ').take(pad));
        o
    } else if zero_ok {
        // zero-pad after any sign
        let (sign, rest) = if body.first() == Some(&b'-')
            || body.first() == Some(&b'+')
            || body.first() == Some(&b' ')
        {
            (vec![body[0]], &body[1..])
        } else {
            (Vec::new(), &body[..])
        };
        let mut o = sign;
        o.extend(std::iter::repeat(b'0').take(pad));
        o.extend_from_slice(rest);
        o
    } else {
        let mut o = vec![b' '; pad];
        o.extend_from_slice(&body);
        o
    }
}

/// C-printf-style floating point formatting.
fn c_float(conv: char, prec: usize, v: f64, hash: bool, plus: bool, space_f: bool) -> String {
    let sign_of = |neg: bool| -> &'static str {
        if neg {
            "-"
        } else if plus {
            "+"
        } else if space_f {
            " "
        } else {
            ""
        }
    };
    if v.is_nan() {
        let s = if conv.is_uppercase() { "NAN" } else { "nan" };
        return format!("{}{}", sign_of(v.is_sign_negative()), s);
    }
    if v.is_infinite() {
        let body = if conv.is_uppercase() {
            if v.is_sign_negative() {
                "-INF"
            } else {
                "INF"
            }
        } else if v.is_sign_negative() {
            "-inf"
        } else {
            "inf"
        };
        if !body.starts_with('-') {
            let sg = sign_of(false);
            if !sg.is_empty() {
                return format!("{}{}", sg, body);
            }
        }
        return body.to_string();
    }
    let mut s = match conv {
        'f' => format!("{:.*}", prec, v),
        'e' | 'E' => fmt_e(v, prec, conv == 'E', hash),
        'g' | 'G' => fmt_g(v, prec, conv == 'G', hash),
        _ => String::new(),
    };
    if hash && !matches!(conv, 'g' | 'G') {
        // '#' keeps the decimal point even at precision 0
        let epos = s.find(['e', 'E']).unwrap_or(s.len());
        if !s[..epos].contains('.') {
            s.insert(epos, '.');
        }
    }
    // apply '+'/' ' sign flags (Rust already emitted '-' for negatives)
    if !s.starts_with('-') {
        let sg = sign_of(false);
        if !sg.is_empty() {
            s = format!("{}{}", sg, s);
        }
    }
    s
}

fn fmt_e(v: f64, prec: usize, upper: bool, hash: bool) -> String {
    // Rust "{:.*e}" → "d.ddde±X" without '+'/zero-pad; fix exponent
    let mut s = format!("{:.*e}", prec, v);
    if let Some(epos) = s.find('e') {
        let mant = s[..epos].to_string();
        let exp: i32 = s[epos + 1..].parse().unwrap_or(0);
        let esign = if exp < 0 { '-' } else { '+' };
        let e = format!("{}{:02}", esign, exp.abs());
        let c = if upper { 'E' } else { 'e' };
        s = format!("{}{}{}", mant, c, e);
    }
    if hash && prec == 0 {
        let epos = s.find(['e', 'E']).unwrap_or(s.len());
        if !s[..epos].contains('.') {
            s.insert(epos, '.');
        }
    }
    s
}

fn fmt_g(v: f64, prec: usize, upper: bool, hash: bool) -> String {
    // C %g: P = max(prec,1); style e if X < -4 or X >= P else f,
    // then strip trailing zeros (unless #).
    let p = prec.max(1);
    if v == 0.0 {
        return if hash {
            format!("{:.*}", p - 1, 0.0_f64)
        } else {
            "0".to_string()
        };
    }
    // determine decimal exponent X as %e with precision P-1 would give
    let es = fmt_e(v, p - 1, false, false);
    let x: i32 = es[es.find('e').unwrap() + 1..].parse().unwrap_or(0);
    let mut s = if x < -4 || x >= p as i32 {
        // e style, precision P-1
        let mut t = fmt_e(v, p - 1, upper, hash);
        if !hash {
            t = strip_zeros_e(&t);
        }
        t
    } else {
        // f style, precision P-1-X
        let fp = (p as i32 - 1 - x).max(0) as usize;
        let mut t = format!("{:.*}", fp, v);
        if !hash {
            t = strip_zeros_f(&t);
        }
        if upper {
            // %G only differs in exponent letter; f-style has none
        }
        t
    };
    if upper {
        s = s.to_uppercase();
    }
    s
}

fn strip_zeros_e(s: &str) -> String {
    // strip trailing zeros in mantissa, then trailing '.'
    if let Some(epos) = s.find(['e', 'E']) {
        let (m, e) = s.split_at(epos);
        let mut m = m.to_string();
        if m.contains('.') {
            while m.ends_with('0') {
                m.pop();
            }
            if m.ends_with('.') {
                m.pop();
            }
        }
        format!("{}{}", m, e)
    } else {
        s.to_string()
    }
}

fn strip_zeros_f(s: &str) -> String {
    let mut t = s.to_string();
    if t.contains('.') {
        while t.ends_with('0') {
            t.pop();
        }
        if t.ends_with('.') {
            t.pop();
        }
    }
    t
}

// ------------------------------------------------------------------
// Presets (util-linux hexdump.c parse_args)
// ------------------------------------------------------------------

const HEX_OFFT: &str = "\"%07.7_Ax\\n\"";

/// Add preset formats for -b/-c/-C/-d/-o/-x.
pub fn add_preset(hex: &mut Hexdump, preset: char) -> Result<(), HexError> {
    match preset {
        'b' => {
            add_fmt(HEX_OFFT, hex)?;
            add_fmt("\"%07.7_ax \" 16/1 \"%03o \" \"\\n\"", hex)?;
        }
        'c' => {
            add_fmt(HEX_OFFT, hex)?;
            add_fmt("\"%07.7_ax \" 16/1 \"%3_c \" \"\\n\"", hex)?;
        }
        'C' => {
            add_fmt("\"%08.8_Ax\\n\"", hex)?;
            add_fmt("\"%08.8_ax  \" 8/1 \"%02x \" \"  \" 8/1 \"%02x \" ", hex)?;
            add_fmt("\"  |\" 16/1 \"%_p\" \"|\\n\"", hex)?;
        }
        'd' => {
            add_fmt(HEX_OFFT, hex)?;
            add_fmt("\"%07.7_ax \" 8/2 \"  %05u \" \"\\n\"", hex)?;
        }
        'o' => {
            add_fmt(HEX_OFFT, hex)?;
            add_fmt("\"%07.7_ax \" 8/2 \" %06o \" \"\\n\"", hex)?;
        }
        'x' => {
            add_fmt(HEX_OFFT, hex)?;
            add_fmt("\"%07.7_ax \" 8/2 \"   %04x \" \"\\n\"", hex)?;
        }
        _ => {}
    }
    Ok(())
}

/// Default format when nothing else was specified.
pub fn add_default(hex: &mut Hexdump) -> Result<(), HexError> {
    if hex.fs.is_empty() {
        add_fmt(HEX_OFFT, hex)?;
        add_fmt("\"%07.7_ax \" 8/2 \"%04x \" \"\\n\"", hex)?;
    }
    Ok(())
}
