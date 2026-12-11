//! Proleptic-Gregorian civil date/time helpers and the constant masks used by
//! the recurrence engine. Everything here mirrors the CPython `datetime` and
//! `calendar` semantics that `dateutil.rrule` relies on.

use std::sync::LazyLock;

pub const MAX_YEAR: i64 = 9999;

/// Wall-clock datetime with no timezone. `Ord` is chronological for valid dates,
/// which is exactly how naive Python datetimes compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Civil {
    pub y: i32,
    pub mo: u8,
    pub d: u8,
    pub h: u8,
    pub mi: u8,
    pub s: u8,
    pub us: u32,
}

impl Civil {
    pub fn date(y: i32, mo: u8, d: u8) -> Civil {
        Civil {
            y,
            mo,
            d,
            h: 0,
            mi: 0,
            s: 0,
            us: 0,
        }
    }

    /// Add whole seconds, rolling the calendar as needed.
    pub fn add_seconds(self, secs: i64) -> Civil {
        let base = days_from_civil(self.y as i64, self.mo as u32, self.d as u32) * 86_400
            + (self.h as i64) * 3600
            + (self.mi as i64) * 60
            + self.s as i64
            + secs;
        let days = base.div_euclid(86_400);
        let rem = base.rem_euclid(86_400);
        let (y, mo, d) = civil_from_days(days);
        Civil {
            y: y as i32,
            mo: mo as u8,
            d: d as u8,
            h: (rem / 3600) as u8,
            mi: ((rem % 3600) / 60) as u8,
            s: (rem % 60) as u8,
            us: self.us,
        }
    }
}

pub fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn month_len(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m as i64 + 9) % 12; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Python's `date.toordinal()` (0001-01-01 == 1).
pub fn py_ordinal(y: i64, m: u32, d: u32) -> i64 {
    days_from_civil(y, m, d) + 719_163
}

pub fn from_py_ordinal(o: i64) -> (i64, u32, u32) {
    civil_from_days(o - 719_163)
}

/// Python weekday, Monday == 0.
pub fn weekday_mon0(y: i64, m: u32, d: u32) -> i64 {
    (days_from_civil(y, m, d) + 3).rem_euclid(7)
}

pub fn gcd(mut a: i64, mut b: i64) -> i64 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

/// GM Arts / Claus Tondering Easter algorithm (dateutil.easter, Western method).
pub fn easter_date(year: i64) -> (i64, u32, u32) {
    let y = year;
    let g = y % 19;
    let c = y / 100;
    let h = (c - c / 4 - (8 * c + 13) / 25 + 19 * g + 15) % 30;
    let i = h - (h / 28) * (1 - (h / 28) * (29 / (h + 1)) * ((21 - g) / 11));
    let j = (y + y / 4 + i + 2 - c + c / 4) % 7;
    let p = i - j;
    let d = 1 + (p + 27 + (p + 6) / 40) % 31;
    let m = 3 + (p + 26) / 30;
    (y, m as u32, d as u32)
}

// --- constant masks -------------------------------------------------------
// Every mask is 7 days longer than a year to handle cross-year weekly periods.

fn build_m366() -> Vec<i64> {
    let mut v = Vec::with_capacity(373);
    for (m, len) in [
        (1, 31),
        (2, 29),
        (3, 31),
        (4, 30),
        (5, 31),
        (6, 30),
        (7, 31),
        (8, 31),
        (9, 30),
        (10, 31),
        (11, 30),
        (12, 31),
    ] {
        for _ in 0..len {
            v.push(m);
        }
    }
    for _ in 0..7 {
        v.push(1);
    }
    v
}

fn build_mday366() -> Vec<i64> {
    let mut v = Vec::with_capacity(373);
    for (_, len) in [
        (1, 31),
        (2, 29),
        (3, 31),
        (4, 30),
        (5, 31),
        (6, 30),
        (7, 31),
        (8, 31),
        (9, 30),
        (10, 31),
        (11, 30),
        (12, 31),
    ] {
        for d in 1..=len {
            v.push(d);
        }
    }
    for d in 1..=7 {
        v.push(d);
    }
    v
}

fn build_nmday366() -> Vec<i64> {
    let mut v = Vec::with_capacity(373);
    for len in [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        for d in -len..=-1 {
            v.push(d as i64);
        }
    }
    for d in -31..=-25 {
        v.push(d as i64);
    }
    v
}

pub static M366MASK: LazyLock<Vec<i64>> = LazyLock::new(build_m366);
pub static M365MASK: LazyLock<Vec<i64>> = LazyLock::new(|| {
    let mut v = M366MASK.clone();
    v.remove(59);
    v
});
pub static MDAY366MASK: LazyLock<Vec<i64>> = LazyLock::new(build_mday366);
pub static MDAY365MASK: LazyLock<Vec<i64>> = LazyLock::new(|| {
    let mut v = MDAY366MASK.clone();
    v.remove(59);
    v
});
pub static NMDAY366MASK: LazyLock<Vec<i64>> = LazyLock::new(build_nmday366);
pub static NMDAY365MASK: LazyLock<Vec<i64>> = LazyLock::new(|| {
    let mut v = NMDAY366MASK.clone();
    v.remove(31);
    v
});

pub const M366RANGE: [usize; 13] = [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366];
pub const M365RANGE: [usize; 13] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365];

pub static WDAYMASK: LazyLock<Vec<i64>> = LazyLock::new(|| {
    let mut v = Vec::with_capacity(385);
    for _ in 0..55 {
        v.extend_from_slice(&[0, 1, 2, 3, 4, 5, 6]);
    }
    v
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_days() {
        for &(y, m, d) in &[(1, 1, 1), (1970, 1, 1), (2024, 2, 29), (9999, 12, 31)] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d));
        }
        assert_eq!(py_ordinal(1970, 1, 1), 719_163);
        assert_eq!(weekday_mon0(1970, 1, 1), 3); // Thursday
    }

    #[test]
    fn masks_match() {
        assert_eq!(M366MASK.len(), 373);
        assert_eq!(M365MASK.len(), 372);
        assert_eq!(M365MASK[59], 3); // March 1 after removing Feb 29
        assert_eq!(NMDAY365MASK.len(), 372);
    }
}
