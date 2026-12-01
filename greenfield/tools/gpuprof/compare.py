#!/usr/bin/env python3
"""Compare GPU profiles: multi-frame summary of one run, or A/B of two runs.

Usage: compare.py <runA> [runB] --names names.tsv [--top N]

Loads every profiled frame with frames.py, classifies each op by the title's
shader names (the same classes.py as attr.py), and reports the mean per frame.
The `sync` class (barriers + descriptor copies) is outside the op spans, so it
is reported beside them and in the A/B delta. With two runs, reports A, B and
B-A for every class, family and pass, sorted by the size of the change. Pass
numbers are assigned per frame: pass-level deltas only mean something for the
same scene at the same point. All times are serialised upper bounds.
"""
import collections
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from frames import load_frames
from classes import label

args = sys.argv[1:]


def opt(name, default):
    if name in args:
        i = args.index(name)
        v = args[i + 1]
        del args[i:i + 2]
        return v
    return default


names_path = opt('--names', 'names.tsv')
top = int(opt('--top', '20'))
runs = [a for a in args if not a.startswith('--')]
if not runs or len(runs) > 2:
    raise SystemExit(__doc__)

names = {}
for line in open(names_path):
    stage, h, n = line.rstrip('\n').split('\t')
    names[h] = re.sub(r'_[0-9a-f]{8}(_Wrapped)?$', '', n)


def summarize(run):
    """Return (n, op totals, marked totals, classes, families, passes); times in us/frame."""
    frames = load_frames(run)
    if not frames:
        raise SystemExit(f'{run}: no profiled frames (touch <run>/shot.gpuprof during a run)')
    totals, marked = [], []
    by_cl = collections.defaultdict(float)
    by_fam = collections.defaultdict(float)
    by_pass = collections.defaultdict(lambda: [0.0, collections.defaultdict(float)])
    by_list = collections.defaultdict(float)
    for f in frames:
        total, sync = 0.0, 0.0
        for _, _, lst, ps, pipe, us in f['ops']:
            cl, fam = label(f['pipe'].get(pipe, []), names)
            total += us
            by_cl[cl] += us
            by_fam[fam] += us
            by_pass[ps][0] += us
            by_pass[ps][1][fam] += us
            by_list[lst] += us
        for line in f.get('classes', []):
            m = re.search(r'gpuprof class sync: .*: ([0-9.]+) ms,', line)
            if m:
                sync += float(m.group(1)) * 1000
        totals.append(total)
        marked.append(total + sync)
    n = len(frames)
    div = lambda d: {k: v / n for k, v in d.items()}
    passes = {k: (v[0] / n, v[1]) for k, v in by_pass.items()}
    return n, totals, marked, div(by_cl), div(by_fam), passes, div(by_list)


A = summarize(runs[0])
if len(runs) == 1:
    n, totals, marked, cls, fam, passes, lists = A
    ordered = sorted(totals)
    print(f'{runs[0]}: {n} profiled frames; op spans {min(totals)/1e3:.2f}-{max(totals)/1e3:.2f} ms, mean {sum(totals)/n/1e3:.2f} ms/frame')
    print(f'  with barriers + descriptor copies: {sum(marked)/n/1e3:.2f} ms/frame')
    print(f'  op-span percentiles: p50 {ordered[len(ordered)//2]/1e3:.2f} ms, p90 {ordered[min(len(ordered)-1, int(len(ordered)*0.9))]/1e3:.2f} ms')
    print('\nmean ms/frame by title list:')
    for k, v in sorted(lists.items(), key=lambda x: -x[1])[:top]:
        print(f'  {v/1e3:7.2f}  list {k}')
    for title, src in [('class', cls), ('family', fam), ('pass', passes)]:
        print(f'\nmean ms/frame by {title}:')
        for k, v in sorted(src.items(), key=lambda x: -(x[1][0] if title == 'pass' else x[1]))[:top]:
            if title == 'pass':
                f = max(v[1].items(), key=lambda x: -x[1])[0] if v[1] else '?'
                print(f'  {v[0]/1e3:7.2f}  pass {k}  {f}')
            else:
                print(f'  {v/1e3:7.2f}  {k}')
else:
    B = summarize(runs[1])
    print(f'A {runs[0]}: {A[0]} frames, {sum(A[1])/A[0]/1e3:.2f} ms/frame op spans ({sum(A[2])/A[0]/1e3:.2f} with sync)')
    print(f'B {runs[1]}: {B[0]} frames, {sum(B[1])/B[0]/1e3:.2f} ms/frame op spans ({sum(B[2])/B[0]/1e3:.2f} with sync)')
    delta = sum(B[1]) / B[0] - sum(A[1]) / A[0]
    print(f'B-A total: {delta/1e3:+.2f} ms/frame ({100*delta/(sum(A[1])/A[0]):+.1f}%)')
    print(f'B-A with sync: {(sum(B[2])/B[0] - sum(A[2])/A[0])/1e3:+.2f} ms/frame')
    for i, title in [(3, 'class'), (4, 'family'), (5, 'pass'), (6, 'list')]:
        keys = set(A[i]) | set(B[i])
        rows = []
        for k in keys:
            a = A[i].get(k, [0.0, {}])[0] if i == 5 else A[i].get(k, 0.0)
            b = B[i].get(k, [0.0, {}])[0] if i == 5 else B[i].get(k, 0.0)
            rows.append((b - a, k, a, b))
        print(f'\n{title}: largest changes (B-A):')
        if title == 'pass':
            print('  (pass numbers are per-frame: compare only the same scene point)')
        if title == 'list':
            print('  (list numbers are the list\'s order in its frame, like pass numbers: compare only the same scene point)')
        for d, k, a, b in sorted(rows, key=lambda x: -abs(x[0]))[:top]:
            print(f'  {d/1e3:+7.2f} ms  A {a/1e3:6.2f}  B {b/1e3:6.2f}  {k}')
