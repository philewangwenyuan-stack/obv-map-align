"""Isolated APISIX JWT integration. Arguments: F3 LOD ZIP, BIM PCD, site PCD."""
import base64
import json
import os
import sys
import time
import uuid
from pathlib import Path
from urllib.request import Request, urlopen
from urllib.error import HTTPError

host = os.getenv('REG_HOST', 'http://127.0.0.1:18765').rstrip('/')
token, other = os.environ['OBV_ACCESS_TOKEN'], os.environ['OTHER_USER']
tasks = '/api/v1/tasks'


def call(path, method='GET', body=None, expected=200, auth=token, mime='application/json'):
    headers = {'Content-Type': mime, 'X-Consumer-Username': 'spoof', 'X-Platform-Auth': 'key'}
    if auth:
        headers['Authorization'] = 'Bearer ' + auth
    if isinstance(body, dict):
        body = json.dumps(body).encode()
    try:
        response = urlopen(Request(host + path, body, headers, method=method), timeout=60)
    except HTTPError as e:
        response = e
    with response:
        raw = response.read()
        assert response.status == expected, (path, response.status, raw[:160])
        if not path.startswith('/api/v1/') or not auth:
            return raw
        obj = json.loads(raw)
        assert obj['timestamp'] and obj['request_id'] and obj['message']
        assert (obj['code'] == 0) == (expected < 300), obj['code']
        return obj['data']


def submit(code, **files):
    boundary = uuid.uuid4().hex
    body = bytearray()
    for key, data in [('task', json.dumps(dict(algorithm=code)).encode()), *files.items()]:
        filename = '' if key == 'task' else '; filename="data"'
        body.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"{filename}\r\n\r\n'.encode())
        body.extend(data)
        body.extend(b'\r\n')
    body.extend(f'--{boundary}--\r\n'.encode())
    return call(tasks, 'POST', body, 202, mime='multipart/form-data; boundary=' + boundary)['poll']


def wait(path, goal='SUCCEEDED'):
    for _ in range(240):
        time.sleep(.5)
        job = call(path + '/progress')
        if job['status'] == goal:
            return job
        assert job['status'] in ['RUNNING', 'QUEUED'], job
    raise AssertionError(path)


zip_file, ref, mov = [Path(p).read_bytes() for p in sys.argv[1:4]]
api = '/api/v1/algorithms'
call(api, expected=401, auth=None)
codes = {item['code'] for item in call(api)['items']}
pcd = 'point-cloud-registration'
assert {pcd, 'map-align', 'obv-pcd', 'workface-split', 'workorder-dispatch'} <= codes
if os.getenv('HDM_DEVIATION') == '1':
    assert 'point-cloud-deviation' in codes
    assert call(api+'/point-cloud-deviation/versions')['default']=='1.0.0'
split = dict(surface_id='demo', polygon=[[0,0],[12,0],[12,1],[0,1]],
             width_m=1, overlap=0, wall_clearance_m=0, max_area_m2=4)
path = call(tasks, 'POST', dict(algorithm='workface-split', inputs=dict(request=split)), 202)['poll']
wait(path)
call(path+'/results', expected=404, auth=other)
units = call(path+'/results')['result']['orders']
assert len(units) == 3
units[0].update(status='ASSIGNED',robot_id='A')
plan = dict(plan_version='v1',orders=units,robots=[
    dict(id='A',pose=[0,0],capabilities=['grind'],remaining_area_m2=12,
         grind_mps=.25,travel_mps=1,turn_rad_s=1)])
path = call(tasks, 'POST', dict(algorithm='workorder-dispatch',inputs=dict(request=plan)), 202)['poll']
wait(path)
report = call(path+'/results')['result']
assert report['proposal_only'] and not report['unassigned']
assert report['queues'][0]['sequence'][0]['id']==units[0]['id']
assert call(api+'/'+pcd)['version'] in call(api+'/'+pcd+'/versions')['versions']
call(api+'/unknown', expected=404)
call(tasks, 'POST', {}, 400)
call(tasks, 'POST', dict(algorithm='obv-pcd', version='wrong', inputs={'model':'AQ=='}), 400)
call(tasks+'?limit=0', expected=400)
print('registry + errors OK')
pixels = bytearray([254]) * 400**2
for x, y, w, h in [(15,15,360,2),(15,15,2,350),(375,15,2,350),(15,365,360,2),
                    (80,60,2,220),(151,230,130,2),(254,24,2,115),(320,270,25,25)]:
    for row in range(y,y+h):
        pixels[row*400+x:row*400+x+w] = bytes(w)
grid = b'P5\n400 400\n255\n' + pixels
yaml = b'image: x.pgm\nresolution: 0.05\norigin: [0,0,0]\nnegate: 0\noccupied_thresh: 0.65\nfree_thresh: 0.196\n'
inputs = {prefix+'_'+ext:base64.b64encode(data).decode() for prefix in ['reference','moving']
          for ext, data in [('pgm',grid), ('yaml',yaml)]}
params = dict(reference_grid_pose_in_obv=dict(x_m=0,y_m=0,yaw_rad=0),mode='interior_weighted')
path = call(tasks, 'POST', dict(algorithm='map-align', inputs=inputs, parameters=params), 202)['poll']
job = wait(path)
print('map', job['quality_status'])
assert call(job['results'])['result']['status'].upper() == job['quality_status']
path = submit('obv-pcd', model=zip_file)
link = call(wait(path)['results'])['files']['model.pcd']
assert call(link) == ref
print('ZIP OK', len(ref))
paths = [submit(pcd,reference_pcd=ref,moving_pcd=mov) for _ in range(3)]
first, second, last = paths
call(first, expected=404, auth=other)
call(first+'/cancel','POST',expected=404,auth=other)
call(first+'/results',expected=409)
call(first,'DELETE',expected=409)
assert call(tasks+'?algorithm='+pcd)['total'] >= 3
wait(first, 'RUNNING')
queued = call(last)
assert queued['status'] == 'QUEUED' and queued['queue_position'] >= 1, queued
print('before cancellation', call(first)['status'], queued['status'], queued['queue_position'])
for p in [last,first]:
    assert call(p+'/cancel','POST',expected=202)['cancel_requested']
    wait(p,'CANCELLED')
    call(p+'/cancel','POST',expected=409)
again = call(first+'/retry','POST',expected=202)
assert again['retry_of'] == first.split('/')[-1]
call(first,'DELETE')
call(first,expected=404)
for path in [second,again['poll']]:
    job = wait(path)
    assert job['quality_status'] == 'NEEDS_REVIEW' and job['progress'] == 100, job
    v = call(job['results'])
    assert v['result']['aligned_pose'] is None
    yaw = v['result']['candidate_pose']['yaw_deg']
    assert abs(yaw+89) < .3
    assert b'DATA binary\n' in call(v['files']['aligned.pcd'])[:500]
    print('PCD', job['quality_status'], yaw)
failed = submit(pcd, reference_pcd=b'invalid', moving_pcd=b'invalid')
assert wait(failed, 'FAILED')['error']['code'] != 0
print('PASS')
