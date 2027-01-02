#![forbid(unsafe_code)]

// SPDX-License-Identifier: GPL-3.0-or-later
//! hexdump — display file contents in hex/decimal/octal/ascii
//! (util-linux hexdump-compatible CLI).

use sigmaos_hexdump_lib::{
    add_default, add_fmt, add_preset, addfile, dump_chunk, rewrite_rules, DumpState, Hexdump,
};
use std::io::{Read, Seek, SeekFrom, Write};

const USAGE: &str = "
Usage:
 hexdump [options] <file>...

Display file contents in hexadecimal, decimal, octal, or ascii.

Options:
 -b, --one-byte-octal      one-byte octal display
 -c, --one-byte-char       one-byte character display
 -C, --canonical           canonical hex+ASCII display
 -d, --two-bytes-decimal   two-byte decimal display
 -o, --two-bytes-octal     two-byte octal display
 -x, --two-bytes-hex       two-byte hexadecimal display
 -L, --color[=<mode>]      interpret color formatting specifiers
                             colors are enabled by default
 -e, --format <format>     format string to be used for displaying data
 -f, --format-file <file>  file that contains format strings
 -n, --length <length>     interpret only length bytes of input
 -s, --skip <offset>       skip offset bytes from the beginning
 -v, --no-squeezing        output identical lines

 -h, --help                display this help
 -V, --version             display version

Arguments:
 <length> and <offset> arguments may be followed by the suffixes for
   GiB, TiB, PiB, EiB, ZiB, and YiB (the \"iB\" is optional)

For more details see hexdump(1).
";

const VERSION: &str = "hexdump from SigmaOS 0.1.0\n";

fn prog() -> String {
    std::env::args_os()
        .next()
        .and_then(|a| {
            std::path::Path::new(&a)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "hexdump".into())
}

fn tryhelp() -> String {
    format!("Try '{} --help' for more information.", prog())
}

fn err_exit(msg: &str) -> ! {
    eprintln!("{}: {}", prog(), msg);
    eprintln!("{}", tryhelp());
    std::process::exit(1);
}

fn fail(msg: &str) -> ! {
    eprintln!("{}: {}", prog(), msg);
    std::process::exit(1);
}

// ------------------------------------------------------------------
// strtosize() port (util-linux lib/strutils.c parse_size)
// ------------------------------------------------------------------

#[derive(Debug)]
#[allow(clippy::upper_case_acronyms)] // mirrors errno constant names
enum SizeErr {
    EINVAL,
    ERANGE,
}

fn errno_text(e: &SizeErr) -> &'static str {
    match e {
        SizeErr::EINVAL => "Invalid argument",
        SizeErr::ERANGE => "Numerical result out of range",
    }
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// strtoumax base 0: optional ws/+, 0x hex, 0 octal, else decimal.
/// Returns (value, end_index, range_error).
fn strtoumax0(s: &str) -> (u128, usize, bool) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && is_space(b[i]) {
        i += 1;
    }
    if i < b.len() && b[i] == b'+' {
        i += 1;
    }
    let start_digits = i;
    let mut base = 10u32;
    if i + 1 < b.len() && b[i] == b'0' {
        match b[i + 1] {
            b'x' | b'X' => {
                base = 16;
                i += 2;
            }
            b'0'..=b'9' => {
                // octal: "08" parses just "0", '8' becomes suffix -> EINVAL
                base = 8;
            }
            _ => {}
        }
    }
    let ds = i;
    let mut v: u128 = 0;
    let mut any = false;
    let mut overflow = false;
    while i < b.len() {
        let d = match (b[i] as char).to_digit(base) {
            Some(d) => d as u128,
            None => break,
        };
        any = true;
        v = v.saturating_mul(base as u128).saturating_add(d);
        if v > u64::MAX as u128 {
            overflow = true;
        }
        i += 1;
    }
    if !any {
        // strtoumax may still consume a lone "0x" prefix? no: needs digits
        // C strtoumax returns 0, end=str
        return (0, start_digits, false);
    }
    let _ = ds;
    (v, i, overflow)
}

fn do_scale(x: u128, base: u128, pwr: u32) -> Result<u128, SizeErr> {
    let mut r = x;
    for _ in 0..pwr {
        r = r.checked_mul(base).ok_or(SizeErr::ERANGE)?;
    }
    Ok(r)
}

/// Faithful port of util-linux parse_size() used by strtosize().
fn parse_size(s: &str) -> Result<u64, SizeErr> {
    let b = s.as_bytes();
    if b.is_empty() {
        return Err(SizeErr::EINVAL);
    }
    // reject leading '-' after whitespace
    let mut p = 0;
    while p < b.len() && is_space(b[p]) {
        p += 1;
    }
    if p < b.len() && b[p] == b'-' {
        return Err(SizeErr::EINVAL);
    }
    let (x, end, of) = strtoumax0(s);
    if of {
        return Err(SizeErr::ERANGE);
    }
    // strtoumax consumed nothing -> EINVAL
    // (end == position after ws/sign; compare with digit start)
    {
        // recompute whether any digits were consumed: strtoumax0 returns
        // end==start_digits when none; detect via a marker — simpler:
        // check that at least one digit char was consumed.
        let bs = s.as_bytes();
        let mut j = 0;
        while j < bs.len() && is_space(bs[j]) {
            j += 1;
        }
        if j < bs.len() && bs[j] == b'+' {
            j += 1;
        }
        let ds = j;
        if end <= ds {
            return Err(SizeErr::EINVAL);
        }
    }
    if x > u64::MAX as u128 {
        return Err(SizeErr::ERANGE);
    }
    if end >= b.len() {
        return Ok(x as u64);
    }
    // suffix parsing; p = index into s
    let mut base: u128 = 1024;
    let pb = b[end];
    let p1 = b.get(end + 1).copied();
    let p2 = b.get(end + 2).copied();
    let p3 = b.get(end + 3).copied();
    // XB / Xb -> base 1000 ; XiB / Xib -> base 1024
    let mut consumed_frac = false;
    let mut frac: u128 = 0;
    let mut frac_zeros = 0usize;
    let mut check_at = end;
    loop {
        let q1 = b.get(check_at + 1).copied();
        let q2 = b.get(check_at + 2).copied();
        let q3 = b.get(check_at + 3).copied();
        if q1 == Some(b'i') && matches!(q2, Some(b'B') | Some(b'b')) && q3.is_none() {
            base = 1024;
            // letter at check_at
        } else if matches!(q1, Some(b'B') | Some(b'b')) && q2.is_none() {
            base = 1000;
        } else if q1.is_some() {
            // try decimal fraction ".DDD" then re-check suffix
            if !consumed_frac && b[check_at] == b'.' {
                let mut f = check_at + 1;
                while f < b.len() && b[f] == b'0' {
                    frac_zeros += 1;
                    f += 1;
                }
                if f < b.len() && b[f].is_ascii_digit() {
                    let (fv, fe, fof) = strtoumax0(&s[f..]);
                    if fof {
                        return Err(SizeErr::ERANGE);
                    }
                    if fe == 0 {
                        return Err(SizeErr::EINVAL);
                    }
                    frac = fv;
                    check_at = f + fe;
                    consumed_frac = true;
                    continue; // re-check suffix at new position
                } else {
                    // '.' with no digits -> end points at '.'? C: end=p (the '.')
                    return Err(SizeErr::EINVAL);
                }
            }
            return Err(SizeErr::EINVAL);
        }
        break;
    }
    let _ = (p1, p2, p3, frac_zeros, fs_unused());
    // suffix letter must be K,M,G,T,P,E,Z,Y (either case)
    let letter = b[check_at];
    let pwr = match letter.to_ascii_uppercase() {
        b'K' => 1u32,
        b'M' => 2,
        b'G' => 3,
        b'T' => 4,
        b'P' => 5,
        b'E' => 6,
        b'Z' => 7,
        b'Y' => 8,
        _ => return Err(SizeErr::EINVAL),
    };
    let _ = pb;
    // scale integer part
    let mut xv = do_scale(x, base, pwr)?;
    if xv > u64::MAX as u128 {
        return Err(SizeErr::ERANGE);
    }
    // fraction contribution: x += frac_base / (frac_div / seg) per digit
    if frac != 0 && pwr != 0 {
        let mut frac_base: u128 = 1;
        frac_base = do_scale(frac_base, base, pwr)?;
        let mut frac_div: u128 = 10;
        let mut frac_poz: u128 = 1;
        let mut fr = frac;
        // reduce frac while frac_div < frac
        while frac_div < fr {
            if frac_div <= u128::MAX / 10 {
                frac_div *= 10;
            } else {
                fr /= 10;
            }
        }
        // frac_zeros: multiply frac_div by 10 per leading zero (or reduce)
        for _ in 0..frac_zeros {
            if frac_div <= u128::MAX / 10 {
                frac_div *= 10;
            } else {
                fr /= 10;
            }
        }
        loop {
            let seg = fr % 10;
            let seg_div = frac_div / frac_poz;
            fr /= 10;
            frac_poz *= 10;
            if seg != 0 && seg_div / seg != 0 {
                xv = xv.saturating_add(frac_base / (seg_div / seg));
            }
            if fr == 0 {
                break;
            }
        }
    }
    if xv > u64::MAX as u128 {
        return Err(SizeErr::ERANGE);
    }
    Ok(xv as u64)
}

fn fs_unused() {}

fn parse_size_or_die(what: &str, arg: &str) -> u64 {
    match parse_size(arg) {
        Ok(v) => v,
        Err(e) => fail(&format!(
            "failed to parse {}: '{}': {}",
            what,
            arg,
            errno_text(&e)
        )),
    }
}

// ------------------------------------------------------------------
// Options
// ------------------------------------------------------------------

struct Opts {
    hex: Hexdump,
    files: Vec<String>,
}

const LONGOPTS: &[(&str, char, bool)] = &[
    // (name, short, takes_arg) — 'L' takes an OPTIONAL arg (attached only)
    ("one-byte-octal", 'b', false),
    ("one-byte-char", 'c', false),
    ("canonical", 'C', false),
    ("two-bytes-decimal", 'd', false),
    ("two-bytes-octal", 'o', false),
    ("two-bytes-hex", 'x', false),
    ("format", 'e', true),
    ("format-file", 'f', true),
    ("color", 'L', true),
    ("length", 'n', true),
    ("skip", 's', true),
    ("no-squeezing", 'v', false),
    ("help", 'h', false),
    ("version", 'V', false),
];

fn resolve_long(name: &str) -> Option<&'static (&'static str, char, bool)> {
    let mut found: Option<&(&'static str, char, bool)> = None;
    for o in LONGOPTS {
        if o.0 == name {
            return Some(o);
        }
        if o.0.starts_with(name) {
            if found.is_some() {
                return None; // ambiguous
            }
            found = Some(o);
        }
    }
    found
}

fn colormode_or_die(arg: &str) {
    // strip leading '=' like colormode_or_err
    let p = arg.strip_prefix('=').unwrap_or(arg);
    if !matches!(p.to_ascii_lowercase().as_str(), "auto" | "never" | "always") {
        fail(&format!("unsupported color mode: '{}'", p));
    }
}

fn parse_args(args: &[String]) -> Opts {
    let mut o = Opts {
        hex: Hexdump::default(),
        files: Vec::new(),
    };
    let mut i = 0;
    let mut end_opts = false;
    while i < args.len() {
        let a = &args[i];
        if end_opts || !a.starts_with('-') || a == "-" {
            o.files.push(a.clone());
            i += 1;
            continue;
        }
        if a == "--" {
            end_opts = true;
            i += 1;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (lname, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let name = lname;
            let opt = match resolve_long(name) {
                Some(x) => *x,
                None => err_exit(&format!("unrecognized option '--{}'", name)),
            };
            if opt.1 == 'L' {
                // optional argument: only via =
                if let Some(v) = attached {
                    colormode_or_die(&v);
                }
                i += 1;
                continue;
            }
            let val = if opt.2 {
                match attached {
                    Some(v) => Some(v),
                    None => {
                        i += 1;
                        if i >= args.len() {
                            err_exit(&format!("option '--{}' requires an argument", opt.0));
                        }
                        Some(args[i].clone())
                    }
                }
            } else {
                if attached.is_some() {
                    err_exit(&format!("option '--{}' doesn't allow an argument", opt.0));
                }
                None
            };
            apply_opt(&mut o, opt.1, val.as_deref());
            i += 1;
            continue;
        }
        // short options, possibly clustered; arg may be attached
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            let spec = LONGOPTS.iter().find(|o| o.1 == c);
            let (_name, takes_arg) = match spec {
                Some(o) => (o.0, o.2),
                None => err_exit(&format!("invalid option -- '{}'", c)),
            };
            if c == 'L' {
                // optional arg: only attached text counts
                let attached: String = chars[j + 1..].iter().collect();
                if !attached.is_empty() {
                    colormode_or_die(&attached);
                }
                j = chars.len();
                continue;
            }
            if c == 'h' {
                print!("{}", USAGE);
                std::process::exit(0);
            }
            if c == 'V' {
                print!("{}", VERSION);
                std::process::exit(0);
            }
            if takes_arg {
                let val = if j + 1 < chars.len() {
                    chars[j + 1..].iter().collect::<String>()
                } else {
                    i += 1;
                    if i >= args.len() {
                        err_exit(&format!("option requires an argument -- '{}'", c));
                    }
                    args[i].clone()
                };
                apply_opt(&mut o, c, Some(&val));
                j = chars.len();
            } else {
                apply_opt(&mut o, c, None);
                j += 1;
            }
        }
        i += 1;
    }
    o
}

fn apply_opt(o: &mut Opts, c: char, val: Option<&str>) {
    match c {
        'b' | 'c' | 'C' | 'd' | 'o' | 'x' => {
            if let Err(e) = add_preset(&mut o.hex, c) {
                fail(&e.to_string());
            }
        }
        'e' => {
            let v = val.unwrap_or("");
            if let Err(e) = add_fmt(v, &mut o.hex) {
                fail(&e.to_string());
            }
        }
        'f' => {
            let v = val.unwrap_or("");
            if let Err(e) = addfile(v, &mut o.hex) {
                fail(&e.to_string());
            }
        }
        'n' => {
            let v = val.unwrap_or("");
            o.hex.length = Some(parse_size_or_die("length", v));
        }
        's' => {
            let v = val.unwrap_or("");
            o.hex.skip = parse_size_or_die("offset", v);
        }
        'v' => o.hex.no_squeeze = true,
        _ => {}
    }
}

// ------------------------------------------------------------------
// Input phase — mirrors next()/doskip()/get() file handling
// ------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = parse_args(&args);
    let progname = prog();
    let is_hd = progname == "hd";
    let mut hex = opts.hex;

    if hex.fs.is_empty() {
        let r = if is_hd {
            add_preset(&mut hex, 'C')
        } else {
            add_default(&mut hex)
        };
        if let Err(e) = r {
            fail(&e.to_string());
        }
    }
    // C order: block_size for all fs, then rewrite_rules — all before
    // any file is opened.
    if let Err(e) = rewrite_rules(&mut hex) {
        fail(&e.to_string());
    }

    // -n 0: get() returns NULL before next() ever runs — no files are
    // opened, no skip is applied, address stays 0.
    let process_input = hex.length != Some(0);

    let mut stream: Vec<u8> = Vec::new();
    let mut open_failed = false;
    let mut address = 0u64; // doskip-applied offset
    let mut skip_remaining = hex.skip;

    if process_input {
        let mut any_open_ok = false;
        let mut stdin_valid = true; // freopen failure "closes" stdin

        for path in &opts.files {
            match std::fs::File::open(path) {
                Ok(mut f) => {
                    any_open_ok = true;
                    stdin_valid = true;
                    // doskip()
                    if skip_remaining > 0 {
                        let size = f.metadata().ok().map(|m| m.len());
                        let is_reg = f.metadata().ok().map(|m| m.is_file()).unwrap_or(false);
                        if is_reg {
                            if let Some(sz) = size {
                                if skip_remaining > sz {
                                    // skip carries to next file
                                    address += sz;
                                    skip_remaining -= sz;
                                    continue; // file never read
                                }
                            }
                        }
                        // fseek path: works on any seekable fd
                        match f.seek(SeekFrom::Start(skip_remaining)) {
                            Ok(_) => {
                                address += skip_remaining;
                                skip_remaining = 0;
                            }
                            Err(e) => {
                                fail(&format!("{}: {}", path, seek_errno(&e)));
                            }
                        }
                    }
                    let mut d = Vec::new();
                    match f.read_to_end(&mut d) {
                        Ok(_) => stream.extend_from_slice(&d),
                        Err(e) => {
                            // fread error: warn only, exitval unchanged
                            eprintln!("{}: {}: {}", progname, path, e);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("{}: {}: {}", progname, path, e);
                    open_failed = true;
                    stdin_valid = false;
                }
            }
        }

        if opts.files.is_empty() || !any_open_ok {
            // stdin fallback (done==0 path in next()): only reached when
            // no freopen ever succeeded — i.e. zero file args, or every
            // file arg failed.
            if skip_remaining > 0 {
                // doskip("stdin", statok=0): fseek on stdin
                if !stdin_valid {
                    // fseek on closed stream -> EBADF
                    fail("stdin: Bad file descriptor");
                }
                match stdin_seek(skip_remaining) {
                    Ok(()) => {
                        address += skip_remaining;
                    }
                    Err(msg) => fail(&format!("stdin: {}", msg)),
                }
            }
            if !stdin_valid {
                // get() sees fileno(stdin)==-1
                eprintln!("{}: all input file arguments failed", progname);
            } else {
                let mut d = Vec::new();
                if let Ok(mut sf) = std::fs::File::open("/dev/stdin") {
                    let _ = sf.read_to_end(&mut d);
                } else if std::io::stdin().read_to_end(&mut d).is_ok() {
                    // /dev/stdin unavailable; read fd 0 directly
                } else {
                    d.clear();
                }
                stream.extend_from_slice(&d);
            }
        }
        // if any_open_ok: stdin is never read after file args (done==1)
    }

    let mut state = DumpState {
        address,
        ..DumpState::default()
    };
    let mut out: Vec<u8> = Vec::new();
    if let Err(e) = dump_chunk(&mut hex, &stream, &mut state, &mut out) {
        fail(&e.to_string());
    }
    let mut stdout = std::io::stdout().lock();
    if stdout.write_all(&out).is_err() {
        std::process::exit(1);
    }
    if open_failed {
        std::process::exit(1);
    }
}

fn seek_errno(e: &std::io::Error) -> String {
    // Linux errno: ESPIPE=29, EBADF=9
    match e.raw_os_error() {
        Some(29) => "Illegal seek".to_string(),
        Some(9) => "Bad file descriptor".to_string(),
        _ => e.to_string(),
    }
}

fn stdin_seek(off: u64) -> Result<(), String> {
    // fseek(stdin, off, SEEK_SET) on fd 0 via /dev/stdin (shared offset)
    let mut f = std::fs::File::open("/dev/stdin").map_err(|e| seek_errno(&e))?;
    f.seek(SeekFrom::Start(off))
        .map(|_| ())
        .map_err(|e| seek_errno(&e))
}
