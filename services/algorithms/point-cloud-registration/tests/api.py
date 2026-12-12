"""Exercise a deployed instance with the F3 pair, standard library only."""
import json
import os
from pathlib import Path
import sys
import time
import uuid
from urllib.request import Request, urlopen
from urllib.error import HTTPError

host = os.environ.get('REG_HOST', 'http://127.0.0.1:18765')
prefix = '/api/point-cloud-registration'
token = os.environ['OBV_ACCESS_TOKEN']
boundary = uuid.uuid4().hex
data = bytearray()
for name, path in zip(['reference_pcd', 'moving_pcd'], sys.argv[1:3]):
    data.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; filename="input.pcd"\r\n\r\n'.encode())
    data.extend(Path(path).read_bytes())
    data.extend(b'\r\n')
data.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="options"\r\n\r\n{{"async":true}}\r\n--{boundary}--\r\n'.encode())


def call(path, body=None, auth=token):
    headers = {'Authorization': 'Bearer '+auth}
    if body:
        headers['Content-Type'] = 'multipart/form-data; boundary='+boundary
    with urlopen(Request(host+path, data=body, headers=headers), timeout=180) as r:
        print(r.status, path)
        return r.read()


start = time.monotonic()
job = json.loads(call(prefix+'/v1/align', data))
assert job['status'] == 'running'
for _ in range(160):
    time.sleep(1)
    result = json.loads(call(job['poll']))
    if result['status'] != 'running':
        break
print(result['status'], time.monotonic()-start)
assert result['status'] == 'needs_review' and result['aligned_pose'] is None
assert abs(result['candidate_pose']['yaw_deg'] + 89) < .3
for name in ['aligned.pcd', 'overlay.pcd', 'deviation.pcd']:
    binary = call(result['files'][name])
    n = 1285279 if name == 'overlay.pcd' else 142653
    assert len(binary.split(b'DATA binary\n', 1)[1]) == n*16
    print(name, len(binary))
if os.getenv('OTHER_USER'):
    try:
        call(job['poll'], auth=os.environ['OTHER_USER'])
        raise AssertionError('cross-user job access')
    except HTTPError as e:
        assert e.code == 404
        print('other user: 404')
print('PASS')
