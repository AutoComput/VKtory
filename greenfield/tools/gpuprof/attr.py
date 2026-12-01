#!/usr/bin/env python3
"""attr.py <run dir> [k] [--names names.tsv (from names.py; default ./names.tsv)] [--top N] [--class REGEX]: GPU time of one profiled frame (gpuprof.rs
`gpuprof op`/`gpuprof pipe` lines in vk.log; k = which profiled frame, default the last) attributed to what it renders,
by the title's own shader names (names.py). Prints: totals per op kind, per class (character vs rest, see CLASSES),
per shader family (entry name without its hash), per pass, and the character ops per pass. Sums are serialised
upper bounds (gpuprof marks wait for the work before them)."""
import re, sys, collections, os
from classes import label
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from frames import load_frames
args = [a for a in sys.argv[1:]]
def opt(name, default):
    if name in args:
        i = args.index(name); v = args[i + 1]; del args[i:i + 2]; return v
    return default
names_path = opt('--names', 'names.tsv')
top = int(opt('--top', '30'))
show = opt('--class', None)
D = args[0]; K = int(args[1]) if len(args) > 1 else -1
names = {}
for l in open(names_path):
    st, h, n = l.rstrip('\n').split('\t')
    names[h] = re.sub(r'_[0-9a-f]{8}(_Wrapped)?$', '', n)
frames = load_frames(D)
F = frames[K]
print(f"{D}: frame {K if K >= 0 else len(frames) + K} of {len(frames)}; {F['head']}")
for c in F.get('classes', []): print('  ' + c)

# Character classes: the title's names. Geometry with a Skin/skinned vertex stage, Ped pixel stages, hair strand and
# cloth simulation compute, subsurface (SSS) screen passes.
by_kind = collections.Counter(); by_kind_n = collections.Counter()
by_cl = collections.defaultdict(lambda: [0.0, 0]); by_fam = collections.defaultdict(lambda: [0.0, 0, 0.0, ''])
by_pass = collections.defaultdict(lambda: [0.0, 0, collections.Counter()])
total = 0.0
for i, kind, lst, ps, pipe, us in F['ops']:
    cl, fam = label(F['pipe'].get(pipe, []), names)
    total += us; by_kind[kind] += us; by_kind_n[kind] += 1
    by_cl[cl][0] += us; by_cl[cl][1] += 1
    f = by_fam[fam]; f[0] += us; f[1] += 1; f[2] = max(f[2], us); f[3] = cl
    p = by_pass[ps]; p[0] += us; p[1] += 1; p[2][cl] += us
print(f"\nops {len(F['ops'])}, {total/1e3:.2f} ms in op spans")
for k, v in by_kind.most_common(): print(f"  {k:10s} {v/1e3:7.2f} ms {by_kind_n[k]:6d} ops")
print("\nby class:")
for c, (us, n) in sorted(by_cl.items(), key=lambda x: -x[1][0]): print(f"  {us/1e3:7.2f} ms {100*us/total:5.1f}% {n:6d} ops  {c}")
ch = sum(v[0] for c, v in by_cl.items() if c.startswith('char:'))
chn = sum(v[1] for c, v in by_cl.items() if c.startswith('char:'))
print(f"  => character total {ch/1e3:.2f} ms ({100*ch/total:.1f} %) in {chn} ops (SSS not included)")
print(f"\ntop {top} shader families:")
for fam, (us, n, mx, cl) in sorted(by_fam.items(), key=lambda x: -x[1][0])[:top]:
    print(f"  {us/1e3:7.2f} ms {n:5d} ops max {mx:6.0f} us  [{cl}] {fam}")
print(f"\ntop {top} individual ops (latency-bound walks show up here):")
for i, kind, lst, ps, pipe, us in sorted(F['ops'], key=lambda x: -x[5])[:top]:
    cl, fam = label(F['pipe'].get(pipe, []), names)
    print(f"  {us:7.0f} us  {kind:8s} pass {ps:5d}  [{cl}] {fam}")

if show:
    print(f"\nfamilies of classes matching {show}:")
    for fam, (us, n, mx, cl) in sorted(by_fam.items(), key=lambda x: -x[1][0]):
        if re.search(show, cl): print(f"  {us/1e3:7.2f} ms {n:5d} ops max {mx:6.0f} us  [{cl}] {fam}")
print(f"\ntop {top} passes:")
for ps, (us, n, cc) in sorted(by_pass.items(), key=lambda x: -x[1][0])[:top]:
    main = ', '.join(f"{c.split(':')[0]}:{c.split(': ')[1][:22]} {u/1e3:.2f}" for c, u in cc.most_common(2))
    print(f"  pass {ps:5d} {us/1e3:6.2f} ms {n:5d} ops  {F['pass'].get(ps, '?')[:70]}  | {main}")
