#!/usr/bin/env bash
# Run dateutil's test_rrule.py against the Rust extension.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(dirname "$here")"
python="${PYTHON:-python3}"

if [ "${PROFILE:-release}" = "debug" ]; then
    cargo build --manifest-path "$here/Cargo.toml"
    lib="$here/target/debug/librust_rrule.so"
else
    cargo build --manifest-path "$here/Cargo.toml" --release
    lib="$here/target/release/librust_rrule.so"
fi

suffix="$("$python" -c 'import sysconfig; print(sysconfig.get_config_var("EXT_SUFFIX"))')"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cp "$repo/tests/test_rrule.py" "$work/test_rrule.py"
cp "$lib" "$work/rust_rrule$suffix"

cat > "$work/conftest.py" <<EOF
import sys

sys.path.insert(0, "$work")
sys.path.insert(0, "$repo/src")

import dateutil
import rust_rrule

sys.modules["dateutil.rrule"] = rust_rrule
dateutil.rrule = rust_rrule
EOF

cd "$work"
exec "$python" -m pytest test_rrule.py -q -p no:cacheprovider \
    -W ignore::pytest.PytestUnknownMarkWarning "$@"
