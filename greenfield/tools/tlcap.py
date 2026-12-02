#!/usr/bin/env python3
"""Reader for VKB_TLCAP marks (vkback tlcap.rs): frame-to-frame diffs of the UAV images target-less draws write.

    python3 greenfield/tools/tlcap.py <run dir> [--mark N] [--grid 8] [--spirv]
    python3 greenfield/tools/tlcap.py <run dir> --ring [--mark N] [--thr 6] [--png]

--ring: the look-back dump of a mark (tlring-markN: the last shown frames before F9, tlstage-markN: the target-less
images of the same presents). Finds the frames where a screen block (32x32 at 960x540) differs from both
neighbouring frames while those agree (a one-frame dropout, not motion), and lines them up with the stage images'
one-frame changes per present. --png writes each flagged frame with its neighbours (tlring-markN-<present>.png).

Copies of the target-less draws' readers' outputs (`consumer`) are compared frame to frame like after-copies.
Per image: for each frame, the texels the run changed (before -> after copy of that frame), and between the
after-copies of consecutive frames how many texels differ, their bounding box, and a coarse grid of where
(cells with differing texels marked #). A stable picture shows ~0 texels differing between frames' after-copies
where the run wrote the same thing; a race or an unordered write shows scattered differences inside the area
the run writes.
Also prints the summary lines of the mark's text file (draws, reads, nulls, barriers).
--spirv: per shader of the target-less draws' pipelines (the mark's `pipe` lines), counts from its translated SPIR-V in
the shader store (newest db/tr-*.sqlite holding it): image writes, image atomics (texel pointers), atomics by kind,
interlock begins, kills. Plain image writes from overlapping fragments are unordered; atomics are not.
"""
import argparse
import glob
import os
import re
import sqlite3
import struct
import sys

import numpy as np

COPY = re.compile(r"^copy f(\d+) run (\d+) (before|after|consumer) (0x[0-9a-f]+) (\S+) (\d+)x(\d+) layers (\d+) bpp (\d+) file (\S+)")


def load(run, c):
    path = os.path.join(run, c["file"])
    if not os.path.exists(path):
        return None
    a = np.fromfile(path, dtype=np.uint8)
    need = c["w"] * c["h"] * c["layers"] * c["bpp"]
    if a.size != need:
        print(f"  {c['file']}: {a.size} bytes, expected {need}")
        return None
    return a.reshape(c["layers"], c["h"], c["w"], c["bpp"])


def diff(a, b):
    """Texels (any byte) that differ: count, bbox (x0,y0,x1,y1) over all layers, mask."""
    m = np.any(a != b, axis=3)
    n = int(m.sum())
    if n == 0:
        return 0, None, m
    ys, xs = np.nonzero(m.any(axis=0))
    return n, (int(xs.min()), int(ys.min()), int(xs.max()), int(ys.max())), m


def grid(m, g):
    flat = m.any(axis=0)
    h, w = flat.shape
    rows = []
    for gy in range(g):
        row = ""
        for gx in range(g):
            cell = flat[gy * h // g:(gy + 1) * h // g, gx * w // g:(gx + 1) * w // g]
            row += "#" if cell.any() else "."
        rows.append(row)
    return rows


ATOMICS = {227: "Load", 228: "Store", 229: "Exchange", 230: "CompareExchange", 232: "IIncrement", 233: "IDecrement", 234: "IAdd",
           235: "ISub", 236: "SMin", 237: "UMin", 238: "SMax", 239: "UMax", 240: "And", 241: "Or", 242: "Xor", 5614: "FMin",
           5615: "FMax", 6035: "FAdd"}


def spirv_counts(code):
    w = struct.unpack(f"<{len(code) // 4}I", code[: len(code) // 4 * 4])
    c = {"image writes": 0, "image atomics": 0, "interlock": 0, "kills": 0}
    i = 5
    while i < len(w):
        n, op = w[i] >> 16, w[i] & 0xFFFF
        if op == 99:
            c["image writes"] += 1
        elif op == 60:
            c["image atomics"] += 1
        elif op in ATOMICS:
            k = "atomic " + ATOMICS[op]
            c[k] = c.get(k, 0) + 1
        elif op == 5364:
            c["interlock"] += 1
        elif op in (252, 5380, 4416):
            c["kills"] += 1
        i += max(n, 1)
    return c


def spirv_report(txt):
    dbs = sorted(glob.glob(os.path.expanduser("~/.local/share/victory/shader-store/db/tr-*.sqlite")), key=os.path.getmtime, reverse=True)
    seen = set()
    for l in txt:
        if not l.startswith("pipe "):
            continue
        for stage, h in re.findall(r'"(\w+):([0-9a-f]{32})"', l):
            if h in seen:
                continue
            seen.add(h)
            code = None
            for db in dbs:
                con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
                row = con.execute("select code from spirv where hash = ? order by base desc limit 1", (h,)).fetchone()
                con.close()
                if row:
                    code = row[0]
                    break
            if code is None:
                print(f"   {stage} {h}: not in the shader store")
                continue
            c = spirv_counts(code)
            print(f"   {stage} {h}: " + ", ".join(f"{k} {v}" for k, v in c.items()))


def ring_report(run, mk, thr, png):
    txt = os.path.join(run, f"tlring-mark{mk}.txt")
    if not os.path.exists(txt):
        print(f"== mark {mk}: no tlring-mark{mk}.txt")
        return
    lines = [l.split() for l in open(txt) if not l.startswith("#")]
    W, H = 960, 540
    frames = np.fromfile(os.path.join(run, f"tlring-mark{mk}.bin"), dtype=np.uint8).reshape(len(lines), H, W, 4)
    presents = [int(l[1]) for l in lines]
    luma = frames[..., :3].astype(np.float32) @ np.array([0.2126, 0.7152, 0.0722], dtype=np.float32)
    B = 32
    blocks = luma[:, : H // B * B, : W // B * B].reshape(len(lines), H // B, B, W // B, B).mean(axis=(2, 4))
    print(f"== mark {mk}: {len(lines)} frames (title presents {presents[0]}..{presents[-1]})")
    # Stage images per present: texels that differ from both neighbours while the neighbours agree.
    stage = {}
    st = os.path.join(run, f"tlstage-mark{mk}.txt")
    if os.path.exists(st):
        data = np.fromfile(os.path.join(run, f"tlstage-mark{mk}.bin"), dtype=np.uint8)
        for l in open(st):
            if l.startswith("#"):
                continue
            p, img, fmt, wh, layers, bpp, off, ln = l.split()
            w, h = map(int, wh.split("x"))
            a = data[int(off): int(off) + int(ln)].reshape(int(layers) * h, w, int(bpp))
            stage.setdefault(img, {})[int(p)] = (fmt, a)
    flagged = 0
    for i in range(1, len(lines) - 1):
        if presents[i + 1] - presents[i - 1] != 2:
            continue
        prev, cur, nxt = blocks[i - 1], blocks[i], blocks[i + 1]
        odd = (np.abs(cur - prev) > thr) & (np.abs(cur - nxt) > thr) & (np.abs(prev - nxt) <= thr / 2)
        if not odd.any():
            continue
        flagged += 1
        ys, xs = np.nonzero(odd)
        sign = float(np.mean((cur - (prev + nxt) / 2)[odd]))
        p = presents[i]
        notes = []
        for img, by in stage.items():
            if all(q in by for q in (p - 1, p, p + 1)):
                a0, a1, a2 = by[p - 1][1], by[p][1], by[p + 1][1]
                n = int((np.any(a1 != a0, axis=2) & np.any(a1 != a2, axis=2) & np.all(a0 == a2, axis=2)).sum())
                if n:
                    notes.append(f"{img} {by[p][0]} {n}")
        print(f"   present {p}: {int(odd.sum())} blocks one-frame {'darker' if sign < 0 else 'brighter'} by {abs(sign):.1f} (blocks x {xs.min()}-{xs.max()} y {ys.min()}-{ys.max()} of 30x16); stage one-frame texels: {', '.join(notes) or 'none'}")
        if png:
            from PIL import Image
            strip = np.concatenate([frames[i - 1, ..., :3], frames[i, ..., :3], frames[i + 1, ..., :3]], axis=1)
            Image.fromarray(strip).save(os.path.join(run, f"tlring-mark{mk}-{p}.png"))
    print(f"   frames with a one-frame block change over {thr}: {flagged}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run")
    ap.add_argument("--mark", type=int)
    ap.add_argument("--grid", type=int, default=8)
    ap.add_argument("--spirv", action="store_true")
    ap.add_argument("--ring", action="store_true")
    ap.add_argument("--thr", type=float, default=6.0)
    ap.add_argument("--png", action="store_true")
    a = ap.parse_args()
    if a.ring:
        marks = sorted(int(m.group(1)) for f in os.listdir(a.run) if (m := re.match(r"tlring-mark(\d+)\.txt$", f)))
        for mk in ([a.mark] if a.mark is not None else marks):
            ring_report(a.run, mk, a.thr, a.png)
        return
    marks = sorted(int(m.group(1)) for f in os.listdir(a.run) if (m := re.match(r"tlcap-mark(\d+)\.txt$", f)))
    if a.mark is not None:
        marks = [a.mark]
    if not marks:
        sys.exit("no tlcap-markN.txt in " + a.run)
    for mk in marks:
        txt = open(os.path.join(a.run, f"tlcap-mark{mk}.txt")).read().splitlines()
        print(f"== mark {mk}: {len(txt)} lines")
        kinds = {}
        for l in txt:
            k = l.split(" ", 1)[0]
            kinds[k] = kinds.get(k, 0) + 1
        print("   lines by kind: " + ", ".join(f"{k} {n}" for k, n in sorted(kinds.items())))
        for l in txt:
            if l.startswith(("mark ", "frame ")):
                print("   " + l)
        if a.spirv:
            spirv_report(txt)
        copies = []
        for l in txt:
            m = COPY.match(l)
            if m:
                f, run, when, img, fmt, w, h, layers, bpp, file = m.groups()
                # A reader's output copied after it (`consumer`): compared frame to frame like an after-copy.
                if when == "consumer":
                    when, run = "after", int(run) + 100000
                copies.append(dict(frame=int(f), run=int(run), when=when, img=img, fmt=fmt, w=int(w), h=int(h), layers=int(layers), bpp=int(bpp), file=file))
        by_img = {}
        for c in copies:
            by_img.setdefault(c["img"], []).append(c)
        for img, cs in by_img.items():
            c0 = cs[0]
            print(f"-- image {img} {c0['fmt']} {c0['w']}x{c0['h']} layers {c0['layers']}")
            afters = {}
            for f in sorted({c["frame"] for c in cs}):
                runs = sorted({c["run"] for c in cs if c["frame"] == f})
                for r in runs:
                    b = next((c for c in cs if c["frame"] == f and c["run"] == r and c["when"] == "before"), None)
                    e = next((c for c in cs if c["frame"] == f and c["run"] == r and c["when"] == "after"), None)
                    if b and e:
                        A, B = load(a.run, b), load(a.run, e)
                        if A is not None and B is not None:
                            n, box, _ = diff(A, B)
                            print(f"   f{f} run {r}: the run changed {n} texels, bbox {box}")
                    if e:
                        afters[(f, r)] = e
            # The k-th run of a frame that wrote this image against the k-th of the next frame.
            frames = sorted({f for f, _ in afters})
            pairs = []
            for f0, f1 in zip(frames, frames[1:]):
                r0 = sorted(r for f, r in afters if f == f0)
                r1 = sorted(r for f, r in afters if f == f1)
                pairs += [((f0, x), (f1, y)) for x, y in zip(r0, r1)]
            # A-B-A: texels equal in the first and third frame but different in the second (flicker, not motion).
            for f0, f1, f2 in zip(frames, frames[1:], frames[2:]):
                ks = [sorted(r for f, r in afters if f == x) for x in (f0, f1, f2)]
                for r0, r1, r2 in zip(*ks):
                    A, B, C = (load(a.run, afters[(f, r)]) for f, r in ((f0, r0), (f1, r1), (f2, r2)))
                    if A is None or B is None or C is None:
                        continue
                    aba = np.any(A != B, axis=3) & np.all(A == C, axis=3)
                    ys, xs = np.nonzero(aba.any(axis=0))
                    where = " ".join(f"{x},{y}" for y, x in list(zip(ys, xs))[:16])
                    print(f"   A-B-A f{f0}/f{f1}/f{f2}: {int(aba.sum())} texels (f{f0} == f{f2} != f{f1}){': ' + where if where else ''}")
            for k0, k1 in pairs:
                A, B = load(a.run, afters[k0]), load(a.run, afters[k1])
                if A is None or B is None:
                    continue
                n, box, m = diff(A, B)
                tot = m.size
                print(f"   after f{k0[0]} run {k0[1]} vs after f{k1[0]} run {k1[1]}: {n} of {tot} texels differ ({100.0 * n / tot:.3f}%), bbox {box}")
                if n:
                    for row in grid(m, a.grid):
                        print("      " + row)


if __name__ == "__main__":
    main()
