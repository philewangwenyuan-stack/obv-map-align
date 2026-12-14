"""CLI snapshot, release and reassignment invariants."""
import json
import subprocess
import sys


def robot(name, capacity=100):
    return dict(id=name, remaining_area_m2=capacity, capabilities=['grind'],
                pose=[0,0], grind_mps=1, travel_mps=1, turn_rad_s=1)


def job(name, area=4, owner=None, status='ASSIGNED', **fields):
    j = dict(id=name, area_m2=area, grind_m=area, entry=[0,0], exit=[area,0], **fields)
    if owner:
        j.update(robot_id=owner,status=status)
    return j


def run(orders, robots=None, bad=False, **fields):
    req = dict(plan_version='v1', robots=robots or [robot('A'), robot('B')], orders=orders, **fields)
    p = subprocess.run([sys.argv[1]], input=json.dumps(req), capture_output=True,
                       text=True, timeout=10)
    r = json.loads(p.stdout)
    if bad:
        assert p.returncode == 2 and 'error' in r
        return
    assert not p.returncode and r['proposal_only'] and r['plan_version']=='v1', r
    ids = [j['id'] for q in r['queues'] for j in q['sequence']]
    ids += [j['id'] for j in r['unassigned']] + r['held']
    assert sorted(ids) == sorted(j['id'] for j in orders)
    return r


r = run([job('small'),job('large',6)], [robot('A',6),robot('B',4)])
assert not r['unassigned'] and r['queues'][0]['sequence'][0]['id']=='large'
old = [job('run',owner='A',status='RUNNING'),job('sent',owner='A',status='DISPATCHED'),
       job('lock',owner='A',locked=True),job('next',owner='A')]
r = run(old+[job('new')])
assert [j['id'] for j in r['queues'][0]['sequence']]==['run','sent','lock','next']
assert r['owner_changes']==[dict(id='new', **{'from':''}, to='B')]
for mode in ['LOCAL_REBALANCE','GLOBAL_REPLAN']:
    r = run(old,mode=mode,min_gain_s=0)
    assert [j['id'] for j in r['queues'][0]['sequence']][:3]==['run','sent','lock']
    assert r['owner_changes'][0]['id']=='next'
assert not run(old,mode='LOCAL_REBALANCE')['owner_changes']
assert run([job('one')],[robot('A'),dict(robot('B'),ready_s=900)])['makespan_s']==4
assert not run(old,mode='LOCAL_REBALANCE',min_gain_s=0,since_rebalance_s=20)['owner_changes']
assert not run(old[:-1]+[dict(old[-1],planned_start_s=20)],mode='GLOBAL_REPLAN')['owner_changes']
assert not run(old,mode='LOCAL_REBALANCE',min_gain_s=0,max_transfer_ratio=0)['owner_changes']
assert run(old+[job('huge',101)],mode='GLOBAL_REPLAN')['fallback']=='GLOBAL_INCOMPLETE'
assert not run([job('a',6),job('b',5),job('c',5),job('d',4)],
               [robot('A',10),robot('B',10)])['unassigned']
released = job('x',owner='A',status='RELEASED')
run([released],bad=True)
released['revoke_confirmed']=True
assert run([released])['owner_changes'][0]['to']=='B'
assert run([job('x',owner='A',status='INTERRUPTED')])['needs_review']
assert run([job('x')],[dict(robot('A'),status='OFFLINE')])['unassigned']
run([job('x'),job('x')],bad=True)
run([job('x',owner='Z')],bad=True)
run(old,[robot('A',5)],bad=True)
run([job('x')],[dict(robot('A'),grind_mps=0)],bad=True)
print('dispatch regression OK')
