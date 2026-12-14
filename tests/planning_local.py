"""Run the native Rust services and CLI workers on isolated loopback ports."""
import contextlib
import json
import os
import shutil
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
names = ['workface-split', 'workorder-dispatch']


def call(base, path, data=None, expected=200, user='alice', bg=False):
    headers = {'Content-Type':'application/json', 'X-Platform-Auth':'jwt'}
    if user:
        headers['X-Consumer-Username'] = user
    if bg:
        headers['Prefer'] = 'respond-async'
    try:
        r = urlopen(Request(base+path, None if data is None else json.dumps(data).encode(),
                            headers), timeout=10)
    except HTTPError as e:
        r = e
    with r:
        body = r.read()
        assert r.status == expected, (path, r.status, body[:300])
        if expected < 300:
            return json.loads(body)


def start(stack, binary, **env):
    with socket.socket() as s:
        s.bind(('127.0.0.1',0))
        bind = '127.0.0.1:'+str(s.getsockname()[1])
    base = 'http://'+bind
    p = stack.enter_context(subprocess.Popen([binary], env=dict(os.environ, PLANNER_BIND=bind,
                                                                 PLATFORM_BIND=bind, **env)))
    stack.callback(p.terminate)
    for _ in range(100):
        assert p.poll() is None
        try:
            call(base, '/health')
            return base
        except OSError:
            time.sleep(.05)
    raise TimeoutError(binary)


def wait(base, path, unified):
    for _ in range(200):
        v = call(base,path)
        status = v['data']['status'] if unified else v['status']
        if status in ('SUCCEEDED','completed'):
            return
        assert status in ('QUEUED','RUNNING','queued','running'), v
        time.sleep(.03)
    raise TimeoutError(path)


def verify_refs(doc, node):
    if isinstance(node, list):
        for item in node:
            verify_refs(doc, item)
    if isinstance(node, dict):
        if '$ref' in node:
            assert node['$ref'].startswith('#/')
            target = doc
            for key in node['$ref'][2:].split('/'):
                target = target[key]
        for item in node.values():
            verify_refs(doc, item)


with contextlib.ExitStack() as stack:
    folder = Path(stack.enter_context(tempfile.TemporaryDirectory()))
    inputs = []
    for name, op in zip(names,['split','dispatch']):
        base = start(stack,name+'-http')
        manifest = name+'.json'
        spec = json.loads((ROOT/'gateway/apisix/services'/manifest).read_text())
        spec['target'] = base[7:]
        (folder/manifest).write_text(json.dumps(spec))
        route = '/v1/'+op
        doc = call(base,'/openapi.json')
        verify_refs(doc, doc)
        post = doc['paths']['/api/'+name+route]['post']
        assert '202' in post['responses']
        data = post['requestBody']['content']['application/json']['example']
        inputs.append(data)
        call(base,route,data,401,user=None)
        call(base,route,dict(data,unexpected=1),422)
        if op == 'dispatch':
            call(base,route,dict(data,orders=data['orders']*2),422)
            unconfirmed = dict(data['orders'][0],status='RELEASED',robot_id='A')
            call(base,route,dict(data,orders=[unconfirmed]),422)
        else:
            call(base,route,dict(data,obstacles=[data['polygon']]),422)
        result = call(base,route,data)
        job = call(base,route,data,202,bg=True)
        path = '/v1/jobs/'+job['job_id']
        wait(base,path,False)
        call(base,path,user='bob',expected=404)
        call(base,path+'/result',user='bob',expected=404)
        assert result == call(base,path+'/result')
    api = start(stack,'platform-api',PLATFORM_MANIFEST_DIR=str(folder))
    call(api,'/tasks',dict(algorithm=names[0],inputs=dict(request=dict(inputs[0],url='test'))),400)
    for name,data in zip(names,inputs):
        if name == names[1]:
            data['orders'] = result['orders']
            data['orders'][0].update(status='DISPATCHED',robot_id='A')
        submission = dict(algorithm=name,inputs=dict(request=data))
        path = call(api,'/tasks',submission,202)['data']['poll'].replace('/api/v1','',1)
        wait(api,path,True)
        call(api,path+'/results',expected=404,user='bob')
        result = call(api,path+'/results')['data']['result']
        retry = call(api,path+'/retry',{},202)['data']['poll'].replace('/api/v1','',1)
        wait(api,retry,True)
        assert call(api,retry+'/results')['data']['result']==result
    assert result['queues'][0]['sequence'][0]['id']==inputs[1]['orders'][0]['id']
    assert result['proposal_only'] and not result['unassigned']
    print('sync, async, OpenAPI examples, ownership, unified split -> dispatch, retry OK')

    # Inject a stalled worker for the first two jobs. The third must use a new process.
    for name, op, data in zip(names, ['split','dispatch'], inputs):
        script = folder/name
        marker = folder/(name+'.attempt')
        script.write_text(f"""#!/usr/bin/env python3
import os,sys,time
from pathlib import Path
count = Path({str(marker)!r})
n = int(count.read_text()) if count.exists() else 0
if n < 2:
    sys.stdin.readline()
    count.write_text(str(n+1))
    time.sleep(30)
else:
    os.execv({shutil.which(name)!r}, sys.argv)
""")
        script.chmod(0o700)
        base = start(stack,name+'-http', PATH=str(folder)+os.pathsep+os.environ['PATH'],
                     PLANNER_TIMEOUT_S='2')
        route = '/v1/'+op
        job = call(base,route,data,202,bg=True)
        for _ in range(100):
            if marker.exists():
                break
            time.sleep(.01)
        assert marker.exists()
        cancel = '/internal/jobs/'+job['job_id']+'/cancel'
        call(base,cancel,{},404,user='bob')
        # The internal endpoint returns an empty body on 202.
        with urlopen(Request(base+cancel,b'',{'X-Consumer-Username':'alice'})) as r:
            assert r.status == 202
        for _ in range(100):
            if call(base,'/v1/jobs/'+job['job_id'])['status']=='cancelled':
                break
            time.sleep(.02)
        else:
            raise AssertionError('cancel did not complete')
        call(base,route,data,504)
        call(base,route,data)
    print('running cancellation, timeout and worker replacement OK')
