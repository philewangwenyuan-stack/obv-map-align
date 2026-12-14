"""CLI geometric invariants. Pass the solver executable as the first argument."""
import json
import math
import subprocess
import sys


def split(poly, obstacles=(), bad=False, **params):
    req = dict(surface_id='floor-1', polygon=poly, width_m=1, overlap=0,
               wall_clearance_m=0, obstacles=obstacles, **params)
    p = subprocess.run([sys.argv[1]], input=json.dumps(req), capture_output=True,
                       text=True, timeout=10)
    result = json.loads(p.stdout)
    if bad:
        assert p.returncode == 2 and 'error' in result
        return
    assert not p.returncode, result
    assert math.isclose(sum(t['area_m2'] for t in result['orders']),
                        result['valid_area_m2'], abs_tol=1e-7)
    for order in result['orders']:
        assert order['area_m2'] <= params.get('max_area_m2', 100) + 1e-8
        lines = result['geometry'][order['id']]['segments']
        assert math.isclose(order['grind_m'], sum(math.dist(*line) for line in lines))
        assert order['entry'] == lines[0][0] and order['exit'] == lines[-1][1]
    return result


def rect(x, y, a, b):
    return [[x,y],[a,y],[a,b],[x,b]]


long = split(rect(0,0,12,1), max_area_m2=4)
assert [(o['entry'][0], o['exit'][0]) for o in long['orders']] == [(0,4),(4,8),(8,12)]
floor = rect(0,0,10,4)
column = rect(4,1,6,3)
r = split(floor, [column,column], obstacle_clearance_m=0.5)
assert 31 <= r['valid_area_m2'] < 31.23
for g in r['geometry'].values():
    for a,b in g['segments']:
        if 0.5 < a[1] < 3.5:
            assert max(a[0], b[0]) <= 3.5 or min(a[0], b[0]) >= 6.5
r = split(floor, [rect(4,0,6,4)])
assert r['components'] == 2 and len(r['orders']) == 2
r = split([[0,0],[10,0],[10,1],[6,1],[6,.2],[4,.2],[4,1],[0,1]])
assert sum(o['grind_m'] for o in r['orders']) == 8
for angle in [0, 17, 45, 90, -32]:
    r = split(floor, [column], angle_deg=angle, max_area_m2=6)
    assert math.isclose(r['valid_area_m2'], 36)
split(floor, [floor], bad=True)
split([[0,0],[1,1],[0,1],[1,0]], bad=True)
print('geometry regression OK')
