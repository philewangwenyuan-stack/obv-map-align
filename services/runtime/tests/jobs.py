"""Exercise new job endpoints through APISIX with a test JWT and an F3 zip."""
import os
import sys
import time
import json
import base64
from pathlib import Path
from urllib.request import Request, urlopen
from urllib.error import HTTPError

host = os.getenv('REG_HOST', 'http://127.0.0.1:18765')
token = os.environ['OBV_ACCESS_TOKEN']


def call(path, data=None, kind='application/json', auth=token, background=False):
    headers = {'Content-Type': kind, 'Authorization': 'Bearer ' + auth}
    if background:
        headers['Prefer'] = 'respond-async'
    with urlopen(Request(host + path, data, headers), timeout=140) as response:
        assert response.status == (202 if background else 200)
        return response.read()


def check(path, data, kind, expected):
    job = json.loads(call(path, data, kind, background=True))
    print(job['poll'], job['stage'])
    for _ in range(120):
        time.sleep(1.1)
        job = json.loads(call(job['poll']))
        print(job['stage'], job['progress'])
        if 'result' in job:
            break
    assert job['status'] == 'completed' and job['progress'] == 100, job
    time.sleep(1.1)
    assert call(job['result']) == expected
    for link in ('poll', 'result'):
        try:
            call(job[link], auth=os.environ['OTHER_USER'])
        except HTTPError as e:
            assert e.code == 404
        else:
            raise AssertionError("job visible to another account")


grid = dict(pgm_name='x.pgm', pgm_base64=base64.b64encode(
    b'P5\n40 40\n255\n' + bytes([254])*1600).decode(),
    yaml_text='image: x.pgm\nresolution: 0.05\norigin: [0,0,0]\nnegate: 0\noccupied_thresh: 0.65\nfree_thresh: 0.196\n')
data = json.dumps(dict(map=grid, slam_origin_in_obv=dict(x_m=0, y_m=0, yaw_rad=0))).encode()
sync = call('/v1/place', data)
check('/api/map-align/v1/place', data, 'application/json', sync)
check('/api/obv-pcd/v1/convert', Path(sys.argv[1]).read_bytes(), 'application/zip', Path(sys.argv[2]).read_bytes())
print('PASS')
