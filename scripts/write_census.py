"""Joins a VKB_WRITE_CENSUS=1 run's two halves: the title's allocations (err.txt, `xmem census:` lines, victory-hle
xmem/census.rs) and the ranges the GPU writes and the CPU write reports (vk.log, `vkback write census:` lines,
vkback vramcopy/census.rs; the last complete dump is used).

Usage: python scripts/write_census.py <run folder> [--all] [--csv out.csv]

One row per allocation (`alloc`) and per placeholder piece (`piece`): its range, size, the kind, flags and
protection the title passed (raw hex; WC = protection bit 0x400, write-combined), whether it is a placeholder
that XMemMapPhysicalPages fills (and its map calls), the bytes covered by GPU-write registrations of reason 0
(unordered views), 4 (buffers made for unordered access), 0 or 4, 6 (stores by address), 1 (copies), the CPU write
reports (64 KiB blocks) in it, and of those in blocks covered by reason 0 or 4: reported before the first such
registration of the block and after it. Without --all only rows with a GPU-written byte or a CPU report are shown.

`~` after the CPU counts: a CPU row of vk.log reaches past the allocation and its counts were shared by the bytes
of overlap (rows merge adjacent blocks). `reused`: another allocation was made over some of the same addresses
(vkback's counts are not split by time). Totals for addresses outside every allocation come last.
"""

import argparse
import bisect
import csv
import os
import re
import sys

REASONS = [0, 4, 6, 1]
PE_TAG = "xmem census: "
VK_TAG = "vkback write census: "


def lines_of(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            yield line.rstrip("\n")


def parse_pe(path):
    allocs, pieces, defaults, maps, frees, unlisted = [], [], [], {}, [], 0
    for line in lines_of(path):
        i = line.find(PE_TAG)
        if i < 0:
            continue
        w = line[i + len(PE_TAG):].split()
        if not w:
            continue
        if w[0] == "alloc":
            allocs.append({"what": "alloc", "seq": int(w[1]), "at": int(w[2], 16), "size": int(w[3], 16), "kind": w[5], "flags": w[7],
                           "protect": w[9], "placeholder": w[11] == "1", "given": w[13] == "1"})
        elif w[0] == "piece":
            pieces.append({"what": "piece", "seq": int(w[1]), "at": int(w[2], 16), "size": int(w[3], 16), "kind": "", "flags": "",
                           "protect": w[5], "placeholder": True, "given": True})
        elif w[0] == "default":
            defaults.append((int(w[1]), int(w[2], 16), w[5]))
        elif w[0] == "free":
            frees.append((int(w[1]), int(w[2], 16)))
        elif w[0] == "maps":
            maps[int(w[1], 16)] = (int(w[3]), int(w[5]))
        elif w[0] == "not" and w[1] == "listed":
            unlisted = max(unlisted, int(w[2]))
    freed_at = {}
    for seq, at in frees:
        freed_at.setdefault(at, []).append(seq)
    # A `default` line belongs to the last `alloc` at its address before it.
    by_at = {}
    for a in allocs:
        a["attributes"] = ""
        by_at.setdefault(a["at"], []).append(a)
    for seq, at, attributes in defaults:
        before = [a for a in by_at.get(at, []) if a["seq"] < seq]
        if before:
            before[-1]["attributes"] = attributes
    for a in allocs:
        a["maps"] = maps.get(a["at"])
        a["freed"] = any(seq > a["seq"] for seq in freed_at.get(a["at"], []))
    for p in pieces:
        p["attributes"], p["maps"], p["freed"] = "", None, False
    return allocs, pieces, unlisted


def parse_vk(path):
    gpu = {r: [] for r in REASONS}
    gpu_unlisted = {r: 0 for r in REASONS}
    cpu, cpu_unlisted = [], 0
    done = None
    summary = ""
    for line in lines_of(path):
        i = line.find(VK_TAG)
        if i < 0:
            continue
        rest = line[i + len(VK_TAG):]
        w = rest.split()
        if not w:
            continue
        if w[0] == "dump":
            summary = rest
        elif w[0] == "gpu" and w[1] == "reset":
            gpu = {r: [] for r in REASONS}
            gpu_unlisted = {r: 0 for r in REASONS}
        elif w[0] == "gpu" and len(w) > 3 and w[2] == "not":
            gpu_unlisted[int(w[1])] = int(w[6])
        elif w[0] == "gpu":
            gpu[int(w[1])].append((int(w[2], 16), int(w[3], 16)))
        elif w[0] == "cpu" and w[1] == "reset":
            cpu, cpu_unlisted = [], 0
        elif w[0] == "cpu" and w[1] == "not":
            cpu_unlisted = int(w[3])
        elif w[0] == "cpu":
            cpu.append((int(w[1], 16), int(w[2], 16), int(w[4]), int(w[6]), int(w[8]), int(w[10])))
        elif w[0] == "end":
            done = ({r: sorted(v) for r, v in gpu.items()}, dict(gpu_unlisted), sorted(cpu), cpu_unlisted, summary)
    return done


def overlaps(sorted_ranges, starts, a, e):
    """(start, end) pieces of the sorted disjoint `sorted_ranges` inside [a, e)."""
    out = []
    i = max(bisect.bisect_right(starts, a) - 1, 0)
    while i < len(sorted_ranges) and sorted_ranges[i][0] < e:
        s, t = sorted_ranges[i]
        lo, hi = max(s, a), min(t, e)
        if lo < hi:
            out.append((lo, hi))
        i += 1
    return out


def union_bytes(pieces):
    total, end = 0, None
    for s, t in sorted(pieces):
        if end is None or s >= end:
            total += t - s
            end = t
        elif t > end:
            total += t - end
            end = t
    return total


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("run", help="run folder holding err.txt and vk.log")
    ap.add_argument("--all", action="store_true", help="every allocation, also those nothing wrote")
    ap.add_argument("--csv", help="also write the rows to this CSV file")
    args = ap.parse_args()
    allocs, pieces, pe_unlisted = parse_pe(os.path.join(args.run, "err.txt"))
    vk = parse_vk(os.path.join(args.run, "vk.log"))
    if vk is None:
        sys.exit("vk.log has no complete `vkback write census` dump (run longer than 30 s with VKB_WRITE_CENSUS=1)")
    gpu, gpu_unlisted, cpu, cpu_unlisted, summary = vk
    starts = {r: [s for s, _ in gpu[r]] for r in REASONS}
    cpu_starts = [c[0] for c in cpu]
    # Allocations over the same addresses as another one: by start, the furthest end before each, the next start.
    by_start = sorted((a["at"], a["at"] + a["size"], a["seq"]) for a in allocs)
    reused_seqs, reach = set(), None
    for i, (s, e, seq) in enumerate(by_start):
        if (reach is not None and reach > s) or (i + 1 < len(by_start) and by_start[i + 1][0] < e):
            reused_seqs.add(seq)
        reach = e if reach is None else max(reach, e)
    print(f"vk.log: {summary}")
    if pe_unlisted:
        print(f"err.txt: {pe_unlisted} allocation lines not listed (MAX_ROWS); their memory counts as outside")
    for r in REASONS:
        if gpu_unlisted[r]:
            print(f"vk.log: reason {r}: {gpu_unlisted[r]} ranges not listed; their bytes are missing below")
    if cpu_unlisted:
        print(f"vk.log: {cpu_unlisted} CPU-reported blocks not listed; their reports are missing below")

    rows = []
    for a in allocs + pieces:
        lo, hi = a["at"], a["at"] + a["size"]
        cov = {r: overlaps(gpu[r], starts[r], lo, hi) for r in REASONS}
        reports = before = after = 0.0
        approx = False
        for i in range(max(bisect.bisect_right(cpu_starts, lo) - 1, 0), len(cpu)):
            s, t, mask, n, b, af = cpu[i]
            if s >= hi:
                break
            o = min(t, hi) - max(s, lo)
            if o <= 0:
                continue
            f = o / (t - s)
            approx |= f < 1
            reports += n * f
            if mask & 3:
                before += b * f
                after += af * f
        reused = a["what"] == "alloc" and a["seq"] in reused_seqs
        rows.append({
            "what": a["what"], "seq": a["seq"], "start": f"{lo:#x}", "end": f"{hi:#x}", "size": a["size"], "kind": a["kind"], "flags": a["flags"],
            "protect": a["protect"], "wc": int(a["protect"], 16) & 0x400 != 0, "placeholder": a["placeholder"],
            "maps": a["maps"][0] if a["maps"] else 0, "attributes": a["attributes"], "freed": a["freed"], "reused": reused,
            "b0": union_bytes(cov[0]), "b4": union_bytes(cov[4]), "b04": union_bytes(cov[0] + cov[4]), "b6": union_bytes(cov[6]), "b1": union_bytes(cov[1]),
            "cpu": reports, "before": before, "after": after, "approx": approx,
        })

    shown = [r for r in rows if args.all or r["b04"] or r["b6"] or r["b1"] or r["cpu"]]
    shown.sort(key=lambda r: (-r["after"], -r["b04"], -r["cpu"], int(r["start"], 16)))
    head = f"{'what':5} {'start':>14} {'end':>14} {'size':>12} {'kind':>10} {'flags':>8} {'protect':>8} WC PH {'maps':>6} {'UA(0)':>11} {'UAbuf(4)':>11} {'0|4':>11} {'addr(6)':>11} {'copy(1)':>11} {'cpu':>8} {'before':>8} {'after':>8} notes"
    print(head)
    for r in shown:
        notes = " ".join(n for n, on in [("~", r["approx"]), ("reused", r["reused"]), ("freed", r["freed"]), (f"attr={r['attributes']}", r["attributes"])] if on)
        print(f"{r['what']:5} {r['start']:>14} {r['end']:>14} {r['size']:>12} {r['kind']:>10} {r['flags']:>8} {r['protect']:>8} "
              f"{'y' if r['wc'] else '-':>2} {'y' if r['placeholder'] else '-':>2} {r['maps']:>6} {r['b0']:>11} {r['b4']:>11} {r['b04']:>11} {r['b6']:>11} {r['b1']:>11} "
              f"{r['cpu']:>8.0f} {r['before']:>8.0f} {r['after']:>8.0f} {notes}")

    # By protection (allocs only: pieces lie inside placeholder allocs).
    print("\nby protection (alloc rows): count, bytes, bytes 0|4, CPU reports, after")
    agg = {}
    for r in rows:
        if r["what"] != "alloc":
            continue
        k = agg.setdefault(r["protect"], [0, 0, 0, 0.0, 0.0])
        k[0] += 1
        k[1] += r["size"]
        k[2] += r["b04"]
        k[3] += r["cpu"]
        k[4] += r["after"]
    for p, k in sorted(agg.items(), key=lambda kv: -kv[1][2]):
        print(f"  protect {p:>8}: {k[0]:>6} allocations, {k[1]:>14} B, 0|4 {k[2]:>12} B, cpu {k[3]:>9.0f}, after {k[4]:>9.0f}")

    # Outside every allocation.
    spans = sorted((a["at"], a["at"] + a["size"]) for a in allocs)
    merged = []
    for s, e in spans:
        if merged and s <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], e)
        else:
            merged.append([s, e])
    mstarts = [m[0] for m in merged]

    def inside(s, e):
        return union_bytes(overlaps([tuple(m) for m in merged], mstarts, s, e))

    print("\noutside every allocation:")
    for r in REASONS:
        out = sum((e - s) - inside(s, e) for s, e in gpu[r])
        print(f"  reason {r}: {out} B GPU-written")
    out_cpu = out_after = 0.0
    for s, t, mask, n, b, af in cpu:
        f = 1 - inside(s, t) / (t - s)
        out_cpu += n * f
        out_after += af * f if mask & 3 else 0
    print(f"  CPU reports {out_cpu:.0f}, after {out_after:.0f}")

    if args.csv:
        with open(args.csv, "w", newline="", encoding="utf-8") as f:
            w = csv.DictWriter(f, fieldnames=list(rows[0].keys()) if rows else ["what"])
            w.writeheader()
            for r in sorted(rows, key=lambda r: int(r["start"], 16)):
                w.writerow(r)
        print(f"\nrows written to {args.csv}")


if __name__ == "__main__":
    main()
