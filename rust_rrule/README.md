# rust_rrule

A PyO3 port of `dateutil.rrule` (and only `rrule`). It exposes a Python
extension module named `rust_rrule` that is API-compatible with
`dateutil.rrule`:

```python
from rust_rrule import rrule, rruleset, rrulestr, weekday
from rust_rrule import YEARLY, MONTHLY, WEEKLY, DAILY, HOURLY, MINUTELY, SECONDLY
from rust_rrule import MO, TU, WE, TH, FR, SA, SU, weekdays
```

Implemented:

- `rrule` with every frequency, `interval`, `wkst`, `count`, `until`, all
  `BY*` parts, `bysetpos`, `byeaster`, and caching;
- `rruleset` with `rrule` / `rdate` / `exrule` / `exdate`, `count`, `between`,
  `before`, `after`, `xafter`, `__getitem__`, `__contains__`, and caching;
- `rrulestr` (RFC 5545 RRULE/EXRULE/RDATE/EXDATE/DTSTART lines);
- `weekday` and the usual constants;
- `pickle` and `copy.deepcopy` round trips, including subclasses of `rrule`;
- the private cache attributes used by dateutil's tests (`_cache`,
  `_cache_complete`, `_cache_gen`, `_cache_lock`, `_len`).

The recurrence engine is a direct translation of `rrule._iter` and works on
proleptic-Gregorian wall-clock values, so it does not depend on `chrono`,
`datetime` internals, or the C `datetime` API beyond converting values in and
out.

## Building

```bash
cd rust_rrule
cargo build --release
```

Then put the shared library on `PYTHONPATH` under the name Python expects:

```bash
suffix=$(python3-config --extension-suffix 2>/dev/null || \
         python3 -c 'import sysconfig; print(sysconfig.get_config_var("EXT_SUFFIX"))')
cp target/release/librust_rrule.so "/path/to/site/rust_rrule${suffix}"
```

Alternatively install it into a virtualenv with maturin:

```bash
cd rust_rrule
uvx maturin develop --release
```

Python 3.9+ and PyO3 0.30 are supported.

## Tests

The authoritative test suite is dateutil's own `tests/test_rrule.py`. The
`run_upstream_tests.sh` script builds the crate, stages the extension in a
temporary directory, redirects `dateutil.rrule` to `rust_rrule`, and runs the
suite against it:

```bash
./rust_rrule/run_upstream_tests.sh
```

It needs `pytest` and `freezegun` in the running Python environment. At the
time of writing the port passes all 738 tests (1 xfail, same as the Python
implementation).

## Caveats

- `rrulestr` parses `DTSTART` / `RDATE` / `EXDATE` / `UNTIL` values with
  `dateutil.parser.parse` and resolves `TZID` names with
  `dateutil.tz.gettz`, mirroring the Python implementation. It therefore needs
  `dateutil` importable at runtime; pass `tzids=` to override the lookup.
- Timezone-aware rules attach the `dtstart` `tzinfo` to results, but the
  engine compares wall-clock values. For an aware `UNTIL`, the limit is
  converted into `dtstart`'s timezone; across a DST transition the cutoff can
  be off by the transition amount (it is exact for fixed-offset zones).
- `dateutil.rrule`'s deprecated behaviour of accepting both `count` and
  `until` is preserved (with the same `DeprecationWarning`).
