"""Classify a profiled pipeline by the title's shader entry names (shared by attr.py and compare.py)."""
import re


def label(shaders, names):
    sh = shaders
    nm = {st: names.get(h, h[:8]) for st, h in sh}
    geo = nm.get('mesh') or nm.get('vertex') or ''
    px = nm.get('pixel', ''); cs = nm.get('compute', '')
    fam = cs or (geo + ('|' + px if px else ''))
    if cs:
        if cs.startswith('BVH_'): cl = 'RT: BVH refit (dynamic geometry)' if re.search(r'Refit|Reload|CopyForBVHUpdate', cs) else 'RT: BVH build / sort (BvhBuilder)'
        elif re.search(r'Strand|VisHair|SolvePer|WavePerSpline|PreSkinSim|InitSimBuffer|UpdatePosePosition|EstimateStartPosition', cs): cl = 'char: hair/cloth sim (compute)'
        elif re.search(r'Hair', cs): cl = 'char: hair (compute, other)'
        elif re.search(r'^CS_SSS|SSS', cs): cl = 'char?: subsurface SSS (screen)'
        elif re.search(r'Skin', cs): cl = 'char: skinning (compute)'
        elif re.search(r'ScreenProbes|FinalGather|Gather|RayBin|TraceRays|Raytracing|BVH|RTShadow|TraceShadow|Primary_', cs): cl = 'rest: RT / GI compute'
        elif re.search(r'Shadow', cs): cl = 'rest: shadow compute'
        elif re.search(r'Batch|Cull|Visibility|VertexProcessing|Subdivision', cs): cl = 'rest: culling / geometry compute'
        else: cl = 'rest: other compute'
    elif re.search(r'Skin|skinned|Ped', geo) or re.search(r'Ped|Hair|Eye|Skin', px):
        if re.search(r'Cascade|Shadow', geo + px): cl = 'char: shadow maps'
        elif re.search(r'Mirror', geo + px): cl = 'char: mirror reflection'
        elif re.search(r'LinearDepth|PositionOnly|EntityMask|AlphaPrepass|Trailmap', geo + px): cl = 'char: depth / mask prepasses'
        else: cl = 'char: main geometry (gbuffer)'
    elif geo or px:
        if re.search(r'Cascade|Shadow', geo + px): cl = 'rest: shadow maps'
        elif re.search(r'Mirror', geo + px): cl = 'rest: mirror reflection'
        else: cl = 'rest: geometry / screen'
    else: cl = 'unattributed (no pipeline: clears, copies)'; fam = '-'
    return cl, fam

