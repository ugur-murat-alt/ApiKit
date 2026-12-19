#!/usr/bin/env python3
"""Decompose the resident pages of a server's own executable mapping.

For every variant (binary + optional --active) and trial, in a balanced
rotation, start one fresh owned server process and take three snapshots:
listen (right after the LISTEN line), first (after one complete GET /json) and
load (after 100 warmup + 500 complete GET /json on one keepalive connection,
connection closed). Each snapshot reads /proc/PID/smaps (Rss of the mappings
whose inode/device equal /proc/PID/exe) and /proc/PID/pagemap (present bit per
page of those mappings). The present-page count must equal the smaps Rss sum.

Each resident page is attributed to its ELF section and, for code and data
with symbols, proportionally to the bytes of the symbols overlapping it,
grouped by crate (first path component of the demangled name; for
`<A as B>::f`, A's crate unless A is a primitive/std type, then B's).
Attribution is a heuristic: generic code is credited to the crate that
defines the function, not to the crate that instantiated it.

Usage: measure.py --out DIR --trials N name=BINARY[:active] ...
"""
import argparse
import bisect
import http.client
import json
import os
from pathlib import Path
import re
import selectors
import signal
import statistics
import struct
import subprocess
import time

PAGE = 4096
DETAILED = {"apikit", "apikit_core", "axum", "hyper", "hyper_util", "tokio", "tower", "tower_http", "serde_json"}
WARMUP, REQUESTS = 100, 500
STD_CRATES = {"core", "alloc", "std", "hashbrown", "panic_unwind", "std_detect",
              "rustc_demangle", "addr2line", "gimli", "miniz_oxide", "object", "adler2", "memchr"}
PRIMITIVE = re.compile(r"^(&|\*const |\*mut |dyn |\[|\(|[iu](8|16|32|64|128|size)\b|f32|f64|bool|char|str\b)")


def elf_layout(binary):
    segments, sections = [], []
    for line in subprocess.check_output(["readelf", "-lW", binary], text=True).splitlines():
        parts = line.split()
        if parts and parts[0] == "LOAD":
            offset, vaddr = int(parts[1], 16), int(parts[2], 16)
            filesz, memsz = int(parts[4], 16), int(parts[5], 16)
            segments.append({"offset": offset, "vaddr": vaddr, "filesz": filesz, "memsz": memsz,
                             "flags": " ".join(parts[6:-1])})
    for line in subprocess.check_output(["readelf", "-SW", binary], text=True).splitlines():
        match = re.match(r"\s*\[\s*\d+\]\s+(\S+)\s+(\S+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)", line)
        if match and match.group(1) != "NULL":
            name, kind, addr, off, size = match.groups()
            if int(addr, 16) and int(size, 16):
                sections.append((int(addr, 16), int(addr, 16) + int(size, 16), name))
    sections.sort()
    return segments, sections


def crate_of(name):
    name = name.strip()
    match = re.match(r"^<(.+?) as (.+?)>::", name)
    if match:
        left, right = match.group(1), match.group(2)
        left_crate = crate_of(left)
        if PRIMITIVE.match(left) or left_crate in STD_CRATES or left_crate == "?":
            right_crate = crate_of(right)
            if right_crate != "?":
                return right_crate
        return left_crate
    name = name.lstrip("<&*").removeprefix("mut ").removeprefix("dyn ").removeprefix("const ")
    match = re.match(r"([A-Za-z_][A-Za-z0-9_]*)::", name)
    return match.group(1) if match else "?"


def symbols(binary):
    rows = []
    output = subprocess.check_output(["nm", "-C", "--defined-only", "-S", "-n", binary], text=True)
    for line in output.splitlines():
        parts = line.split(" ", 3)
        if len(parts) != 4:
            continue
        addr, size, kind, name = parts
        size = int(size, 16)
        if size == 0:
            continue
        crate = crate_of(name)
        module = crate
        if crate in DETAILED:
            inner = name.lstrip("<&")
            match = re.match(rf"{crate}::([A-Za-z_][A-Za-z0-9_]*)", inner)
            if match:
                module = f"{crate}::{match.group(1)}"
        if crate in ("apikit", "apikit_core"):
            origin = "apikit-defined"
        elif re.search(r"\bapikit(_core)?::", name):
            origin = f"apikit-instantiated:{crate}"
        elif "apikit_bench" in name:
            origin = "fixture"
        else:
            origin = f"other:{crate}"
        rows.append((int(addr, 16), int(addr, 16) + size, crate, module, origin))
    rows.sort()
    return rows


class Attributor:
    def __init__(self, binary):
        self.segments, self.sections = elf_layout(binary)
        self.symbols = symbols(binary)
        self.starts = [row[0] for row in self.symbols]
        self.section_starts = [row[0] for row in self.sections]
        self.max_size = max((row[1] - row[0] for row in self.symbols), default=0)

    def section(self, vaddr):
        index = bisect.bisect_right(self.section_starts, vaddr) - 1
        if index >= 0 and vaddr < self.sections[index][1]:
            return self.sections[index][2]
        return "(between sections)"

    def page(self, vaddr):
        """Return {section: bytes} and {crate: bytes} for one page at link vaddr."""
        end = vaddr + PAGE
        by_section = {}
        cursor = vaddr
        while cursor < end:
            index = bisect.bisect_right(self.section_starts, cursor) - 1
            if index >= 0 and cursor < self.sections[index][1]:
                stop = min(end, self.sections[index][1])
                name = self.sections[index][2]
            else:
                nxt = self.section_starts[index + 1] if index + 1 < len(self.sections) else end
                stop = min(end, max(nxt, cursor + 1))
                name = "(between sections)"
            by_section[name] = by_section.get(name, 0) + stop - cursor
            cursor = stop
        groups = ({}, {}, {})  # crate, module, origin
        low = bisect.bisect_left(self.starts, vaddr - self.max_size)
        high = bisect.bisect_left(self.starts, end)
        covered = 0
        for start, stop, *keys in self.symbols[low:high]:
            overlap = min(stop, end) - max(start, vaddr)
            if overlap > 0:
                for group, key in zip(groups, keys):
                    group[key] = group.get(key, 0) + overlap
                covered += overlap
        if covered < PAGE:
            for group in groups:
                group["(no symbol)"] = group.get("(no symbol)", 0) + PAGE - covered
        elif covered > PAGE:  # aliases overlap; normalise to one page
            groups = tuple({key: value * PAGE / covered for key, value in group.items()} for group in groups)
        return (by_section, *groups)


class Moving(RuntimeError):
    pass


def snapshot(pid, attributor):
    """Retry while the process is still faulting pages in (smaps and pagemap disagree)."""
    for attempt in range(50):
        try:
            result = snapshot_once(pid, attributor)
            result["attempts"] = attempt + 1
            return result
        except Moving:
            time.sleep(0.01)
    raise RuntimeError("mapping never stable across 50 attempts")


def snapshot_once(pid, attributor):
    exe = os.stat(f"/proc/{pid}/exe")
    device = (os.major(exe.st_dev), os.minor(exe.st_dev))
    mappings, current = [], None
    for line in Path(f"/proc/{pid}/smaps").read_text().splitlines():
        match = re.match(r"^([0-9a-f]+)-([0-9a-f]+) (\S+) ([0-9a-f]+) ([0-9a-f]+):([0-9a-f]+) (\d+)", line)
        if match:
            start, end, perms, offset, major, minor, inode = match.groups()
            current = None
            if int(inode) == exe.st_ino and (int(major, 16), int(minor, 16)) == device:
                current = {"start": int(start, 16), "end": int(end, 16), "perms": perms,
                           "offset": int(offset, 16)}
                mappings.append(current)
        elif current is not None and line.startswith("Rss:"):
            current["rss"] = int(line.split()[1]) * 1024
        elif current is not None and line.startswith("Referenced:"):
            current["referenced"] = int(line.split()[1]) * 1024
    if not mappings:
        raise RuntimeError("own executable mapping not found")
    first = attributor.segments[0]
    zero = [m for m in mappings if m["offset"] == 0]
    if first["offset"] != 0 or not zero:
        raise RuntimeError("expected first PT_LOAD and a mapping at file offset 0")
    # PIE: runtime = base + link vaddr; the offset-0 mapping starts at base + first vaddr.
    base = zero[0]["start"] - first["vaddr"]
    by_section, by_crate, by_perm, present_pages = {}, {}, {}, []
    exec_crate, exec_module, exec_origin = {}, {}, {}
    with open(f"/proc/{pid}/pagemap", "rb") as pagemap:
        for mapping in mappings:
            count = (mapping["end"] - mapping["start"]) // PAGE
            pagemap.seek(mapping["start"] // PAGE * 8)
            data = pagemap.read(count * 8)
            present = 0
            for index, (entry,) in enumerate(struct.iter_unpack("<Q", data)):
                if not entry >> 63 & 1:
                    continue
                present += 1
                vaddr = mapping["start"] + index * PAGE - base
                present_pages.append(vaddr)
                sections, crates, modules, origins = attributor.page(vaddr)
                for key, value in sections.items():
                    by_section[key] = by_section.get(key, 0) + value
                for key, value in crates.items():
                    by_crate[key] = by_crate.get(key, 0) + value
                if "x" in mapping["perms"]:
                    for key, value in crates.items():
                        exec_crate[key] = exec_crate.get(key, 0) + value
                    for key, value in modules.items():
                        exec_module[key] = exec_module.get(key, 0) + value
                    for key, value in origins.items():
                        exec_origin[key] = exec_origin.get(key, 0) + value
            if present * PAGE != mapping["rss"]:
                raise Moving(f"pagemap {present * PAGE} != smaps Rss {mapping['rss']}")
            by_perm[mapping["perms"]] = by_perm.get(mapping["perms"], 0) + present * PAGE
    return {"own_rss": sum(m["rss"] for m in mappings), "own_exec_rss": sum(m["rss"] for m in mappings if "x" in m["perms"]),
            "own_referenced": sum(m["referenced"] for m in mappings),
            "own_exec_referenced": sum(m["referenced"] for m in mappings if "x" in m["perms"]),
            "by_perm": by_perm, "by_section": by_section, "by_crate": by_crate,
            "exec_crate": exec_crate, "exec_module": exec_module, "exec_origin": exec_origin,
            "present_pages": sorted(present_pages)}


def request(connection):
    connection.request("GET", "/json")
    response = connection.getresponse()
    body = response.read()
    if response.status != 200 or not body:
        raise RuntimeError(f"/json failed: {response.status}")


def run_point(binary, active, directory):
    directory.mkdir(parents=True)
    command = [binary, "--addr", "127.0.0.1:0", "--workers", "2", "--capacity", "128",
               "--resources", "0", "--timeout-ms", "2000"] + (["--active"] if active else [])
    log = (directory / "server.stderr").open("w")
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=log, text=True, start_new_session=True)
    attributor = ATTRIBUTORS[binary]
    try:
        selector = selectors.DefaultSelector()
        selector.register(process.stdout, selectors.EVENT_READ)
        if not selector.select(45):
            raise RuntimeError("startup exceeded 45 s")
        line = process.stdout.readline().strip()
        match = re.fullmatch(r"LISTEN 127\.0\.0\.1:(\d+)", line)
        if not match:
            raise RuntimeError(f"unexpected startup line {line!r}")
        port = int(match.group(1))
        points = {"listen": snapshot(process.pid, attributor)}
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        request(connection)
        connection.close()
        time.sleep(0.05)
        points["first"] = snapshot(process.pid, attributor)
        # Clear accessed bits: the load snapshot's Referenced is the code touched by the load alone.
        Path(f"/proc/{process.pid}/clear_refs").write_text("1")
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        for _ in range(WARMUP + REQUESTS):
            request(connection)
        connection.close()
        time.sleep(0.05)
        points["load"] = snapshot(process.pid, attributor)
        return points
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        log.close()


ATTRIBUTORS = {}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("variants", nargs="+")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    specs = []
    for spec in args.variants:
        name, target = spec.split("=", 1)
        active = target.endswith(":active")
        binary = str(Path(target.removesuffix(":active")).resolve())
        if binary not in ATTRIBUTORS:
            ATTRIBUTORS[binary] = Attributor(binary)
        specs.append((name, binary, active))
    results = {name: [] for name, _, _ in specs}
    for trial in range(args.trials):
        order = specs[trial % len(specs):] + specs[:trial % len(specs)]
        if trial % 2:
            order.reverse()
        for name, binary, active in order:
            load = Path("/proc/loadavg").read_text().split()[:3]
            points = run_point(binary, active, args.out / f"trial-{trial}-{name}")
            results[name].append({"trial": trial, "loadavg_before": load, "points": points,
                                  "loadavg_after": Path("/proc/loadavg").read_text().split()[:3]})
            print(f"trial {trial} {name}: " + " ".join(
                f"{key}={value['own_rss'] // 1024}K" for key, value in points.items()), flush=True)
    meta = {name: {"binary": binary, "active": active, "binary_bytes": os.stat(binary).st_size,
                   "segments": ATTRIBUTORS[binary].segments}
            for name, binary, active in specs}
    (args.out / "results.json").write_text(json.dumps({"meta": meta, "results": results}))
    summary = {}
    for name, runs in results.items():
        summary[name] = {point: {"own_rss_median_kib": statistics.median(r["points"][point]["own_rss"] for r in runs) / 1024,
                                 "own_exec_rss_median_kib": statistics.median(r["points"][point]["own_exec_rss"] for r in runs) / 1024,
                                 "own_rss_all_kib": [r["points"][point]["own_rss"] // 1024 for r in runs]}
                         for point in ("listen", "first", "load")}
    print(json.dumps(summary, indent=1))


if __name__ == "__main__":
    main()
