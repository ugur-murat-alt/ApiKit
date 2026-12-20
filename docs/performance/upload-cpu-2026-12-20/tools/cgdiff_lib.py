#!/usr/bin/env python3
"""Shared helper: per-function self Ir of one callgrind output (used by cggroup.py)."""
import os
import re
import subprocess
import sys
from pathlib import Path

ANN = Path(os.environ.get("VALGRIND_PREFIX", "/usr")) / "bin/callgrind_annotate"


def self_ir(path):
    text = subprocess.run(["perl", str(ANN), "--inclusive=no", "--threshold=100", str(path)],
                          capture_output=True, text=True, check=True).stdout
    result = {}
    for line in text.splitlines():
        m = re.match(r"\s*([\d,]+)\s+\([^)]*\)\s+(.*)$", line)
        if m and ":" in m.group(2):
            name = m.group(2).split(" [")[0]
            name = name.split(":", 1)[1] if not name.startswith("0x") else name
            result[name] = result.get(name, 0) + int(m.group(1).replace(",", ""))
    return result


