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


def split_v2(poly, bad=False, **params):
    request = dict(surface_id='new', polygon=poly, width_m=1, overlap=0,
                   wall_clearance_m=0, target_area_m2=50, max_area_m2=60)
    request.update(params)
    p = subprocess.run([sys.argv[1]], input=json.dumps({'split_v2': request}),
                       capture_output=True, text=True, timeout=10)
    r = json.loads(p.stdout)
    if bad:
        assert p.returncode == 2 and 'error' in r
        return
    assert p.returncode == 0 and r['requires_path_check'], r
    assert math.isclose(r['valid_area_m2'], sum(o['area_m2'] for o in r['orders']))
    for o in r['orders']:
        assert 0 < o['area_m2'] <= request['max_area_m2']+1e-8
        lines = r['geometry'][o['id']]['segments']
        assert o['turns'] == len(lines)-1
        assert math.isclose(o['grind_m'],sum(math.dist(a,b) for a,b in lines))
        assert math.isclose(o['transition_m'],sum(math.dist(a[1],b[0]) for a,b in zip(lines,lines[1:])))
    return r


for w,h in [(201,1),(1,201)]:
    r = split_v2(rect(0,0,w,h),direction_mode='FIXED',angle_deg=0)
    assert len(r['orders']) == 4 and all(50 <= o['area_m2'] <= 51 for o in r['orders'])
assert split_v2(rect(0,0,2,14),direction_mode='AUTO')['selected_angle_deg'] == 90
assert split_v2(rect(0,0,2,14),direction_mode='LONG_EDGE')['selected_angle_deg'] == 90
for angle in [-32,0,17,45,90]:
    r = split_v2(floor, obstacles=[column], obstacle_clearance_m=0,
                 direction_mode='FIXED', angle_deg=angle,target_area_m2=5,max_area_m2=6)
    assert r['selected_angle_deg']==angle and math.isclose(r['valid_area_m2'],36)
for invalid in [dict(direction_mode='FIXED'),dict(obstacles=[column]),dict(angle_deg=0),
                dict(max_area_m2=40),dict(min_area_m2=55),dict(width_m=0)]:
    split_v2(floor,bad=True,**invalid)
print('V2 area, tail, directions, obstacles and validation OK')
