//! PyO3 bindings for the `dateutil.rrule` port.
//!
//! The module is intentionally API-compatible with `dateutil.rrule` for the
//! common (naive, or fixed-offset aware) cases. See README.md for caveats.

mod civil;
mod engine;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pyo3::basic::CompareOp;
use pyo3::exceptions::{PyIndexError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{
    PyDateAccess, PyDateTime, PyDict, PyInt, PyList, PySlice, PyTimeAccess, PyTuple, PyTzInfo,
    PyTzInfoAccess,
};

use civil::{from_py_ordinal, weekday_mon0, Civil};
use engine::{
    Rule, RuleIter, FREQNAMES, FREQ_DAILY, FREQ_HOURLY, FREQ_MINUTELY, FREQ_MONTHLY, FREQ_SECONDLY,
    FREQ_WEEKLY, FREQ_YEARLY,
};

const WEEKDAY_CODES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

fn week_code(w: i64) -> &'static str {
    WEEKDAY_CODES[w.rem_euclid(7) as usize]
}

// ---------------------------------------------------------------------------
// weekday
// ---------------------------------------------------------------------------

#[pyclass(module = "rust_rrule", name = "weekday")]
#[derive(Clone, Debug)]
pub struct Weekday {
    #[pyo3(get, set)]
    pub weekday: i64,
    #[pyo3(get, set)]
    pub n: Option<i64>,
}

#[pymethods]
impl Weekday {
    #[new]
    #[pyo3(signature = (wkday, n=None))]
    fn new(wkday: i64, n: Option<i64>) -> PyResult<Self> {
        if n == Some(0) {
            return Err(PyValueError::new_err("Can't create weekday with n==0"));
        }
        Ok(Weekday { weekday: wkday, n })
    }

    fn __call__(slf: PyRef<'_, Self>, n: Option<i64>) -> PyResult<Py<Weekday>> {
        if n == slf.n {
            return Ok(slf.into());
        }
        if n == Some(0) {
            return Err(PyValueError::new_err("Can't create weekday with n==0"));
        }
        let py = slf.py();
        Py::new(
            py,
            Weekday {
                weekday: slf.weekday,
                n,
            },
        )
    }

    fn __richcmp__(&self, other: &Bound<'_, PyAny>, op: CompareOp) -> bool {
        // Compare by attribute so that plain Python objects with `weekday`
        // and `n` attributes compare equal, as in dateutil.
        let eq = match (other.getattr("weekday"), other.getattr("n")) {
            (Ok(w), Ok(n)) => {
                w.extract::<i64>().ok() == Some(self.weekday)
                    && n.extract::<Option<i64>>().ok() == Some(self.n)
            }
            _ => false,
        };
        match op {
            CompareOp::Eq => eq,
            CompareOp::Ne => !eq,
            _ => false,
        }
    }

    fn __hash__(&self, py: Python<'_>) -> PyResult<isize> {
        let items = [
            self.weekday.into_pyobject(py)?.into_any(),
            self.n.into_pyobject(py)?.into_any(),
        ];
        PyTuple::new(py, items)?.hash()
    }

    fn __repr__(&self) -> String {
        let s = week_code(self.weekday);
        match self.n {
            Some(n) => format!("{}({:+})", s, n),
            None => s.to_string(),
        }
    }

    fn __reduce__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let cls = py.get_type::<Weekday>();
        let args = PyTuple::new(
            py,
            [
                self.weekday.into_pyobject(py)?.into_any(),
                self.n.into_pyobject(py)?.into_any(),
            ],
        )?;
        Ok(PyTuple::new(py, [cls.into_any(), args.into_any()])?
            .into_any()
            .unbind())
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn civil_from_datetime(dt: &Bound<'_, PyDateTime>, strip_us: bool) -> Civil {
    Civil {
        y: dt.get_year(),
        mo: dt.get_month(),
        d: dt.get_day(),
        h: dt.get_hour(),
        mi: dt.get_minute(),
        s: dt.get_second(),
        us: if strip_us { 0 } else { dt.get_microsecond() },
    }
}

fn to_datetime(py: Python<'_>, c: &Civil, tz: Option<&Py<PyTzInfo>>) -> PyResult<Py<PyAny>> {
    let tzb = tz.map(|t| t.bind(py));
    let dt = PyDateTime::new(py, c.y, c.mo, c.d, c.h, c.mi, c.s, c.us, tzb)?;
    Ok(dt.into_any().unbind())
}

/// Accepts a `datetime`, or a `date` (converted to midnight, as dateutil does).
fn civil_from_arg(
    obj: &Bound<'_, PyAny>,
    strip_us: bool,
) -> PyResult<(Civil, Option<Py<PyTzInfo>>)> {
    if let Ok(dt) = obj.cast::<PyDateTime>() {
        let c = civil_from_datetime(dt, strip_us);
        let tz = dt.get_tzinfo().map(|t| t.unbind());
        return Ok((c, tz));
    }
    if obj.hasattr("toordinal")? {
        let ord: i64 = obj.call_method0("toordinal")?.extract()?;
        let (y, mo, d) = from_py_ordinal(ord);
        return Ok((Civil::date(y as i32, mo as u8, d as u8), None));
    }
    Err(PyTypeError::new_err(
        "rrule arguments must be datetime or date instances",
    ))
}

fn int_seq(obj: &Bound<'_, PyAny>) -> PyResult<Vec<i64>> {
    if let Ok(i) = obj.extract::<i64>() {
        return Ok(vec![i]);
    }
    let mut out = Vec::new();
    for item in obj.try_iter()? {
        out.push(item?.extract::<i64>()?);
    }
    Ok(out)
}

fn sorted_unique(mut v: Vec<i64>) -> Vec<i64> {
    v.sort_unstable();
    v.dedup();
    v
}

fn opt_seq(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Option<Vec<i64>>> {
    match obj {
        None => Ok(None),
        Some(o) => Ok(Some(int_seq(o)?)),
    }
}

fn construct_byset(interval: i64, start: i64, byxxx: &[i64], base: i64) -> PyResult<Vec<i64>> {
    let g = engine_gcd(interval, base);
    let mut out = Vec::new();
    for &num in byxxx {
        if g == 1 || (num - start).rem_euclid(g) == 0 {
            out.push(num);
        }
    }
    let out = sorted_unique(out);
    if out.is_empty() {
        return Err(PyValueError::new_err(
            "Invalid rrule byxxx generates an empty set.",
        ));
    }
    Ok(out)
}

// Re-export gcd without exposing civil module internals.
fn engine_gcd(a: i64, b: i64) -> i64 {
    civil::gcd(a, b)
}

fn set_list(py: Python<'_>, dict: &Bound<'_, PyDict>, key: &str, vals: &[i64]) -> PyResult<()> {
    let list = PyList::new(py, vals.iter().copied())?;
    dict.set_item(key, list)
}

// ---------------------------------------------------------------------------
// rrule
// ---------------------------------------------------------------------------

pub struct CacheState {
    pub items: Vec<Civil>,
    pub complete: bool,
    pub iter: Option<RuleIter>,
    pub len: Option<i64>,
}

#[pyclass(module = "rust_rrule", name = "rrule", subclass, dict)]
pub struct Rrule {
    pub rule: Rule,
    pub tzinfo: Option<Py<PyTzInfo>>,
    pub until_raw: Option<Civil>,
    pub original: Py<PyDict>,
    pub build: Py<PyDict>,
    pub cache: bool,
    pub state: Arc<Mutex<CacheState>>,
    pub cache_lock: Py<PyAny>,
    pub cache_gen: Py<PyAny>,
}

fn normalize_original(
    py: Python<'_>,
    dict: &Bound<'_, PyDict>,
    key: &str,
    vals: &[i64],
) -> PyResult<()> {
    if dict.get_item(key)?.is_none() {
        set_list(py, dict, key, vals)?;
    }
    Ok(())
}

#[pymethods]
impl Rrule {
    #[new]
    #[pyo3(signature = (freq, dtstart=None, interval=1, wkst=None, count=None, until=None,
        bysetpos=None, bymonth=None, bymonthday=None, byyearday=None, byeaster=None,
        byweekno=None, byweekday=None, byhour=None, byminute=None, bysecond=None, cache=false))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        freq: i64,
        dtstart: Option<Bound<'_, PyAny>>,
        interval: i64,
        wkst: Option<Bound<'_, PyAny>>,
        count: Option<i64>,
        until: Option<Bound<'_, PyAny>>,
        bysetpos: Option<Bound<'_, PyAny>>,
        bymonth: Option<Bound<'_, PyAny>>,
        bymonthday: Option<Bound<'_, PyAny>>,
        byyearday: Option<Bound<'_, PyAny>>,
        byeaster: Option<Bound<'_, PyAny>>,
        byweekno: Option<Bound<'_, PyAny>>,
        byweekday: Option<Bound<'_, PyAny>>,
        byhour: Option<Bound<'_, PyAny>>,
        byminute: Option<Bound<'_, PyAny>>,
        bysecond: Option<Bound<'_, PyAny>>,
        cache: bool,
    ) -> PyResult<Self> {
        let freq_u = freq as u8;
        if !(0..=6).contains(&freq) {
            return Err(PyValueError::new_err("invalid frequency"));
        }

        // Raw-argument dict, used to rebuild the rule for replace()/pickle.
        let build = PyDict::new(py);
        build.set_item("freq", freq)?;
        build.set_item("interval", interval)?;
        if let Some(v) = &dtstart {
            build.set_item("dtstart", v)?;
        }
        if let Some(v) = &wkst {
            build.set_item("wkst", v)?;
        }
        if let Some(v) = count {
            build.set_item("count", v)?;
        }
        if let Some(v) = &until {
            build.set_item("until", v)?;
        }
        for (k, v) in [
            ("bysetpos", &bysetpos),
            ("bymonth", &bymonth),
            ("bymonthday", &bymonthday),
            ("byyearday", &byyearday),
            ("byeaster", &byeaster),
            ("byweekno", &byweekno),
            ("byweekday", &byweekday),
            ("byhour", &byhour),
            ("byminute", &byminute),
            ("bysecond", &bysecond),
        ] {
            if let Some(v) = v {
                build.set_item(k, v)?;
            }
        }
        build.set_item("cache", cache)?;

        // until first: it decides the timezone of an implicit dtstart.
        let (until_civil, until_tz) = match &until {
            Some(u) => {
                let (c, tz) = civil_from_arg(u, false)?;
                (Some(c), tz)
            }
            None => (None, None),
        };

        let (dtstart_civil, dtstart_tz) = match &dtstart {
            Some(d) => civil_from_arg(d, true)?,
            None => {
                let datetime_mod = py.import("datetime")?;
                let now_obj = if let Some(tz) = &until_tz {
                    datetime_mod.getattr("datetime")?.call_method(
                        "now",
                        (),
                        Some(&{
                            let kw = PyDict::new(py);
                            kw.set_item("tz", tz.bind(py))?;
                            kw
                        }),
                    )?
                } else {
                    datetime_mod.getattr("datetime")?.call_method0("now")?
                };
                let (c, tz) = civil_from_arg(&now_obj, true)?;
                (c, tz)
            }
        };

        if dtstart_tz.is_some() != until_tz.is_some() && until_civil.is_some() {
            return Err(PyValueError::new_err(
                "RRULE UNTIL values must be specified in UTC when DTSTART is timezone-aware",
            ));
        }

        if count.is_some() && until_civil.is_some() {
            let warn = py.import("warnings")?.getattr("warn")?;
            let cls = py.import("builtins")?.getattr("DeprecationWarning")?;
            warn.call1((
                "Using both 'count' and 'until' is inconsistent with RFC 5545 and has \
                 been deprecated in dateutil. Future versions will raise an error.",
                cls,
            ))?;
        }

        // Store the resolved dtstart so replace()/pickle do not default to now.
        build.set_item(
            "dtstart",
            to_datetime(py, &dtstart_civil, dtstart_tz.as_ref())?,
        )?;

        // wkst
        let wkst_val: i64 = match &wkst {
            None => py
                .import("calendar")?
                .getattr("firstweekday")?
                .call0()?
                .extract()?,
            Some(o) => {
                if let Ok(i) = o.extract::<i64>() {
                    i
                } else {
                    o.getattr("weekday")?.extract()?
                }
            }
        };

        // Local wall-clock form of UNTIL. When dtstart is aware, UNTIL is UTC,
        // so shift it by the start offset to compare against wall-clock values.
        let until_shifted = match (&until_civil, &dtstart_tz) {
            (Some(u), Some(start_tz)) => {
                let dt = to_datetime(py, u, until_tz.as_ref())?;
                let converted = dt
                    .bind(py)
                    .call_method1("astimezone", (start_tz.bind(py),))?;
                Some(civil_from_datetime(converted.cast::<PyDateTime>()?, false))
            }
            (Some(u), None) => Some(*u),
            _ => None,
        };

        let original = PyDict::new(py);
        let byweekday_orig = PyList::empty(py);

        // bysetpos
        let bysetpos_norm = match &bysetpos {
            None => None,
            Some(o) => {
                let vals = int_seq(o)?;
                for &p in &vals {
                    if p == 0 || !(-366..=366).contains(&p) {
                        return Err(PyValueError::new_err(
                            "bysetpos must be between 1 and 366, or between -366 and -1",
                        ));
                    }
                }
                set_list(py, &original, "bysetpos", &vals)?;
                Some(sorted_unique(vals))
            }
        };

        // Implicit defaults for rules with no day-selecting BY* parts.
        let mut bymonth_in = opt_seq(bymonth.as_ref())?;
        let mut bymonthday_in = opt_seq(bymonthday.as_ref())?;
        let mut implicit_weekly: Option<i64> = None;
        let byweekno_none = byweekno.is_none();
        let byyearday_none = byyearday.is_none();
        let byeaster_none = byeaster.is_none();

        if byweekno_none
            && byyearday_none
            && bymonthday.is_none()
            && byweekday.is_none()
            && byeaster_none
        {
            if freq_u == FREQ_YEARLY {
                if bymonth.is_none() {
                    bymonth_in = Some(vec![dtstart_civil.mo as i64]);
                    original.set_item("bymonth", py.None())?;
                }
                bymonthday_in = Some(vec![dtstart_civil.d as i64]);
                original.set_item("bymonthday", py.None())?;
            } else if freq_u == FREQ_MONTHLY {
                bymonthday_in = Some(vec![dtstart_civil.d as i64]);
                original.set_item("bymonthday", py.None())?;
            } else if freq_u == FREQ_WEEKLY {
                implicit_weekly = Some(weekday_mon0(
                    dtstart_civil.y as i64,
                    dtstart_civil.mo as u32,
                    dtstart_civil.d as u32,
                ));
                original.set_item("byweekday", py.None())?;
            }
        }

        // bymonth
        let bymonth_norm = match bymonth_in {
            None => None,
            Some(v) => {
                let t = sorted_unique(v);
                normalize_original(py, &original, "bymonth", &t)?;
                Some(t)
            }
        };

        // byyearday
        let byyearday_norm = match opt_seq(byyearday.as_ref())? {
            None => None,
            Some(v) => {
                let t = sorted_unique(v);
                set_list(py, &original, "byyearday", &t)?;
                Some(t)
            }
        };

        // byeaster (sorted, not deduped)
        let byeaster_norm = match opt_seq(byeaster.as_ref())? {
            None => None,
            Some(mut v) => {
                v.sort_unstable();
                set_list(py, &original, "byeaster", &v)?;
                Some(v)
            }
        };

        // bymonthday
        let (bymonthday_pos, bynmonthday): (Vec<i64>, Vec<i64>) = match &bymonthday_in {
            None => (Vec::new(), Vec::new()),
            Some(v) => {
                let uniq = sorted_unique(v.clone());
                let pos: Vec<i64> = uniq.iter().copied().filter(|&x| x > 0).collect();
                let neg: Vec<i64> = uniq.iter().copied().filter(|&x| x < 0).collect();
                if original.get_item("bymonthday")?.is_none() {
                    let mut all = pos.clone();
                    all.extend(neg.iter().copied());
                    set_list(py, &original, "bymonthday", &all)?;
                }
                (pos, neg)
            }
        };

        // byweekno
        let byweekno_norm = match opt_seq(byweekno.as_ref())? {
            None => None,
            Some(v) => {
                let t = sorted_unique(v);
                set_list(py, &original, "byweekno", &t)?;
                Some(t)
            }
        };

        // byweekday
        let mut byweekday_set: Vec<i64> = Vec::new();
        let mut bynweekday_set: Vec<(i64, i64)> = Vec::new();
        if let Some(obj) = &byweekday {
            let single = obj.cast::<PyInt>().is_ok()
                || obj.is_instance_of::<Weekday>()
                || obj.hasattr("n")?;
            let items: Vec<Bound<'_, PyAny>> = if single {
                vec![obj.clone()]
            } else {
                obj.try_iter()?.collect::<PyResult<Vec<_>>>()?
            };
            for item in items {
                if let Ok(n) = item.extract::<i64>() {
                    byweekday_set.push(n);
                } else {
                    let n: Option<i64> = item.getattr("n")?.extract()?;
                    let wd: i64 = item.getattr("weekday")?.extract()?;
                    if n.is_none() || freq_u > FREQ_MONTHLY {
                        byweekday_set.push(wd);
                    } else {
                        bynweekday_set.push((wd, n.unwrap()));
                    }
                }
            }
            byweekday_set = sorted_unique(byweekday_set);
            bynweekday_set.sort_unstable();
            bynweekday_set.dedup();
            if original.get_item("byweekday")?.is_none() {
                for &wd in &byweekday_set {
                    byweekday_orig.append(Py::new(
                        py,
                        Weekday {
                            weekday: wd,
                            n: None,
                        },
                    )?)?;
                }
                for &(wd, n) in &bynweekday_set {
                    byweekday_orig.append(Py::new(
                        py,
                        Weekday {
                            weekday: wd,
                            n: Some(n),
                        },
                    )?)?;
                }
                original.set_item("byweekday", &byweekday_orig)?;
            }
        } else if let Some(wd) = implicit_weekly {
            byweekday_set = vec![wd];
        }

        let byweekday_norm = if byweekday_set.is_empty() {
            None
        } else {
            Some(byweekday_set)
        };
        let bynweekday_norm = if bynweekday_set.is_empty() {
            None
        } else {
            Some(bynweekday_set)
        };

        // byhour / byminute / bysecond
        let byhour_norm = match &byhour {
            None => {
                if freq_u < FREQ_HOURLY {
                    Some(vec![dtstart_civil.h as i64])
                } else {
                    None
                }
            }
            Some(o) => {
                let vals = int_seq(o)?;
                let t = if freq_u == FREQ_HOURLY {
                    construct_byset(interval, dtstart_civil.h as i64, &vals, 24)?
                } else {
                    sorted_unique(vals)
                };
                set_list(py, &original, "byhour", &t)?;
                Some(t)
            }
        };
        let byminute_norm = match &byminute {
            None => {
                if freq_u < FREQ_MINUTELY {
                    Some(vec![dtstart_civil.mi as i64])
                } else {
                    None
                }
            }
            Some(o) => {
                let vals = int_seq(o)?;
                let t = if freq_u == FREQ_MINUTELY {
                    construct_byset(interval, dtstart_civil.mi as i64, &vals, 60)?
                } else {
                    sorted_unique(vals)
                };
                set_list(py, &original, "byminute", &t)?;
                Some(t)
            }
        };
        let bysecond_norm = match &bysecond {
            None => {
                if freq_u < FREQ_SECONDLY {
                    Some(vec![dtstart_civil.s as i64])
                } else {
                    None
                }
            }
            Some(o) => {
                let vals = int_seq(o)?;
                let t = if freq_u == FREQ_SECONDLY {
                    construct_byset(interval, dtstart_civil.s as i64, &vals, 60)?
                } else {
                    sorted_unique(vals)
                };
                set_list(py, &original, "bysecond", &t)?;
                Some(t)
            }
        };

        let mut rule = Rule::new(dtstart_civil, freq_u);
        rule.interval = interval;
        rule.wkst = wkst_val;
        rule.count = count;
        rule.until = until_shifted;
        rule.bysetpos = bysetpos_norm;
        rule.bymonth = bymonth_norm;
        rule.bymonthday = bymonthday_pos;
        rule.bynmonthday = bynmonthday;
        rule.byyearday = byyearday_norm;
        rule.byeaster = byeaster_norm;
        rule.byweekno = byweekno_norm;
        rule.byweekday = byweekday_norm;
        rule.bynweekday = bynweekday_norm;
        rule.byhour = byhour_norm;
        rule.byminute = byminute_norm;
        rule.bysecond = bysecond_norm;

        let state = Arc::new(Mutex::new(CacheState {
            items: Vec::new(),
            complete: false,
            iter: if cache {
                Some(RuleIter::new(rule.clone()))
            } else {
                None
            },
            len: None,
        }));

        let cache_lock = py.import("threading")?.getattr("Lock")?.call0()?.unbind();
        let cache_gen = py.import("builtins")?.getattr("object")?.call0()?.unbind();
        let cache_gen = if cache { cache_gen } else { py.None() };

        Ok(Rrule {
            rule,
            tzinfo: dtstart_tz,
            until_raw: until_civil,
            original: original.unbind(),
            build: build.unbind(),
            cache,
            state,
            cache_lock,
            cache_gen,
        })
    }

    fn __iter__(slf: PyRef<'_, Self>, py: Python<'_>) -> PyResult<Py<RruleIterPy>> {
        let inner = if slf.cache {
            IterInner::Cached {
                state: slf.state.clone(),
                idx: 0,
            }
        } else {
            IterInner::Plain(RuleIter::new(slf.rule.clone()))
        };
        Py::new(
            py,
            RruleIterPy {
                inner,
                tzinfo: slf.tzinfo.clone(),
            },
        )
    }

    #[pyo3(signature = (after, before, inc=false, count=1))]
    fn between(
        &self,
        py: Python<'_>,
        after: &Bound<'_, PyAny>,
        before: &Bound<'_, PyAny>,
        inc: bool,
        count: i64,
    ) -> PyResult<Vec<Py<PyAny>>> {
        let _ = count;
        let (a, _) = civil_from_arg(after, false)?;
        let (b, _) = civil_from_arg(before, false)?;
        let mut it = RuleIter::new(self.rule.clone());
        let mut started = false;
        let mut out = Vec::new();
        loop {
            let i = match it.next() {
                Some(v) => v,
                None => break,
            };
            let stop = if inc { i > b } else { i >= b };
            if stop {
                break;
            }
            if !started {
                let start = if inc { i >= a } else { i > a };
                if start {
                    started = true;
                    out.push(to_datetime(py, &i, self.tzinfo.as_ref())?);
                }
            } else {
                out.push(to_datetime(py, &i, self.tzinfo.as_ref())?);
            }
        }
        if let Some(e) = it.take_error() {
            return Err(PyValueError::new_err(e));
        }
        Ok(out)
    }

    #[pyo3(signature = (dt, inc=false))]
    fn before(
        &self,
        py: Python<'_>,
        dt: &Bound<'_, PyAny>,
        inc: bool,
    ) -> PyResult<Option<Py<PyAny>>> {
        let (target, _) = civil_from_arg(dt, false)?;
        let mut it = RuleIter::new(self.rule.clone());
        let mut last: Option<Civil> = None;
        loop {
            let i = match it.next() {
                Some(v) => v,
                None => break,
            };
            let stop = if inc { i > target } else { i >= target };
            if stop {
                break;
            }
            last = Some(i);
        }
        if let Some(e) = it.take_error() {
            return Err(PyValueError::new_err(e));
        }
        match last {
            Some(c) => Ok(Some(to_datetime(py, &c, self.tzinfo.as_ref())?)),
            None => Ok(None),
        }
    }

    #[pyo3(signature = (dt, inc=false))]
    fn after(
        &self,
        py: Python<'_>,
        dt: &Bound<'_, PyAny>,
        inc: bool,
    ) -> PyResult<Option<Py<PyAny>>> {
        let (target, _) = civil_from_arg(dt, false)?;
        let mut it = RuleIter::new(self.rule.clone());
        loop {
            let i = match it.next() {
                Some(v) => v,
                None => break,
            };
            let hit = if inc { i >= target } else { i > target };
            if hit {
                if let Some(e) = it.take_error() {
                    return Err(PyValueError::new_err(e));
                }
                return Ok(Some(to_datetime(py, &i, self.tzinfo.as_ref())?));
            }
        }
        if let Some(e) = it.take_error() {
            return Err(PyValueError::new_err(e));
        }
        Ok(None)
    }

    #[pyo3(signature = (dt, count=None, inc=false))]
    fn xafter(
        slf: PyRef<'_, Self>,
        py: Python<'_>,
        dt: &Bound<'_, PyAny>,
        count: Option<i64>,
        inc: bool,
    ) -> PyResult<Py<XafterIter>> {
        let (target, _) = civil_from_arg(dt, false)?;
        let inner = if slf.cache {
            IterInner::Cached {
                state: slf.state.clone(),
                idx: 0,
            }
        } else {
            IterInner::Plain(RuleIter::new(slf.rule.clone()))
        };
        Py::new(
            py,
            XafterIter {
                source: XSource::Rule {
                    inner,
                    tz: slf.tzinfo.clone(),
                },
                target,
                inc,
                remaining: count,
            },
        )
    }

    fn count(&self) -> PyResult<i64> {
        let mut it = RuleIter::new(self.rule.clone());
        while it.next().is_some() {}
        if let Some(e) = it.take_error() {
            return Err(PyValueError::new_err(e));
        }
        Ok(it.total())
    }

    fn __contains__(&self, item: &Bound<'_, PyAny>) -> PyResult<bool> {
        let (target, _) = civil_from_arg(item, false)?;
        let mut it = RuleIter::new(self.rule.clone());
        loop {
            match it.next() {
                Some(i) => {
                    if i == target {
                        return Ok(true);
                    }
                    if i > target {
                        return Ok(false);
                    }
                }
                None => break,
            }
        }
        if let Some(e) = it.take_error() {
            return Err(PyValueError::new_err(e));
        }
        Ok(false)
    }

    fn __getitem__(&self, py: Python<'_>, item: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        if let Ok(idx) = item.extract::<i64>() {
            if idx >= 0 {
                let mut it = RuleIter::new(self.rule.clone());
                let mut res = None;
                for _ in 0..=idx {
                    res = it.next();
                    if res.is_none() {
                        if let Some(e) = it.take_error() {
                            return Err(PyValueError::new_err(e));
                        }
                        return Err(PyIndexError::new_err("index out of range"));
                    }
                }
                if let Some(e) = it.take_error() {
                    return Err(PyValueError::new_err(e));
                }
                return to_datetime(py, &res.unwrap(), self.tzinfo.as_ref());
            } else {
                let all = self.collect_all(py)?;
                let n = all.len() as i64;
                let real = n + idx;
                if real < 0 {
                    return Err(PyIndexError::new_err("index out of range"));
                }
                return Ok(all[real as usize].clone_ref(py));
            }
        }
        if let Ok(slice) = item.cast::<PySlice>() {
            let start: Option<i64> = slice.getattr("start")?.extract()?;
            let stop: Option<i64> = slice.getattr("stop")?.extract()?;
            let step: Option<i64> = slice.getattr("step")?.extract()?;
            if step.unwrap_or(1) < 0 || start.unwrap_or(0) < 0 {
                let all = self.collect_all(py)?;
                let list = PyList::new(py, all)?;
                return Ok(list.as_any().get_item(item)?.unbind());
            }
            let step = step.unwrap_or(1);
            let start = start.unwrap_or(0);
            let mut out: Vec<Py<PyAny>> = Vec::new();
            let mut it = RuleIter::new(self.rule.clone());
            let mut idx = 0i64;
            while it.next().is_some() {
                if let Some(s) = stop {
                    if idx >= s {
                        break;
                    }
                }
                if idx >= start && (idx - start) % step == 0 {
                    // value already consumed; recompute by re-walking is wasteful.
                    // Instead we keep the yielded value below.
                }
                idx += 1;
            }
            // The loop above only counts; build properly in one pass instead.
            let mut it = RuleIter::new(self.rule.clone());
            let mut idx = 0i64;
            loop {
                let v = match it.next() {
                    Some(v) => v,
                    None => break,
                };
                if let Some(s) = stop {
                    if idx >= s {
                        break;
                    }
                }
                if idx >= start && (idx - start) % step == 0 {
                    out.push(to_datetime(py, &v, self.tzinfo.as_ref())?);
                }
                idx += 1;
            }
            if let Some(e) = it.take_error() {
                return Err(PyValueError::new_err(e));
            }
            return Ok(PyList::new(py, out)?.into_any().unbind());
        }
        Err(PyTypeError::new_err("indices must be integers or slices"))
    }

    fn __str__(&self, py: Python<'_>) -> PyResult<String> {
        let d = &self.rule.dtstart;
        let mut output = vec![format!(
            "DTSTART:{:04}{:02}{:02}T{:02}{:02}{:02}",
            d.y, d.mo, d.d, d.h, d.mi, d.s
        )];
        let mut parts = vec![format!("FREQ={}", FREQNAMES[self.rule.freq as usize])];
        if self.rule.interval != 1 {
            parts.push(format!("INTERVAL={}", self.rule.interval));
        }
        if self.rule.wkst != 0 {
            parts.push(format!("WKST={}", week_code(self.rule.wkst)));
        }
        if let Some(c) = self.rule.count {
            parts.push(format!("COUNT={}", c));
        }
        if let Some(u) = self.until_raw {
            parts.push(format!(
                "UNTIL={:04}{:02}{:02}T{:02}{:02}{:02}",
                u.y, u.mo, u.d, u.h, u.mi, u.s
            ));
        }

        let orig = self.original.bind(py);
        let order = [
            ("BYSETPOS", "bysetpos"),
            ("BYMONTH", "bymonth"),
            ("BYMONTHDAY", "bymonthday"),
            ("BYYEARDAY", "byyearday"),
            ("BYWEEKNO", "byweekno"),
            ("BYDAY", "byweekday"),
            ("BYHOUR", "byhour"),
            ("BYMINUTE", "byminute"),
            ("BYSECOND", "bysecond"),
            ("BYEASTER", "byeaster"),
        ];
        for (name, key) in order {
            let Some(v) = orig.get_item(key)? else {
                continue;
            };
            if !v.is_truthy().unwrap_or(false) {
                continue;
            }
            let mut vals = Vec::new();
            if key == "byweekday" {
                for item in v.try_iter()? {
                    let item = item?;
                    if let Ok(w) = item.extract::<PyRef<Weekday>>() {
                        let code = week_code(w.weekday).to_string();
                        match w.n {
                            Some(n) => vals.push(format!("{:+}{}", n, code)),
                            None => vals.push(code),
                        }
                    } else {
                        vals.push(item.str()?.to_string());
                    }
                }
            } else {
                for x in v.try_iter()? {
                    vals.push(x?.str()?.to_string());
                }
            }
            if !vals.is_empty() {
                parts.push(format!("{}={}", name, vals.join(",")));
            }
        }
        output.push(format!("RRULE:{}", parts.join(";")));
        Ok(output.join("\n"))
    }

    #[pyo3(signature = (**kwargs))]
    fn replace(
        slf: PyRef<'_, Self>,
        py: Python<'_>,
        kwargs: Option<Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let build = slf.build.bind(py).copy()?;
        if let Some(k) = kwargs {
            for (k, v) in k.iter() {
                build.set_item(k, v)?;
            }
        }
        let cls = py.get_type::<Rrule>();
        Ok(cls.call((), Some(&build))?.unbind())
    }

    fn __reduce_ex__(slf: PyRef<'_, Self>, py: Python<'_>, _protocol: i64) -> PyResult<Py<PyAny>> {
        let build = slf.build.clone_ref(py);
        let bound = slf.into_pyobject(py)?;
        let cls = bound.get_type();
        let state = collect_state(py, bound.as_any())?;
        let func = py.import("rust_rrule")?.getattr("_rebuild_pickle")?;
        let args = PyTuple::new(py, [cls.into_any(), build.into_bound(py).into_any()])?;
        Ok(
            PyTuple::new(py, [func, args.into_any(), state.into_bound(py).into_any()])?
                .into_any()
                .unbind(),
        )
    }

    fn __setstate__(
        slf: &Bound<'_, Self>,
        _py: Python<'_>,
        state: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        fn apply(obj: &Bound<'_, Rrule>, state: &Bound<'_, PyAny>) -> PyResult<()> {
            if let Ok(d) = state.cast::<PyDict>() {
                for (k, v) in d.iter() {
                    obj.setattr(k.extract::<String>()?, v)?;
                }
            }
            Ok(())
        }
        if state.is_none() {
            return Ok(());
        }
        if let Ok(t) = state.cast::<PyTuple>() {
            for item in t.iter() {
                apply(slf, &item)?;
            }
        } else {
            apply(slf, state)?;
        }
        Ok(())
    }

    #[getter]
    fn _cache(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if !self.cache {
            return Ok(py.None());
        }
        let st = self.state.lock().unwrap();
        let list = PyList::empty(py);
        for c in &st.items {
            list.append(to_datetime(py, c, self.tzinfo.as_ref())?)?;
        }
        Ok(list.into_any().unbind())
    }

    #[getter]
    fn _len(&self) -> Option<i64> {
        self.state.lock().unwrap().len
    }

    #[getter]
    fn _cache_complete(&self) -> bool {
        self.state.lock().unwrap().complete
    }

    #[getter]
    fn _cache_lock(&self, py: Python<'_>) -> Py<PyAny> {
        self.cache_lock.clone_ref(py)
    }

    #[getter]
    fn _cache_gen(&self, py: Python<'_>) -> Py<PyAny> {
        self.cache_gen.clone_ref(py)
    }
}

impl Rrule {
    fn collect_all(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let mut it = RuleIter::new(self.rule.clone());
        let mut out = Vec::new();
        while let Some(c) = it.next() {
            out.push(to_datetime(py, &c, self.tzinfo.as_ref())?);
        }
        if let Some(e) = it.take_error() {
            return Err(PyValueError::new_err(e));
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// rrule iterator
// ---------------------------------------------------------------------------

enum IterInner {
    Plain(RuleIter),
    Cached {
        state: Arc<Mutex<CacheState>>,
        idx: usize,
    },
}

enum CacheStep {
    Item(Civil),
    Done,
    Retry,
    Err(String),
}

#[pyclass(module = "rust_rrule", name = "_rrule_iter")]
pub struct RruleIterPy {
    inner: IterInner,
    tzinfo: Option<Py<PyTzInfo>>,
}

#[pymethods]
impl RruleIterPy {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match next_civil(&mut self.inner)? {
            Some(c) => Ok(Some(to_datetime(py, &c, self.tzinfo.as_ref())?)),
            None => Ok(None),
        }
    }
}

fn next_civil(inner: &mut IterInner) -> PyResult<Option<Civil>> {
    match inner {
        IterInner::Plain(it) => match it.next() {
            Some(c) => Ok(Some(c)),
            None => {
                if let Some(e) = it.take_error() {
                    return Err(PyValueError::new_err(e));
                }
                Ok(None)
            }
        },
        IterInner::Cached { state, idx } => loop {
            let step = {
                let mut st = state.lock().unwrap();
                if *idx < st.items.len() {
                    let c = st.items[*idx];
                    *idx += 1;
                    CacheStep::Item(c)
                } else if st.complete {
                    CacheStep::Done
                } else {
                    let action = if let Some(it) = st.iter.as_mut() {
                        let nxt = it.next();
                        let total = it.total();
                        let err = it.take_error();
                        Some((nxt, err, total))
                    } else {
                        None
                    };
                    match action {
                        Some((Some(c), None, _)) => {
                            st.items.push(c);
                            CacheStep::Retry
                        }
                        Some((Some(_), Some(e), total)) => {
                            st.complete = true;
                            st.len = Some(total);
                            CacheStep::Err(e)
                        }
                        Some((None, err, total)) => {
                            st.complete = true;
                            st.len = Some(total);
                            st.iter = None;
                            match err {
                                Some(e) => CacheStep::Err(e),
                                None => CacheStep::Retry,
                            }
                        }
                        None => {
                            st.complete = true;
                            CacheStep::Done
                        }
                    }
                }
            };
            match step {
                CacheStep::Item(c) => return Ok(Some(c)),
                CacheStep::Done => return Ok(None),
                CacheStep::Retry => continue,
                CacheStep::Err(e) => return Err(PyValueError::new_err(e)),
            }
        },
    }
}

// ---------------------------------------------------------------------------
// xafter iterator
// ---------------------------------------------------------------------------

enum XSource {
    Rule {
        inner: IterInner,
        tz: Option<Py<PyTzInfo>>,
    },
    Set(RsetIter),
}

#[pyclass(module = "rust_rrule", name = "_xafter_iter", unsendable)]
pub struct XafterIter {
    source: XSource,
    target: Civil,
    inc: bool,
    remaining: Option<i64>,
}

impl XafterIter {
    fn next_item(&mut self, _py: Python<'_>) -> PyResult<Option<(Civil, Option<Py<PyTzInfo>>)>> {
        match &mut self.source {
            XSource::Rule { inner, tz } => Ok(next_civil(inner)?.map(|c| (c, tz.clone()))),
            XSource::Set(it) => Ok(it.next()),
        }
    }
}

#[pymethods]
impl XafterIter {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        if self.remaining == Some(0) {
            return Ok(None);
        }
        loop {
            let Some((c, tz)) = self.next_item(py)? else {
                return Ok(None);
            };
            let hit = if self.inc {
                c >= self.target
            } else {
                c > self.target
            };
            if hit {
                if let Some(n) = &mut self.remaining {
                    *n -= 1;
                }
                return Ok(Some(to_datetime(py, &c, tz.as_ref())?));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// rrulestr / rruleset
// ---------------------------------------------------------------------------

fn get_parser<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
    py.import("dateutil.parser")?.getattr("parse")
}

fn parse_datetime_str<'py>(
    py: Python<'py>,
    s: &str,
    ignoretz: bool,
    tzinfos: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let parse = get_parser(py)?;
    let kwargs = PyDict::new(py);
    kwargs.set_item("ignoretz", ignoretz)?;
    if let Some(t) = tzinfos {
        kwargs.set_item("tzinfos", t)?;
    }
    parse.call((s,), Some(&kwargs))
}

fn tzid_names(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut rest = s;
    while let Some(pos) = rest.find("TZID=") {
        let after = &rest[pos + 5..];
        if let Some(colon) = after.find(':') {
            let name = &after[..colon];
            if !name.is_empty() {
                map.insert(name.to_uppercase(), name.to_string());
            }
            rest = &after[colon + 1..];
        } else {
            break;
        }
    }
    map
}

fn lookup_tz<'py>(
    py: Python<'py>,
    key: &str,
    tzids: Option<&Bound<'py, PyAny>>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    match tzids {
        None => {
            let gettz = py.import("dateutil.tz")?.getattr("gettz")?;
            Ok(Some(gettz.call1((key,))?))
        }
        Some(t) => {
            if t.is_callable() {
                Ok(Some(t.call1((key,))?))
            } else if let Ok(mapped) = t.get_item(key) {
                Ok(Some(mapped))
            } else if let Ok(map) = t.cast::<PyDict>() {
                match map.get_item(key)? {
                    Some(v) => Ok(Some(v)),
                    None => Ok(None),
                }
            } else {
                Ok(None)
            }
        }
    }
}

fn parse_date_value<'py>(
    py: Python<'py>,
    date_value: &str,
    parms: &[String],
    rule_tzids: &HashMap<String, String>,
    ignoretz: bool,
    tzids: Option<&Bound<'py, PyAny>>,
    tzinfos: Option<&Bound<'py, PyAny>>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let mut tzid: Option<Bound<'_, PyAny>> = None;
    let mut value_found = false;
    for parm in parms {
        if let Some(rest) = parm.strip_prefix("TZID=") {
            if let Some(orig) = rule_tzids.get(&rest.to_uppercase()) {
                tzid = lookup_tz(py, orig, tzids)?;
            }
            continue;
        }
        if parm == "VALUE=DATE-TIME" || parm == "VALUE=DATE" {
            if value_found {
                return Err(PyValueError::new_err(
                    "Duplicate value parameter found in: ".to_string() + parm,
                ));
            }
            value_found = true;
        } else {
            return Err(PyValueError::new_err(
                "unsupported parm: ".to_string() + parm,
            ));
        }
    }

    let mut out = Vec::new();
    for datestr in date_value.split(',') {
        let date = parse_datetime_str(py, datestr, ignoretz, tzinfos)?;
        let date = if let Some(tz) = &tzid {
            let cur = date.getattr("tzinfo")?;
            if cur.is_none() {
                let kw = PyDict::new(py);
                kw.set_item("tzinfo", tz)?;
                date.call_method("replace", (), Some(&kw))?
            } else {
                return Err(PyValueError::new_err(
                    "DTSTART/EXDATE specifies multiple timezone",
                ));
            }
        } else {
            date
        };
        out.push(date);
    }
    Ok(out)
}

fn weekday_from_code(py: Python<'_>, w: &str, n: Option<i64>) -> PyResult<Py<Weekday>> {
    let idx = WEEKDAY_CODES
        .iter()
        .position(|&c| c == w)
        .ok_or_else(|| PyValueError::new_err("invalid weekday"))?;
    Py::new(
        py,
        Weekday {
            weekday: idx as i64,
            n,
        },
    )
}

fn parse_byweekday(py: Python<'_>, value: &str) -> PyResult<Vec<Py<Weekday>>> {
    let mut out = Vec::new();
    for wday in value.split(',') {
        if let Some(open) = wday.find('(') {
            let w = &wday[..open];
            let inner = &wday[open + 1..];
            let inner = inner.trim_end_matches(')');
            let n: i64 = inner
                .parse()
                .map_err(|_| PyValueError::new_err("invalid BYDAY"))?;
            out.push(weekday_from_code(py, w, Some(n))?);
        } else if !wday.is_empty() {
            let mut split = 0usize;
            for (i, ch) in wday.char_indices() {
                if !matches!(ch, '+' | '-' | '0'..='9') {
                    split = i;
                    break;
                }
            }
            let nstr = &wday[..split];
            let w = &wday[split..];
            let n = if nstr.is_empty() {
                None
            } else {
                Some(
                    nstr.parse()
                        .map_err(|_| PyValueError::new_err("invalid BYDAY"))?,
                )
            };
            out.push(weekday_from_code(py, w, n)?);
        } else {
            return Err(PyValueError::new_err(
                "Invalid (empty) BYDAY specification.",
            ));
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn parse_rfc_rrule<'py>(
    py: Python<'py>,
    line: &str,
    dtstart: Option<&Bound<'py, PyAny>>,
    cache: bool,
    ignoretz: bool,
    tzinfos: Option<&Bound<'py, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let value = if let Some(pos) = line.find(':') {
        let name = &line[..pos];
        if name != "RRULE" {
            return Err(PyValueError::new_err("unknown parameter name"));
        }
        &line[pos + 1..]
    } else {
        line
    };

    let kwargs = PyDict::new(py);
    if let Some(d) = dtstart {
        kwargs.set_item("dtstart", d)?;
    }
    kwargs.set_item("cache", cache)?;

    for pair in value.split(';') {
        if pair.is_empty() {
            continue;
        }
        let mut it = pair.splitn(2, '=');
        let name = it.next().unwrap_or("");
        let val = it.next().unwrap_or("");
        let name = name.to_uppercase();
        let val = val.to_uppercase();
        match name.as_str() {
            "FREQ" => {
                let f = match val.as_str() {
                    "YEARLY" => FREQ_YEARLY,
                    "MONTHLY" => FREQ_MONTHLY,
                    "WEEKLY" => FREQ_WEEKLY,
                    "DAILY" => FREQ_DAILY,
                    "HOURLY" => FREQ_HOURLY,
                    "MINUTELY" => FREQ_MINUTELY,
                    "SECONDLY" => FREQ_SECONDLY,
                    _ => return Err(PyValueError::new_err("invalid 'FREQ': ".to_string() + &val)),
                };
                kwargs.set_item("freq", f)?;
            }
            "INTERVAL" | "COUNT" => {
                let v: i64 = val
                    .parse()
                    .map_err(|_| PyValueError::new_err("invalid number"))?;
                kwargs.set_item(name.to_lowercase(), v)?;
            }
            "BYSETPOS" | "BYMONTH" | "BYMONTHDAY" | "BYYEARDAY" | "BYEASTER" | "BYWEEKNO"
            | "BYHOUR" | "BYMINUTE" | "BYSECOND" => {
                let vals: Vec<i64> = val
                    .split(',')
                    .map(|x| x.parse::<i64>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| PyValueError::new_err("invalid integer list"))?;
                kwargs.set_item(name.to_lowercase(), vals)?;
            }
            "WKST" => {
                let idx = WEEKDAY_CODES
                    .iter()
                    .position(|&c| c == val)
                    .ok_or_else(|| PyValueError::new_err("invalid 'WKST'"))?;
                kwargs.set_item("wkst", idx as i64)?;
            }
            "BYDAY" | "BYWEEKDAY" => {
                let days = parse_byweekday(py, &val)?;
                kwargs.set_item("byweekday", days)?;
            }
            "UNTIL" => {
                let parsed = parse_datetime_str(py, &val, ignoretz, tzinfos)
                    .map_err(|_| PyValueError::new_err("invalid until date"))?;
                kwargs.set_item("until", parsed)?;
            }
            _ => {
                return Err(PyValueError::new_err(format!(
                    "unknown parameter '{}'",
                    name
                )));
            }
        }
    }

    let cls = py.get_type::<Rrule>();
    Ok(cls.call((), Some(&kwargs))?.unbind())
}

#[pyfunction]
#[pyo3(signature = (s, dtstart=None, cache=false, unfold=false, forceset=false,
    compatible=false, ignoretz=false, tzids=None, tzinfos=None))]
#[allow(clippy::too_many_arguments)]
fn rrulestr<'py>(
    py: Python<'py>,
    s: &str,
    dtstart: Option<Bound<'py, PyAny>>,
    cache: bool,
    unfold: bool,
    forceset: bool,
    compatible: bool,
    ignoretz: bool,
    tzids: Option<Bound<'py, PyAny>>,
    tzinfos: Option<Bound<'py, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let (forceset, unfold) = if compatible {
        (true, true)
    } else {
        (forceset, unfold)
    };

    let rule_tzids = tzid_names(s);
    let upper = s.to_uppercase();
    if upper.trim().is_empty() {
        return Err(PyValueError::new_err("empty string"));
    }

    let lines: Vec<String> = if unfold {
        let mut lines: Vec<String> = upper.lines().map(|l| l.to_string()).collect();
        let mut i = 0;
        while i < lines.len() {
            if lines[i].trim().is_empty() {
                lines.remove(i);
            } else if i > 0 && lines[i].starts_with(' ') {
                let cont = lines[i][1..].to_string();
                lines[i - 1].push_str(&cont);
                lines.remove(i);
            } else {
                i += 1;
            }
        }
        lines
    } else {
        upper.split_whitespace().map(|l| l.to_string()).collect()
    };

    if !forceset
        && lines.len() == 1
        && (!s.contains(':') || s.starts_with("RRULE:") || upper.starts_with("RRULE:"))
    {
        return parse_rfc_rrule(
            py,
            &lines[0],
            dtstart.as_ref(),
            cache,
            ignoretz,
            tzinfos.as_ref(),
        );
    }

    let mut rrulevals: Vec<String> = Vec::new();
    let mut rdatevals: Vec<String> = Vec::new();
    let mut exrulevals: Vec<String> = Vec::new();
    let mut exdatevals: Vec<Bound<'_, PyAny>> = Vec::new();
    let mut dtstart_owned = dtstart;

    for line in &lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = match line.find(':') {
            Some(pos) => (line[..pos].to_string(), line[pos + 1..].to_string()),
            None => ("RRULE".to_string(), line.clone()),
        };
        let mut parms: Vec<String> = name.split(';').map(|s| s.to_string()).collect();
        if parms.is_empty() {
            return Err(PyValueError::new_err("empty property name"));
        }
        let prop = parms.remove(0);
        match prop.as_str() {
            "RRULE" => {
                for parm in &parms {
                    if parm.starts_with("X-") {
                        continue;
                    }
                    return Err(PyValueError::new_err(
                        "unsupported RRULE parm: ".to_string() + parm,
                    ));
                }
                rrulevals.push(value);
            }
            "RDATE" => {
                for parm in &parms {
                    if parm != "VALUE=DATE-TIME" {
                        return Err(PyValueError::new_err(
                            "unsupported RDATE parm: ".to_string() + parm,
                        ));
                    }
                }
                rdatevals.push(value);
            }
            "EXRULE" => {
                if !parms.is_empty() {
                    return Err(PyValueError::new_err(
                        "unsupported EXRULE parm: ".to_string() + &parms[0],
                    ));
                }
                exrulevals.push(value);
            }
            "EXDATE" => {
                exdatevals.extend(parse_date_value(
                    py,
                    &value,
                    &parms,
                    &rule_tzids,
                    ignoretz,
                    tzids.as_ref(),
                    tzinfos.as_ref(),
                )?);
            }
            "DTSTART" => {
                let vals = parse_date_value(
                    py,
                    &value,
                    &parms,
                    &rule_tzids,
                    ignoretz,
                    tzids.as_ref(),
                    tzinfos.as_ref(),
                )?;
                if vals.len() != 1 {
                    return Err(PyValueError::new_err(
                        "Multiple DTSTART values specified:".to_string() + &value,
                    ));
                }
                dtstart_owned = Some(vals.into_iter().next().unwrap());
            }
            _ => {
                return Err(PyValueError::new_err(
                    "unsupported property: ".to_string() + &prop,
                ));
            }
        }
    }

    if forceset
        || rrulevals.len() > 1
        || !rdatevals.is_empty()
        || !exrulevals.is_empty()
        || !exdatevals.is_empty()
    {
        let rset = Py::new(py, Rruleset::new(py, cache)?)?;
        {
            let mut rs = rset.borrow_mut(py);
            for value in &rrulevals {
                let rr = parse_rfc_rrule(
                    py,
                    value,
                    dtstart_owned.as_ref(),
                    cache,
                    ignoretz,
                    tzinfos.as_ref(),
                )?;
                rs.rrules.push(rr.extract(py)?);
            }
            for value in &rdatevals {
                for datestr in value.split(',') {
                    let d = parse_datetime_str(py, datestr, ignoretz, tzinfos.as_ref())?;
                    rs.rdates.push(d.cast::<PyDateTime>()?.clone().unbind());
                }
            }
            for value in &exrulevals {
                let rr = parse_rfc_rrule(
                    py,
                    value,
                    dtstart_owned.as_ref(),
                    cache,
                    ignoretz,
                    tzinfos.as_ref(),
                )?;
                rs.exrules.push(rr.extract(py)?);
            }
            for d in &exdatevals {
                rs.exdates.push(d.cast::<PyDateTime>()?.clone().unbind());
            }
            if compatible {
                if let Some(d) = &dtstart_owned {
                    rs.rdates.push(d.cast::<PyDateTime>()?.clone().unbind());
                }
            }
        }
        Ok(rset.into_any())
    } else {
        parse_rfc_rrule(
            py,
            &rrulevals[0],
            dtstart_owned.as_ref(),
            cache,
            ignoretz,
            tzinfos.as_ref(),
        )
    }
}

// ---------------------------------------------------------------------------
// rruleset
// ---------------------------------------------------------------------------

struct Source {
    cur: Option<(Civil, Option<Py<PyTzInfo>>)>,
    it: Box<dyn Iterator<Item = (Civil, Option<Py<PyTzInfo>>)> + Send>,
}

impl Source {
    fn new(it: Box<dyn Iterator<Item = (Civil, Option<Py<PyTzInfo>>)> + Send>) -> Source {
        let mut s = Source { cur: None, it };
        s.advance();
        s
    }
    fn advance(&mut self) {
        self.cur = self.it.next();
    }
}

fn argmin(v: &[Source]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, s) in v.iter().enumerate() {
        if let Some((c, _)) = &s.cur {
            if best.is_none() || *c < v[best.unwrap()].cur.as_ref().unwrap().0 {
                best = Some(i);
            }
        }
    }
    best
}

fn prune(v: &mut Vec<Source>) {
    v.retain(|s| s.cur.is_some());
}

pub struct MergeState {
    rlist: Vec<Source>,
    exlist: Vec<Source>,
    lastdt: Option<Civil>,
    total: i64,
}

impl MergeState {
    fn next(&mut self) -> Option<(Civil, Option<Py<PyTzInfo>>)> {
        loop {
            prune(&mut self.rlist);
            if self.rlist.is_empty() {
                return None;
            }
            let i = argmin(&self.rlist).unwrap();
            let rc = self.rlist[i].cur.as_ref().unwrap().0;
            if self.lastdt != Some(rc) {
                loop {
                    prune(&mut self.exlist);
                    let j = match argmin(&self.exlist) {
                        Some(j) => j,
                        None => break,
                    };
                    if self.exlist[j].cur.as_ref().unwrap().0 < rc {
                        self.exlist[j].advance();
                    } else {
                        break;
                    }
                }
                let excluded = {
                    prune(&mut self.exlist);
                    match argmin(&self.exlist) {
                        Some(j) => self.exlist[j].cur.as_ref().unwrap().0 == rc,
                        None => false,
                    }
                };
                self.lastdt = Some(rc);
                if !excluded {
                    let tz = self.rlist[i].cur.as_ref().unwrap().1.clone();
                    self.rlist[i].advance();
                    self.total += 1;
                    return Some((rc, tz));
                }
            }
            self.rlist[i].advance();
        }
    }
}

pub struct RsetCache {
    pub items: Vec<(Civil, Option<Py<PyTzInfo>>)>,
    pub complete: bool,
    pub gen: Option<MergeState>,
    pub len: Option<i64>,
}

#[pyclass(module = "rust_rrule", name = "rruleset", subclass, dict)]
pub struct Rruleset {
    pub rrules: Vec<Py<Rrule>>,
    pub rdates: Vec<Py<PyDateTime>>,
    pub exrules: Vec<Py<Rrule>>,
    pub exdates: Vec<Py<PyDateTime>>,
    pub cache: bool,
    pub state: Arc<Mutex<RsetCache>>,
    pub cache_lock: Py<PyAny>,
    pub cache_gen: Py<PyAny>,
}

impl Rruleset {
    fn new(py: Python<'_>, cache: bool) -> PyResult<Rruleset> {
        let cache_lock = py.import("threading")?.getattr("Lock")?.call0()?.unbind();
        let cache_gen = py.import("builtins")?.getattr("object")?.call0()?.unbind();
        let cache_gen = if cache { cache_gen } else { py.None() };
        Ok(Rruleset {
            rrules: Vec::new(),
            rdates: Vec::new(),
            exrules: Vec::new(),
            exdates: Vec::new(),
            cache,
            state: Arc::new(Mutex::new(RsetCache {
                items: Vec::new(),
                complete: false,
                gen: None,
                len: None,
            })),
            cache_lock,
            cache_gen,
        })
    }

    fn invalidate(&self) {
        let mut st = self.state.lock().unwrap();
        st.items.clear();
        st.complete = false;
        st.gen = None;
        st.len = None;
    }

    fn iter_handle(&self, py: Python<'_>) -> RsetIter {
        if !self.cache {
            return RsetIter::Plain(self.make_state(py));
        }
        let need_gen = {
            let st = self.state.lock().unwrap();
            !st.complete && st.gen.is_none()
        };
        if need_gen {
            let gen = self.make_state(py);
            let mut st = self.state.lock().unwrap();
            if !st.complete && st.gen.is_none() {
                st.gen = Some(gen);
            }
        }
        RsetIter::Cached {
            state: self.state.clone(),
            idx: 0,
        }
    }

    fn make_state(&self, py: Python<'_>) -> MergeState {
        let mut rlist: Vec<Source> = Vec::new();

        let mut rdates: Vec<(Civil, Option<Py<PyTzInfo>>)> = Vec::new();
        for d in &self.rdates {
            let b = d.bind(py);
            let c = civil_from_datetime(b, false);
            let tz = b.get_tzinfo().map(|t| t.unbind());
            rdates.push((c, tz));
        }
        rdates.sort_by(|a, b| a.0.cmp(&b.0));
        if !rdates.is_empty() {
            let tzs: Vec<Option<Py<PyTzInfo>>> = rdates.iter().map(|x| x.1.clone()).collect();
            let cs: Vec<Civil> = rdates.iter().map(|x| x.0).collect();
            rlist.push(Source::new(Box::new(
                cs.into_iter().zip(tzs).map(|(c, tz)| (c, tz)),
            )));
        }
        for rr in &self.rrules {
            let r = rr.borrow(py);
            let tz = r.tzinfo.clone();
            let it = RuleIter::new(r.rule.clone()).map(move |c| (c, tz.clone()));
            rlist.push(Source::new(Box::new(it)));
        }

        let mut exlist: Vec<Source> = Vec::new();
        let mut exdates: Vec<(Civil, Option<Py<PyTzInfo>>)> = Vec::new();
        for d in &self.exdates {
            let b = d.bind(py);
            let c = civil_from_datetime(b, false);
            let tz = b.get_tzinfo().map(|t| t.unbind());
            exdates.push((c, tz));
        }
        exdates.sort_by(|a, b| a.0.cmp(&b.0));
        if !exdates.is_empty() {
            let tzs: Vec<Option<Py<PyTzInfo>>> = exdates.iter().map(|x| x.1.clone()).collect();
            let cs: Vec<Civil> = exdates.iter().map(|x| x.0).collect();
            exlist.push(Source::new(Box::new(
                cs.into_iter().zip(tzs).map(|(c, tz)| (c, tz)),
            )));
        }
        for rr in &self.exrules {
            let r = rr.borrow(py);
            let tz = r.tzinfo.clone();
            let it = RuleIter::new(r.rule.clone()).map(move |c| (c, tz.clone()));
            exlist.push(Source::new(Box::new(it)));
        }

        MergeState {
            rlist,
            exlist,
            lastdt: None,
            total: 0,
        }
    }

    fn collect_all(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let mut st = self.iter_handle(py);
        let mut out = Vec::new();
        while let Some((c, tz)) = st.next() {
            out.push(to_datetime(py, &c, tz.as_ref())?);
        }
        Ok(out)
    }
}

enum RsetIter {
    Plain(MergeState),
    Cached {
        state: Arc<Mutex<RsetCache>>,
        idx: usize,
    },
}

impl RsetIter {
    fn next(&mut self) -> Option<(Civil, Option<Py<PyTzInfo>>)> {
        match self {
            RsetIter::Plain(st) => st.next(),
            RsetIter::Cached { state, idx } => loop {
                let mut st = state.lock().unwrap();
                if *idx < st.items.len() {
                    let v = st.items[*idx].clone();
                    *idx += 1;
                    return Some(v);
                }
                if st.complete {
                    return None;
                }
                let step = match st.gen.as_mut() {
                    Some(g) => {
                        let nxt = g.next();
                        Some((nxt, g.total))
                    }
                    None => None,
                };
                match step {
                    Some((Some(v), _)) => {
                        st.items.push(v);
                    }
                    Some((None, total)) => {
                        st.complete = true;
                        st.len = Some(total);
                        st.gen = None;
                    }
                    None => return None,
                }
            },
        }
    }
}

#[pymethods]
impl Rruleset {
    #[new]
    #[pyo3(signature = (cache=false))]
    fn new_py(py: Python<'_>, cache: bool) -> PyResult<Rruleset> {
        Rruleset::new(py, cache)
    }

    fn rrule(&mut self, rr: Py<Rrule>) {
        self.rrules.push(rr);
        self.invalidate();
    }
    fn rdate(&mut self, d: Py<PyDateTime>) {
        self.rdates.push(d);
        self.invalidate();
    }
    fn exrule(&mut self, rr: Py<Rrule>) {
        self.exrules.push(rr);
        self.invalidate();
    }
    fn exdate(&mut self, d: Py<PyDateTime>) {
        self.exdates.push(d);
        self.invalidate();
    }

    fn __iter__(&self, py: Python<'_>) -> PyResult<Py<RrulesetIterPy>> {
        Py::new(
            py,
            RrulesetIterPy {
                state: self.iter_handle(py),
            },
        )
    }

    fn count(&self, py: Python<'_>) -> PyResult<i64> {
        let mut st = self.iter_handle(py);
        while st.next().is_some() {}
        Ok(match &st {
            RsetIter::Plain(s) => s.total,
            RsetIter::Cached { state, .. } => {
                let st = state.lock().unwrap();
                st.len.unwrap_or(0)
            }
        })
    }

    #[pyo3(signature = (after, before, inc=false, count=1))]
    fn between(
        &self,
        py: Python<'_>,
        after: &Bound<'_, PyAny>,
        before: &Bound<'_, PyAny>,
        inc: bool,
        count: i64,
    ) -> PyResult<Vec<Py<PyAny>>> {
        let _ = count;
        let (a, _) = civil_from_arg(after, false)?;
        let (b, _) = civil_from_arg(before, false)?;
        let mut st = self.iter_handle(py);
        let mut started = false;
        let mut out = Vec::new();
        while let Some((i, tz)) = st.next() {
            let stop = if inc { i > b } else { i >= b };
            if stop {
                break;
            }
            if !started {
                let start = if inc { i >= a } else { i > a };
                if start {
                    started = true;
                    out.push(to_datetime(py, &i, tz.as_ref())?);
                }
            } else {
                out.push(to_datetime(py, &i, tz.as_ref())?);
            }
        }
        Ok(out)
    }

    #[pyo3(signature = (dt, inc=false))]
    fn before(
        &self,
        py: Python<'_>,
        dt: &Bound<'_, PyAny>,
        inc: bool,
    ) -> PyResult<Option<Py<PyAny>>> {
        let (target, _) = civil_from_arg(dt, false)?;
        let mut st = self.iter_handle(py);
        let mut last: Option<(Civil, Option<Py<PyTzInfo>>)> = None;
        while let Some((i, tz)) = st.next() {
            let stop = if inc { i > target } else { i >= target };
            if stop {
                break;
            }
            last = Some((i, tz));
        }
        match last {
            Some((c, tz)) => Ok(Some(to_datetime(py, &c, tz.as_ref())?)),
            None => Ok(None),
        }
    }

    #[pyo3(signature = (dt, inc=false))]
    fn after(
        &self,
        py: Python<'_>,
        dt: &Bound<'_, PyAny>,
        inc: bool,
    ) -> PyResult<Option<Py<PyAny>>> {
        let (target, _) = civil_from_arg(dt, false)?;
        let mut st = self.iter_handle(py);
        while let Some((i, tz)) = st.next() {
            let hit = if inc { i >= target } else { i > target };
            if hit {
                return Ok(Some(to_datetime(py, &i, tz.as_ref())?));
            }
        }
        Ok(None)
    }

    #[pyo3(signature = (dt, count=None, inc=false))]
    fn xafter(
        &self,
        py: Python<'_>,
        dt: &Bound<'_, PyAny>,
        count: Option<i64>,
        inc: bool,
    ) -> PyResult<Py<XafterIter>> {
        let (target, _) = civil_from_arg(dt, false)?;
        Py::new(
            py,
            XafterIter {
                source: XSource::Set(self.iter_handle(py)),
                target,
                inc,
                remaining: count,
            },
        )
    }

    fn __contains__(&self, py: Python<'_>, item: &Bound<'_, PyAny>) -> PyResult<bool> {
        let (target, _) = civil_from_arg(item, false)?;
        let mut st = self.iter_handle(py);
        while let Some((i, _)) = st.next() {
            if i == target {
                return Ok(true);
            }
            if i > target {
                return Ok(false);
            }
        }
        Ok(false)
    }

    fn __getitem__(&self, py: Python<'_>, item: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let all = self.collect_all(py)?;
        let list = PyList::new(py, all)?;
        Ok(list.as_any().get_item(item)?.unbind())
    }

    #[getter]
    fn _cache(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if !self.cache {
            return Ok(py.None());
        }
        let st = self.state.lock().unwrap();
        let list = PyList::empty(py);
        for (c, tz) in &st.items {
            list.append(to_datetime(py, c, tz.as_ref())?)?;
        }
        Ok(list.into_any().unbind())
    }

    #[getter]
    fn _len(&self) -> Option<i64> {
        self.state.lock().unwrap().len
    }

    #[getter]
    fn _cache_complete(&self) -> bool {
        self.state.lock().unwrap().complete
    }

    #[getter]
    fn _cache_lock(&self, py: Python<'_>) -> Py<PyAny> {
        self.cache_lock.clone_ref(py)
    }

    #[getter]
    fn _cache_gen(&self, py: Python<'_>) -> Py<PyAny> {
        self.cache_gen.clone_ref(py)
    }

    fn __reduce__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let func = py.import("rust_rrule")?.getattr("_rebuild_rruleset")?;
        let rrules = PyList::new(py, self.rrules.iter().map(|r| r.clone_ref(py)))?;
        let rdates = PyList::new(py, self.rdates.iter().map(|d| d.clone_ref(py)))?;
        let exrules = PyList::new(py, self.exrules.iter().map(|r| r.clone_ref(py)))?;
        let exdates = PyList::new(py, self.exdates.iter().map(|d| d.clone_ref(py)))?;
        let args = PyTuple::new(
            py,
            [
                rrules.into_any(),
                rdates.into_any(),
                exrules.into_any(),
                exdates.into_any(),
                pyo3::types::PyBool::new(py, self.cache)
                    .to_owned()
                    .into_any(),
            ],
        )?;
        Ok(PyTuple::new(py, [func, args.into_any()])?
            .into_any()
            .unbind())
    }
}

#[pyclass(module = "rust_rrule", name = "_rruleset_iter", unsendable)]
pub struct RrulesetIterPy {
    state: RsetIter,
}

#[pymethods]
impl RrulesetIterPy {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match self.state.next() {
            Some((c, tz)) => Ok(Some(to_datetime(py, &c, tz.as_ref())?)),
            None => Ok(None),
        }
    }
}

// ---------------------------------------------------------------------------
// pickle helpers
// ---------------------------------------------------------------------------

/// Builds the default pickle state (instance ``__dict__`` plus ``__slots__``)
/// without relying on ``object.__getstate__``, which only exists on 3.11+.
fn collect_state(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    let slots = PyDict::new(py);
    let mro = obj.get_type().getattr("__mro__")?;
    for base in mro.try_iter()? {
        let base = base?;
        let Ok(spec) = base.getattr("__slots__") else {
            continue;
        };
        let names: Vec<String> = if let Ok(name) = spec.extract::<String>() {
            vec![name]
        } else if let Ok(items) = spec.try_iter() {
            items
                .filter_map(|x| x.ok()?.extract::<String>().ok())
                .collect()
        } else {
            Vec::new()
        };
        for name in names {
            if name == "__dict__" || name == "__weakref__" {
                continue;
            }
            if let Ok(v) = obj.getattr(name.as_str()) {
                slots.set_item(name, v)?;
            }
        }
    }

    let dict = obj.getattr("__dict__").ok();
    if slots.is_empty() {
        match dict {
            Some(d) => Ok(d.unbind()),
            None => Ok(py.None()),
        }
    } else {
        let d: Bound<'_, PyAny> = match dict {
            Some(d) => d.into_any(),
            None => PyDict::new(py).into_any(),
        };
        Ok(PyTuple::new(py, [d, slots.into_any()])?.into_any().unbind())
    }
}

#[pyfunction]
#[pyo3(signature = (cls, build, state=None))]
fn _rebuild_pickle(
    _py: Python<'_>,
    cls: &Bound<'_, PyAny>,
    build: &Bound<'_, PyDict>,
    state: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let obj = cls.call((), Some(build))?;
    if let Some(state) = state {
        if !state.is_none() {
            obj.call_method1("__setstate__", (state,))?;
        }
    }
    Ok(obj.unbind())
}

#[pyfunction]
fn _rebuild_rruleset(
    py: Python<'_>,
    rrules: Vec<Py<Rrule>>,
    rdates: Vec<Py<PyDateTime>>,
    exrules: Vec<Py<Rrule>>,
    exdates: Vec<Py<PyDateTime>>,
    cache: bool,
) -> PyResult<Py<PyAny>> {
    let mut rs = Rruleset::new(py, cache)?;
    rs.rrules = rrules;
    rs.rdates = rdates;
    rs.exrules = exrules;
    rs.exdates = exdates;
    Ok(Py::new(py, rs)?.into_any())
}

// ---------------------------------------------------------------------------
// module
// ---------------------------------------------------------------------------

#[pymodule]
fn rust_rrule(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Weekday>()?;
    m.add_class::<Rrule>()?;
    m.add_class::<Rruleset>()?;
    m.add_class::<XafterIter>()?;
    m.add_function(wrap_pyfunction!(rrulestr, m)?)?;
    m.add_function(wrap_pyfunction!(_rebuild_pickle, m)?)?;
    m.add_function(wrap_pyfunction!(_rebuild_rruleset, m)?)?;

    m.add("YEARLY", FREQ_YEARLY)?;
    m.add("MONTHLY", FREQ_MONTHLY)?;
    m.add("WEEKLY", FREQ_WEEKLY)?;
    m.add("DAILY", FREQ_DAILY)?;
    m.add("HOURLY", FREQ_HOURLY)?;
    m.add("MINUTELY", FREQ_MINUTELY)?;
    m.add("SECONDLY", FREQ_SECONDLY)?;

    let py = m.py();
    let mut weekdays = Vec::new();
    for (i, name) in WEEKDAY_CODES.iter().enumerate() {
        let obj = Py::new(
            py,
            Weekday {
                weekday: i as i64,
                n: None,
            },
        )?;
        m.add(*name, obj.clone_ref(py))?;
        weekdays.push(obj);
    }
    m.add("weekdays", PyTuple::new(py, weekdays)?)?;
    Ok(())
}
