//! The recurrence engine. This is a direct translation of
//! `dateutil.rrule.rrule._iter` / `_iterinfo`, operating purely on [`Civil`]
//! wall-clock values.

use std::collections::VecDeque;

use crate::civil::*;

pub const FREQ_YEARLY: u8 = 0;
pub const FREQ_MONTHLY: u8 = 1;
pub const FREQ_WEEKLY: u8 = 2;
pub const FREQ_DAILY: u8 = 3;
pub const FREQ_HOURLY: u8 = 4;
pub const FREQ_MINUTELY: u8 = 5;
pub const FREQ_SECONDLY: u8 = 6;

pub const FREQNAMES: [&str; 7] = [
    "YEARLY", "MONTHLY", "WEEKLY", "DAILY", "HOURLY", "MINUTELY", "SECONDLY",
];

#[derive(Clone, Debug)]
pub struct Rule {
    pub dtstart: Civil,
    pub freq: u8,
    pub interval: i64,
    pub wkst: i64,
    pub count: Option<i64>,
    pub until: Option<Civil>,
    pub bysetpos: Option<Vec<i64>>,
    pub bymonth: Option<Vec<i64>>,
    pub bymonthday: Vec<i64>,
    pub bynmonthday: Vec<i64>,
    pub byyearday: Option<Vec<i64>>,
    pub byeaster: Option<Vec<i64>>,
    pub byweekno: Option<Vec<i64>>,
    pub byweekday: Option<Vec<i64>>,
    pub bynweekday: Option<Vec<(i64, i64)>>,
    pub byhour: Option<Vec<i64>>,
    pub byminute: Option<Vec<i64>>,
    pub bysecond: Option<Vec<i64>>,
}

impl Rule {
    pub fn new(dtstart: Civil, freq: u8) -> Rule {
        Rule {
            dtstart,
            freq,
            interval: 1,
            wkst: 0,
            count: None,
            until: None,
            bysetpos: None,
            bymonth: None,
            bymonthday: Vec::new(),
            bynmonthday: Vec::new(),
            byyearday: None,
            byeaster: None,
            byweekno: None,
            byweekday: None,
            bynweekday: None,
            byhour: None,
            byminute: None,
            bysecond: None,
        }
    }
}

fn idx_wrap(v: i64, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let l = len as i64;
    (((v % l) + l) % l) as usize
}

pub struct IterInfo {
    lastyear: Option<i64>,
    lastmonth: Option<i64>,
    pub yearlen: usize,
    pub nextyearlen: usize,
    pub yearordinal: i64,
    pub yearweekday: i64,
    mmask: &'static [i64],
    mrange: &'static [usize],
    mdaymask: &'static [i64],
    nmdaymask: &'static [i64],
    wdaymask: &'static [i64],
    wnomask: Option<Vec<i8>>,
    nwdaymask: Vec<i8>,
    eastermask: Option<Vec<i8>>,
}

impl IterInfo {
    pub fn new() -> IterInfo {
        IterInfo {
            lastyear: None,
            lastmonth: None,
            yearlen: 365,
            nextyearlen: 365,
            yearordinal: 0,
            yearweekday: 0,
            mmask: &[],
            mrange: &[],
            mdaymask: &[],
            nmdaymask: &[],
            wdaymask: &[],
            wnomask: None,
            nwdaymask: Vec::new(),
            eastermask: None,
        }
    }

    pub fn rebuild(&mut self, year: i64, month: i64, rr: &Rule) {
        if Some(year) != self.lastyear {
            self.yearlen = (365 + i64::from(is_leap(year))) as usize;
            self.nextyearlen = (365 + i64::from(is_leap(year + 1))) as usize;
            self.yearordinal = py_ordinal(year, 1, 1);
            self.yearweekday = weekday_mon0(year, 1, 1);

            let wday = self.yearweekday;
            if self.yearlen == 365 {
                self.mmask = M365MASK.as_slice();
                self.mdaymask = MDAY365MASK.as_slice();
                self.nmdaymask = NMDAY365MASK.as_slice();
                self.wdaymask = &WDAYMASK[wday as usize..];
                self.mrange = &M365RANGE;
            } else {
                self.mmask = M366MASK.as_slice();
                self.mdaymask = MDAY366MASK.as_slice();
                self.nmdaymask = NMDAY366MASK.as_slice();
                self.wdaymask = &WDAYMASK[wday as usize..];
                self.mrange = &M366RANGE;
            }

            if rr.byweekno.is_none() {
                self.wnomask = None;
            } else {
                let byweekno = rr.byweekno.as_ref().unwrap();
                let mut wnomask = vec![0i8; self.yearlen + 7];
                let no1wkst_init = (7 - self.yearweekday + rr.wkst).rem_euclid(7);
                let firstwkst = no1wkst_init;
                let mut no1wkst = no1wkst_init;
                let wyearlen;
                if no1wkst >= 4 {
                    no1wkst = 0;
                    wyearlen = self.yearlen as i64 + (self.yearweekday - rr.wkst).rem_euclid(7);
                } else {
                    wyearlen = self.yearlen as i64 - no1wkst;
                }
                let div = wyearlen.div_euclid(7);
                let md = wyearlen.rem_euclid(7);
                let numweeks = div + md / 4;
                for &n0 in byweekno {
                    let mut n = n0;
                    if n < 0 {
                        n += numweeks + 1;
                    }
                    if !(0 < n && n <= numweeks) {
                        continue;
                    }
                    let mut i: i64 = if n > 1 {
                        let mut i = no1wkst + (n - 1) * 7;
                        if no1wkst != firstwkst {
                            i -= 7 - firstwkst;
                        }
                        i
                    } else {
                        no1wkst
                    };
                    for _ in 0..7 {
                        wnomask[i as usize] = 1;
                        i += 1;
                        if self.wdaymask[idx_wrap(i, self.wdaymask.len())] == rr.wkst {
                            break;
                        }
                    }
                }
                if byweekno.contains(&1) {
                    let mut i = no1wkst + numweeks * 7;
                    if no1wkst != firstwkst {
                        i -= 7 - firstwkst;
                    }
                    if (i as usize) < self.yearlen {
                        for _ in 0..7 {
                            wnomask[i as usize] = 1;
                            i += 1;
                            if self.wdaymask[idx_wrap(i, self.wdaymask.len())] == rr.wkst {
                                break;
                            }
                        }
                    }
                }
                if no1wkst != 0 {
                    let lnumweeks = if !byweekno.contains(&-1) {
                        let lyearweekday = weekday_mon0(year - 1, 1, 1);
                        let lno1wkst = (7 - lyearweekday + rr.wkst).rem_euclid(7);
                        let lyearlen = 365 + i64::from(is_leap(year - 1));
                        if lno1wkst >= 4 {
                            52 + (lyearlen + (lyearweekday - rr.wkst).rem_euclid(7)).rem_euclid(7)
                                / 4
                        } else {
                            52 + (self.yearlen as i64 - no1wkst).rem_euclid(7) / 4
                        }
                    } else {
                        -1
                    };
                    if byweekno.contains(&lnumweeks) {
                        for i in 0..no1wkst {
                            wnomask[i as usize] = 1;
                        }
                    }
                }
                self.wnomask = Some(wnomask);
            }
        }

        if rr.bynweekday.is_some() && (Some(month) != self.lastmonth || Some(year) != self.lastyear)
        {
            let ranges: Vec<(usize, usize)> = if rr.freq == FREQ_YEARLY {
                if let Some(bm) = &rr.bymonth {
                    bm.iter()
                        .map(|&m| {
                            let m = m as usize;
                            (self.mrange[m - 1], self.mrange[m])
                        })
                        .collect()
                } else {
                    vec![(0, self.yearlen)]
                }
            } else if rr.freq == FREQ_MONTHLY {
                let m = month as usize;
                vec![(self.mrange[m - 1], self.mrange[m])]
            } else {
                Vec::new()
            };
            if !ranges.is_empty() {
                let mut nwdaymask = vec![0i8; self.yearlen];
                for &(first, last0) in &ranges {
                    let last = last0 as i64 - 1;
                    for &(wday, n) in rr.bynweekday.as_ref().unwrap() {
                        let i: i64 = if n < 0 {
                            let mut i = last + (n + 1) * 7;
                            let x = self.wdaymask[idx_wrap(i, self.wdaymask.len())] - wday;
                            i -= x.rem_euclid(7);
                            i
                        } else {
                            let mut i = first as i64 + (n - 1) * 7;
                            let x = 7 - self.wdaymask[idx_wrap(i, self.wdaymask.len())] + wday;
                            i += x.rem_euclid(7);
                            i
                        };
                        if first as i64 <= i && i <= last {
                            let iu = i as usize;
                            if iu < nwdaymask.len() {
                                nwdaymask[iu] = 1;
                            }
                        }
                    }
                }
                self.nwdaymask = nwdaymask;
            }
        }

        if rr.byeaster.is_some() {
            let mut eastermask = vec![0i8; self.yearlen + 7];
            let (ey, em, ed) = easter_date(year);
            let eyday = py_ordinal(ey, em, ed) - self.yearordinal;
            for &offset in rr.byeaster.as_ref().unwrap() {
                let i = eyday + offset;
                if i >= 0 && (i as usize) < eastermask.len() {
                    eastermask[i as usize] = 1;
                }
            }
            self.eastermask = Some(eastermask);
        }

        self.lastyear = Some(year);
        self.lastmonth = Some(month);
    }
}

struct Dayset {
    v: Vec<Option<usize>>,
    start: usize,
    end: usize,
}

fn filter_day(ii: &IterInfo, i: usize, r: &Rule) -> bool {
    if let Some(bm) = &r.bymonth {
        if !bm.contains(&ii.mmask[i]) {
            return true;
        }
    }
    if r.byweekno.is_some() {
        let w = ii.wnomask.as_ref().unwrap();
        if w[i] == 0 {
            return true;
        }
    }
    if let Some(bw) = &r.byweekday {
        if !bw.contains(&ii.wdaymask[i]) {
            return true;
        }
    }
    if !ii.nwdaymask.is_empty() && ii.nwdaymask.get(i).copied().unwrap_or(0) == 0 {
        return true;
    }
    if r.byeaster.is_some() {
        let e = ii.eastermask.as_ref().unwrap();
        if e.get(i).copied().unwrap_or(0) == 0 {
            return true;
        }
    }
    if !r.bymonthday.is_empty() || !r.bynmonthday.is_empty() {
        let md = ii.mdaymask[i];
        let nmd = ii.nmdaymask[i];
        if !r.bymonthday.contains(&md) && !r.bynmonthday.contains(&nmd) {
            return true;
        }
    }
    if let Some(yd) = &r.byyearday {
        let i_i = i as i64;
        let ylen = ii.yearlen as i64;
        let out = if i_i < ylen {
            !yd.contains(&(i_i + 1)) && !yd.contains(&(-ylen + i_i))
        } else {
            let nyl = ii.nextyearlen as i64;
            !yd.contains(&(i_i + 1 - ylen)) && !yd.contains(&(-nyl + i_i - ylen))
        };
        if out {
            return true;
        }
    }
    false
}

fn get_timeset(r: &Rule, freq: u8, hour: i64, minute: i64, second: i64) -> Vec<(u8, u8, u8)> {
    let mut out = Vec::new();
    match freq {
        FREQ_HOURLY => {
            if let (Some(mins), Some(secs)) = (&r.byminute, &r.bysecond) {
                for &m in mins {
                    for &s in secs {
                        out.push((hour as u8, m as u8, s as u8));
                    }
                }
            }
        }
        FREQ_MINUTELY => {
            if let Some(secs) = &r.bysecond {
                for &s in secs {
                    out.push((hour as u8, minute as u8, s as u8));
                }
            }
        }
        FREQ_SECONDLY => {
            out.push((hour as u8, minute as u8, second as u8));
        }
        _ => {}
    }
    out.sort_unstable();
    out
}

fn mod_distance(value: i64, byxxx: &[i64], base: i64, interval: i64) -> (i64, i64) {
    let mut accumulator = 0i64;
    let mut value = value;
    for _ in 1..=base {
        let a = value + interval;
        let div = a.div_euclid(base);
        value = a.rem_euclid(base);
        accumulator += div;
        if byxxx.contains(&value) {
            return (accumulator, value);
        }
    }
    (accumulator, value)
}

pub struct RuleIter {
    r: Rule,
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    wd: i64,
    ii: IterInfo,
    timeset: Vec<(u8, u8, u8)>,
    total: i64,
    count_left: Option<i64>,
    pending: VecDeque<Civil>,
    done: bool,
    error: Option<String>,
}

impl RuleIter {
    pub fn new(r: Rule) -> RuleIter {
        let d = r.dtstart;
        let year = d.y as i64;
        let month = d.mo as i64;
        let day = d.d as i64;
        let hour = d.h as i64;
        let minute = d.mi as i64;
        let second = d.s as i64;
        let wd = weekday_mon0(year, month as u32, day as u32);
        let mut ii = IterInfo::new();
        ii.rebuild(year, month, &r);

        let timeset = if r.freq < FREQ_HOURLY {
            let mut ts = Vec::new();
            if let (Some(hs), Some(mins), Some(secs)) = (&r.byhour, &r.byminute, &r.bysecond) {
                for &h in hs {
                    for &m in mins {
                        for &s in secs {
                            ts.push((h as u8, m as u8, s as u8));
                        }
                    }
                }
            }
            ts.sort_unstable();
            ts
        } else {
            let guard = (r.freq >= FREQ_HOURLY
                && r.byhour.as_ref().is_some_and(|v| !v.contains(&hour)))
                || (r.freq >= FREQ_MINUTELY
                    && r.byminute.as_ref().is_some_and(|v| !v.contains(&minute)))
                || (r.freq >= FREQ_SECONDLY
                    && r.bysecond.as_ref().is_some_and(|v| !v.contains(&second)));
            if guard {
                Vec::new()
            } else {
                get_timeset(&r, r.freq, hour, minute, second)
            }
        };

        let count_left = r.count;
        RuleIter {
            r,
            year,
            month,
            day,
            hour,
            minute,
            second,
            wd,
            ii,
            timeset,
            total: 0,
            count_left,
            pending: VecDeque::new(),
            done: false,
            error: None,
        }
    }

    pub fn total(&self) -> i64 {
        self.total
    }

    pub fn is_done(&self) -> bool {
        self.done && self.pending.is_empty()
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    fn get_dayset(&self) -> Dayset {
        match self.r.freq {
            FREQ_YEARLY => Dayset {
                v: (0..self.ii.yearlen).map(Some).collect(),
                start: 0,
                end: self.ii.yearlen,
            },
            FREQ_MONTHLY => {
                let mut v = vec![None; self.ii.yearlen];
                let start = self.ii.mrange[(self.month - 1) as usize];
                let end = self.ii.mrange[self.month as usize];
                for i in start..end {
                    v[i] = Some(i);
                }
                Dayset { v, start, end }
            }
            FREQ_WEEKLY => {
                let mut v = vec![None; self.ii.yearlen + 7];
                let mut i = (py_ordinal(self.year, self.month as u32, self.day as u32)
                    - self.ii.yearordinal) as usize;
                let start = i;
                for _ in 0..7 {
                    v[i] = Some(i);
                    i += 1;
                    if self.ii.wdaymask[i] == self.r.wkst {
                        break;
                    }
                }
                Dayset { v, start, end: i }
            }
            _ => {
                let mut v = vec![None; self.ii.yearlen];
                let i = (py_ordinal(self.year, self.month as u32, self.day as u32)
                    - self.ii.yearordinal) as usize;
                v[i] = Some(i);
                Dayset {
                    v,
                    start: i,
                    end: i + 1,
                }
            }
        }
    }

    fn emit(&mut self, res: Civil) -> bool {
        // Returns false if the rule is exhausted.
        if let Some(u) = self.r.until {
            if res > u {
                self.done = true;
                return false;
            }
        }
        if res >= self.r.dtstart {
            if let Some(c) = self.count_left {
                let nc = c - 1;
                self.count_left = Some(nc);
                if nc < 0 {
                    self.done = true;
                    return false;
                }
            }
            self.total += 1;
            self.pending.push_back(res);
        }
        true
    }

    fn step_once(&mut self) {
        let mut dset = self.get_dayset();
        let start = dset.start;
        let end = dset.end;

        let mut filtered = false;
        for i in start..end {
            if filter_day(&self.ii, i, &self.r) {
                dset.v[i] = None;
                filtered = true;
            }
        }

        let bysetpos = self.r.bysetpos.clone();
        let timeset = self.timeset.clone();
        if bysetpos.is_some() && !timeset.is_empty() {
            let ntime = timeset.len() as i64;
            let mut poslist: Vec<Civil> = Vec::new();
            let mut valid: Vec<usize> = Vec::new();
            for i in start..end {
                if dset.v[i].is_some() {
                    valid.push(i);
                }
            }
            for &pos in bysetpos.as_ref().unwrap() {
                let (daypos, timepos) = if pos < 0 {
                    (pos.div_euclid(ntime), pos.rem_euclid(ntime))
                } else {
                    ((pos - 1).div_euclid(ntime), (pos - 1).rem_euclid(ntime))
                };
                let di = if daypos < 0 {
                    valid.len() as i64 + daypos
                } else {
                    daypos
                };
                if di < 0 || di as usize >= valid.len() {
                    continue;
                }
                let i = valid[di as usize];
                let (y, mo, d) = from_py_ordinal(self.ii.yearordinal + i as i64);
                let (h, mi, s) = timeset[timepos as usize];
                let res = Civil {
                    y: y as i32,
                    mo: mo as u8,
                    d: d as u8,
                    h,
                    mi,
                    s,
                    us: 0,
                };
                if !poslist.contains(&res) {
                    poslist.push(res);
                }
            }
            poslist.sort();
            for res in poslist {
                if !self.emit(res) {
                    return;
                }
            }
        } else {
            'outer: for i in start..end {
                if dset.v[i].is_some() {
                    let (y, mo, d) = from_py_ordinal(self.ii.yearordinal + i as i64);
                    for &(h, mi, s) in &timeset {
                        let res = Civil {
                            y: y as i32,
                            mo: mo as u8,
                            d: d as u8,
                            h,
                            mi,
                            s,
                            us: 0,
                        };
                        if !self.emit(res) {
                            break 'outer;
                        }
                    }
                }
            }
            if self.done {
                return;
            }
        }

        // Handle frequency and interval.
        let mut fixday = false;
        let interval = self.r.interval;
        match self.r.freq {
            FREQ_YEARLY => {
                self.year += interval;
                if self.year > MAX_YEAR {
                    self.done = true;
                    return;
                }
                self.ii.rebuild(self.year, self.month, &self.r);
            }
            FREQ_MONTHLY => {
                self.month += interval;
                if self.month > 12 {
                    let div = self.month.div_euclid(12);
                    let md = self.month.rem_euclid(12);
                    self.month = md;
                    self.year += div;
                    if self.month == 0 {
                        self.month = 12;
                        self.year -= 1;
                    }
                    if self.year > MAX_YEAR {
                        self.done = true;
                        return;
                    }
                }
                self.ii.rebuild(self.year, self.month, &self.r);
            }
            FREQ_WEEKLY => {
                if self.r.wkst > self.wd {
                    self.day += -(self.wd + 1 + (6 - self.r.wkst)) + interval * 7;
                } else {
                    self.day += -(self.wd - self.r.wkst) + interval * 7;
                }
                self.wd = self.r.wkst;
                fixday = true;
            }
            FREQ_DAILY => {
                self.day += interval;
                fixday = true;
            }
            FREQ_HOURLY => {
                if filtered {
                    self.hour += ((23 - self.hour) / interval) * interval;
                }
                let (ndays, newhour) = if let Some(bh) = &self.r.byhour {
                    mod_distance(self.hour, bh, 24, interval)
                } else {
                    let a = self.hour + interval;
                    (a.div_euclid(24), a.rem_euclid(24))
                };
                self.hour = newhour;
                if ndays != 0 {
                    self.day += ndays;
                    fixday = true;
                }
                self.timeset =
                    get_timeset(&self.r, self.r.freq, self.hour, self.minute, self.second);
            }
            FREQ_MINUTELY => {
                if filtered {
                    let cur = self.hour * 60 + self.minute;
                    self.minute += ((1439 - cur) / interval) * interval;
                }
                let rep_rate = 24 * 60;
                let rounds = rep_rate / gcd(interval, rep_rate);
                let mut valid = false;
                for _ in 0..rounds {
                    let (nhours, newmin) = if let Some(bm) = &self.r.byminute {
                        mod_distance(self.minute, bm, 60, interval)
                    } else {
                        let a = self.minute + interval;
                        (a.div_euclid(60), a.rem_euclid(60))
                    };
                    self.minute = newmin;
                    let a = self.hour + nhours;
                    let dv = a.div_euclid(24);
                    self.hour = a.rem_euclid(24);
                    if dv != 0 {
                        self.day += dv;
                        fixday = true;
                    }
                    if self.r.byhour.is_none()
                        || self.r.byhour.as_ref().unwrap().contains(&self.hour)
                    {
                        valid = true;
                        break;
                    }
                }
                if !valid {
                    self.error = Some(
                        "Invalid combination of interval and byhour resulting in empty rule."
                            .to_string(),
                    );
                    self.done = true;
                    return;
                }
                self.timeset =
                    get_timeset(&self.r, self.r.freq, self.hour, self.minute, self.second);
            }
            FREQ_SECONDLY => {
                if filtered {
                    let cur = self.hour * 3600 + self.minute * 60 + self.second;
                    self.second += ((86399 - cur) / interval) * interval;
                }
                let rep_rate = 24 * 3600;
                let rounds = rep_rate / gcd(interval, rep_rate);
                let mut valid = false;
                for _ in 0..rounds {
                    let (nminutes, newsec) = if let Some(bs) = &self.r.bysecond {
                        mod_distance(self.second, bs, 60, interval)
                    } else {
                        let a = self.second + interval;
                        (a.div_euclid(60), a.rem_euclid(60))
                    };
                    self.second = newsec;
                    let a = self.minute + nminutes;
                    let dv = a.div_euclid(60);
                    self.minute = a.rem_euclid(60);
                    if dv != 0 {
                        self.hour += dv;
                        let dv2 = self.hour.div_euclid(24);
                        self.hour = self.hour.rem_euclid(24);
                        if dv2 != 0 {
                            self.day += dv2;
                            fixday = true;
                        }
                    }
                    if (self.r.byhour.is_none()
                        || self.r.byhour.as_ref().unwrap().contains(&self.hour))
                        && (self.r.byminute.is_none()
                            || self.r.byminute.as_ref().unwrap().contains(&self.minute))
                        && (self.r.bysecond.is_none()
                            || self.r.bysecond.as_ref().unwrap().contains(&self.second))
                    {
                        valid = true;
                        break;
                    }
                }
                if !valid {
                    self.error = Some(
                        "Invalid combination of interval, byhour and byminute resulting in empty rule."
                            .to_string(),
                    );
                    self.done = true;
                    return;
                }
                self.timeset =
                    get_timeset(&self.r, self.r.freq, self.hour, self.minute, self.second);
            }
            _ => {}
        }

        if fixday && self.day > 28 {
            let mut daysinmonth = month_len(self.year, self.month as u32) as i64;
            if self.day > daysinmonth {
                while self.day > daysinmonth {
                    self.day -= daysinmonth;
                    self.month += 1;
                    if self.month == 13 {
                        self.month = 1;
                        self.year += 1;
                        if self.year > MAX_YEAR {
                            self.done = true;
                            return;
                        }
                    }
                    daysinmonth = month_len(self.year, self.month as u32) as i64;
                }
                self.ii.rebuild(self.year, self.month, &self.r);
            }
        }
    }
}

impl Iterator for RuleIter {
    type Item = Civil;

    fn next(&mut self) -> Option<Civil> {
        loop {
            if let Some(x) = self.pending.pop_front() {
                return Some(x);
            }
            if self.done {
                return None;
            }
            self.step_once();
        }
    }
}
