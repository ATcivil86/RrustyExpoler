//! Excel's number format codes: one number through a code such as `#,##0.00` or `yyyy-mm-dd`.
//! Ported from Flick's office.cpp (FormatNumber), so a spreadsheet cell reads as Excel shows it.

/// The code of a built-in format id (the ones a file does not spell out).
pub(super) fn builtin(id: usize) -> String {
    // 14 and 22 follow the system's short date, like Excel
    fn short_date() -> &'static str {
        static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        S.get_or_init(|| {
            use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SSHORTDATE};
            let mut w = [0u16; 80];
            let n = unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_SSHORTDATE, Some(&mut w)) };
            // Windows: M month, m minute
            let s = String::from_utf16_lossy(&w[..(n.max(1) - 1) as usize]).replace('M', "m");
            if s.is_empty() { "m/d/yyyy".into() } else { s }
        })
    }
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 | 37 => "#,##0_);(#,##0)",
        6 | 38 => "#,##0_);[Red](#,##0)",
        7 | 39 => "#,##0.00_);(#,##0.00)",
        8 | 40 => "#,##0.00_);[Red](#,##0.00)",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        14 => short_date(),
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => return format!("{} h:mm", short_date()),
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_(\"$\"* #,##0_);_(\"$\"* (#,##0);_(\"$\"* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_(\"$\"* #,##0.00_);_(\"$\"* (#,##0.00);_(\"$\"* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
    .to_string()
}

/// C's `%.{p}G`.
fn fmt_g(v: f64, p: usize) -> String {
    let e = format!("{:.*e}", p - 1, v);
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let strip = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if exp < -4 || exp >= p as i32 {
        format!("{}E{}{:02}", strip(mant), if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        strip(&format!("{:.*}", (p as i32 - 1 - exp).max(0) as usize, v))
    }
}

/// Excel's General: at most 11 characters, scientific past that.
pub(super) fn general(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return if v == 0.0 { "0".into() } else { "########".into() };
    }
    let mut s = String::new();
    for p in (1..=11).rev() {
        s = fmt_g(v.abs(), p);
        if s.len() <= 11 {
            break;
        }
    }
    if v < 0.0 { format!("-{s}") } else { s }
}

/// Days since 1899-12-30 -> (y, m, d) (Hinnant's civil_from_days) with Excel's 1900-02-29 (serial 60).
fn civil(mut days: i64) -> (i64, i64, i64) {
    if days == 60 || days == 0 {
        return if days == 60 { (1900, 2, 29) } else { (1900, 1, 0) };
    }
    if days < 60 {
        days += 1; // before the phantom leap day Excel's serials are one day ahead
    }
    let z = days - 25569 + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[derive(PartialEq, Clone, Copy)]
enum K {
    Lit,
    Num,
    Date,
    General,
}

fn starts_ci(f: &[char], k: usize, what: &str) -> bool {
    what.chars().enumerate().all(|(i, w)| f.get(k + i).is_some_and(|c| c.eq_ignore_ascii_case(&w)))
}

/// One number through a format code: sections pos;neg;zero, digits 0 # ?, grouping and scaling
/// commas, %, E+, literals ("..", \x, _x, [$€-407]), General, and dates/times (y m d h s AM/PM
/// [h], serial days).
/// shortcut: literals between digit placeholders ("000-0000"), fractions (# ?/?), [Red] and
/// conditions are dropped or put after the number; add when such files show up.
pub(super) fn format_number(mut v: f64, code: &str, d1904: bool) -> String {
    let cs: Vec<char> = code.chars().collect();
    let mut sec: Vec<&[char]> = Vec::new();
    let (mut k, mut start) = (0, 0);
    while k <= cs.len() {
        if k == cs.len() || cs[k] == ';' {
            sec.push(&cs[start..k]);
            start = k + 1;
        } else if cs[k] == '"' {
            k = cs[k + 1..].iter().position(|&c| c == '"').map_or(cs.len() - 1, |p| k + 1 + p);
        } else if matches!(cs[k], '\\' | '_' | '*') {
            k = (k + 1).min(cs.len() - 1);
        }
        k += 1;
    }
    let mut minus = v < 0.0;
    let mut f = sec[0];
    if sec.len() >= 2 && v < 0.0 {
        f = sec[1];
        minus = false;
        v = -v;
    } else if sec.len() >= 3 && v == 0.0 {
        f = sec[2];
    }
    // Tokens: literals as text, codes as their letters (lower case) or digit placeholders.
    let mut toks: Vec<(K, String)> = Vec::new();
    let (mut date, mut ampm, mut text) = (false, false, false);
    let mut pct = 0;
    fn lit(toks: &mut Vec<(K, String)>, s: &str) {
        match toks.last_mut() {
            Some((K::Lit, t)) => t.push_str(s),
            _ => toks.push((K::Lit, s.to_string())),
        }
    }
    let mut k = 0;
    while k < f.len() {
        let c = f[k];
        let lc = c.to_ascii_lowercase();
        if c == '"' {
            let e = f[k + 1..].iter().position(|&c| c == '"').map_or(f.len(), |p| k + 1 + p);
            lit(&mut toks, &f[k + 1..e].iter().collect::<String>());
            k = e;
        } else if c == '\\' && k + 1 < f.len() {
            k += 1;
            lit(&mut toks, &f[k].to_string());
        } else if c == '_' && k + 1 < f.len() {
            lit(&mut toks, " ");
            k += 1;
        } else if c == '*' {
            k += 1;
        } else if c == '[' {
            let e = f[k..].iter().position(|&c| c == ']').map_or(f.len(), |p| k + p);
            let inner = &f[(k + 1).min(e)..e];
            if inner.first() == Some(&'$') {
                // [$€-407]: the symbol
                let end = inner.iter().position(|&c| c == '-').unwrap_or(inner.len());
                lit(&mut toks, &inner[1..end.max(1)].iter().collect::<String>());
            } else if inner.first().is_some_and(|c| "hHmMsS".contains(*c)) && inner.iter().all(|c| *c == inner[0]) {
                toks.push((K::Date, format!("[{}]", inner[0].to_ascii_lowercase())));
                date = true;
            }
            k = e;
        } else if starts_ci(f, k, "general") {
            toks.push((K::General, String::new()));
            k += 6;
        } else if starts_ci(f, k, "am/pm") {
            toks.push((K::Date, if c == 'a' { "am" } else { "AM" }.into()));
            k += 4;
            ampm = true;
        } else if starts_ci(f, k, "a/p") {
            toks.push((K::Date, if c == 'a' { "ap" } else { "AP" }.into()));
            k += 2;
            ampm = true;
        } else if "ymdhs".contains(lc) {
            let mut e = k;
            while e < f.len() && f[e].to_ascii_lowercase() == lc {
                e += 1;
            }
            toks.push((K::Date, lc.to_string().repeat(e - k)));
            k = e - 1;
            date = true;
        } else if c == '%' {
            lit(&mut toks, "%");
            pct += 1;
        } else if "0#?.,".contains(c) || (matches!(c, 'E' | 'e') && matches!(f.get(k + 1), Some('+' | '-'))) {
            let last_date = toks.last().is_some_and(|t| t.0 == K::Date);
            if matches!(c, 'E' | 'e') {
                toks.push((K::Num, f[k..k + 2].iter().collect()));
                k += 1;
            } else if c == '.' && date && last_date {
                toks.push((K::Date, ".".into()));
            } else if date && c == '0' && last_date && toks.last().is_some_and(|t| t.1.starts_with('.')) {
                toks.last_mut().unwrap().1.push('0');
            } else if let Some((K::Num, s)) = toks.last_mut() {
                s.push(c);
            } else {
                toks.push((K::Num, c.to_string()));
            }
        } else if c == '@' {
            text = true;
        } else {
            lit(&mut toks, &c.to_string());
        }
        k += 1;
    }
    let mut out = String::new();
    if date {
        v += if d1904 { 1462.0 } else { 0.0 }; // the 1904 date system counts from 1904-01-01
        if !(0.0..=2958465.0).contains(&v) {
            return "########".into(); // NaN too
        }
        let frac = toks.iter().any(|t| t.0 == K::Date && t.1.starts_with('.'));
        let mut ms = (v * 86400000.0).round() as i64;
        if !frac {
            ms = (ms + 500) / 1000 * 1000;
        }
        let (days, secs) = (ms / 86400000, ms / 1000 % 86400);
        let (y, mo, d) = civil(days);
        const MONTH: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        const DAY: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
        let is_date = |j: usize| toks[j].0 == K::Date;
        for i in 0..toks.len() {
            let s = &toks[i].1;
            if !is_date(i) {
                out.push_str(s); // literals; number characters (an unquoted comma) as they are
                continue;
            }
            let n = s.len();
            let h = secs / 3600;
            let two = |n: usize, v: i64| if n >= 2 { format!("{v:02}") } else { v.to_string() };
            out.push_str(&match s.as_bytes()[0] {
                b'y' => {
                    if n <= 2 {
                        format!("{:02}", y % 100)
                    } else {
                        y.to_string()
                    }
                }
                b'm' => {
                    // minutes after an hour or before seconds, else month
                    let prev = (0..i).rev().find(|&j| is_date(j)).is_some_and(|j| toks[j].1.starts_with('h') || toks[j].1 == "[h]");
                    let next = (i + 1..toks.len()).find(|&j| is_date(j)).is_some_and(|j| toks[j].1.starts_with('s') || toks[j].1 == "[s]");
                    let name = MONTH[((mo + 11) % 12) as usize];
                    match n {
                        1 | 2 if prev || next => two(n, secs / 60 % 60),
                        1 | 2 => two(n, mo),
                        3 => name[..3].to_string(),
                        4 => name.to_string(),
                        _ => name[..1].to_string(),
                    }
                }
                b'd' => match n {
                    1 | 2 => two(n, d),
                    3 => DAY[((days + 6) % 7) as usize][..3].to_string(),
                    _ => DAY[((days + 6) % 7) as usize].to_string(),
                },
                b'h' => two(n, if ampm { (h + 11) % 12 + 1 } else { h }),
                b's' => two(n, secs % 60),
                b'[' => match s.as_bytes()[1] {
                    b'h' => ms / 3600000,
                    b'm' => ms / 60000,
                    _ => ms / 1000,
                }
                .to_string(),
                b'.' => {
                    let n = n.min(4);
                    format!(".{:0w$}", ms % 1000 / 10i64.pow(4 - n as u32), w = n - 1)
                }
                _ => match s.as_str() {
                    "AM" => if h < 12 { "AM" } else { "PM" },
                    "am" => if h < 12 { "am" } else { "pm" },
                    "AP" => if h < 12 { "A" } else { "P" },
                    _ => if h < 12 { "a" } else { "p" },
                }
                .to_string(),
            });
        }
        return out;
    }
    // Numbers: the placeholders as one pattern, the number written where it starts.
    let pat: Vec<char> = toks.iter().filter(|t| t.0 == K::Num).flat_map(|t| t.1.chars()).collect();
    let general_tok = toks.iter().any(|t| t.0 == K::General);
    if pat.is_empty() && !general_tok {
        // only literals (e.g. "-" for zero in accounting formats); "@" alone: General
        let out: String = toks.iter().map(|t| t.1.as_str()).collect();
        return if out.is_empty() && text { general(v) } else { out };
    }
    let mut x = v.abs() * 100f64.powi(pct);
    let e = pat.iter().position(|c| matches!(c, 'E' | 'e')).unwrap_or(pat.len());
    let dot = pat.iter().position(|&c| c == '.').unwrap_or(pat.len()).min(e);
    let mut ip: Vec<char> = pat[..dot].to_vec();
    let has_dot = dot < e;
    let mut fp: Vec<char> = if has_dot { pat[dot + 1..e].to_vec() } else { Vec::new() };
    // commas after the last digit: thousands
    let last = if has_dot { &mut fp } else { &mut ip };
    while last.last() == Some(&',') {
        x /= 1000.0;
        last.pop();
    }
    let group = ip.contains(&',');
    ip.retain(|&c| c != ',');
    fp.retain(|&c| c != ',');
    let num = if general_tok {
        general(x)
    } else {
        let mut exp = 0i32;
        if e < pat.len() && x != 0.0 {
            exp = x.log10().floor() as i32;
            if ip.len() > 1 && ip.contains(&'#') {
                exp = (exp as f64 / ip.len() as f64).floor() as i32 * ip.len() as i32;
            }
            x /= 10f64.powi(exp);
        }
        x *= 1.0 + 2f64.powi(-50); // decimal ties (0.125, 2.675) round up as Excel does, not to the binary value below
        let s = format!("{:.*}", fp.len().min(30), x);
        let (int, fr) = s.split_once('.').unwrap_or((&s, ""));
        let (mut int, mut fr): (String, Vec<char>) = (int.to_string(), fr.chars().collect());
        let zeros = ip.iter().filter(|&&c| c == '0').count();
        if int == "0" && zeros == 0 {
            int.clear();
        }
        if int.len() < zeros {
            int.insert_str(0, &"0".repeat(zeros - int.len()));
        }
        if group {
            let mut k = int.len() as i32 - 3;
            while k > 0 {
                int.insert(k as usize, ',');
                k -= 3;
            }
        }
        // # drops trailing zeros, ? pads
        let mut k = fr.len();
        while k > 0 && fp.get(k - 1).is_some_and(|&c| c != '0') && matches!(fr[k - 1], '0' | ' ') {
            k -= 1;
            if fp[k] == '?' {
                fr[k] = ' ';
            } else {
                fr.remove(k);
            }
        }
        let mut num = int;
        if !fp.is_empty() {
            num.push('.');
            num.extend(fr);
        }
        if e < pat.len() {
            let ep = pat.get(e + 2..).unwrap_or(&[]);
            let w = ep.iter().filter(|&&c| c == '0').count().max(1);
            num.push(pat[e]);
            num.push_str(if exp < 0 { "-" } else if pat.get(e + 1) == Some(&'+') { "+" } else { "" });
            num.push_str(&format!("{:0w$}", exp.abs()));
        }
        num
    };
    let mut placed = false;
    for t in &toks {
        if t.0 == K::Lit {
            out.push_str(&t.1);
        } else if !placed {
            out.push_str(&num);
            placed = true;
        }
    }
    if minus && (general_tok || num.chars().any(|c| ('1'..='9').contains(&c))) {
        out.insert(0, '-');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_number;

    /// Flick's own table (office.cpp, OfficeSelfTest).
    #[test]
    fn numbers_and_dates_as_excel_shows_them() {
        let cases: &[(f64, &str, &str)] = &[
            (0.1 + 0.2, "General", "0.3"),
            (1.0 / 3.0, "General", "0.333333333"),
            (123456789012.0, "General", "1.23457E+11"),
            (-12345678901.0, "General", "-12345678901"),
            (0.00001234, "General", "1.234E-05"),
            (0.875, "0.00", "0.88"),
            (0.125, "0.00", "0.13"),
            (1.0, "0.00", "1.00"),
            (1234567.891, "#,##0.00", "1,234,567.89"),
            (-5.0, "0", "-5"),
            (0.979, "0.0%", "97.9%"),
            (-1234.5, "$#,##0.00_);($#,##0.00)", "($1,234.50)"),
            (1234.5, "$#,##0.00_);($#,##0.00)", "$1,234.50 "),
            (0.000123, "0.00E+00", "1.23E-04"),
            (12345.0, "##0.0E+0", "12.3E+3"),
            (1.5, "0.0##", "1.5"),
            (1.5, "0.0??", "1.5  "),
            (0.0, "#,##0;-#,##0;\"zero\"", "zero"),
            (1234567.0, "#,##0,\"k\"", "1,235k"),
            (12.0, "[$€-407] 0", "€ 12"),
            (12.0, "General\" kg\"", "12 kg"),
            (12.0, "@", "12"),
            (46037.0, "yyyy\\-mm\\-dd", "2026-01-15"),
            (46037.75, "dddd, mmmm d, yyyy h:mm AM/PM", "Thursday, January 15, 2026 6:00 PM"),
            (46037.0, "d-mmm-yy", "15-Jan-26"),
            (0.5, "h:mm:ss", "12:00:00"),
            (1.5, "[h]:mm", "36:00"),
            (60.0, "yyyy-mm-dd", "1900-02-29"),
            (59.0, "yyyy-mm-dd", "1900-02-28"),
            (61.0, "yyyy-mm-dd", "1900-03-01"),
            (0.000694444, "mm:ss.0", "01:00.0"),
        ];
        for (v, code, want) in cases {
            assert_eq!(format_number(*v, code, false), *want, "{v} through {code}");
        }
        assert_eq!(format_number(0.0, "yyyy-mm-dd", true), "1904-01-01");
        // malformed input: no panic
        assert_eq!(format_number(f64::NAN, "dddd", false), "########");
        for code in ["", "\\", "\"", "[", "0.", "E+", "*", "_", ";;;", "[$", "0.0E+"] {
            format_number(1234.5, code, false);
            format_number(-0.0, code, false);
        }
    }

    /// A release build aborts on a panic, and both the code and the number come from the file.
    #[test]
    fn no_code_or_number_panics() {
        let alphabet: Vec<char> = "0#?.,%Ee+-;\"\\_*[]$@ymdhsAMPap/General €:() ".chars().collect();
        let values = [0.0, -0.0, 1234.5678, -1e-320, 1e308, -1e308, 2958465.9, 60.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MIN_POSITIVE];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..20_000 {
            let code: String = (0..next() % 24).map(|_| alphabet[next() % alphabet.len()]).collect();
            let v = values[next() % values.len()];
            format_number(v, &code, next() % 2 == 0);
        }
    }
}
