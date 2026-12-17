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
        headers['X-Docs-Auth']='jwt'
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
                                                                 PLATFORM_BIND=bind, DOCS_BIND=bind, **env)))
    stack.callback(p.terminate)
    for _ in range(100):
        assert p.poll() is None
        try:
            with urlopen(base+'/health', timeout=2) as response:
                assert response.status == 200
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
            split_base=base
            path2='/v2/split'
            v2post=doc['paths']['/api/workface-split'+path2]['post']
            v2=v2post['requestBody']['content']['application/json']['example']
            required={'surface_id','polygon','width_m','target_area_m2','max_area_m2'}
            assert set(doc['components']['schemas']['SplitV2']['required'])==required
            call(base,path2,v2,401,user=None)
            for k in required:
                call(base,path2,{a:b for a,b in v2.items() if a!=k},422)
            for change in [dict(obstacles=[v2['polygon']]),dict(direction_mode='FIXED'),
                           dict(direction_mode='BAD'),dict(angle_deg=5),dict(width_m=None),
                           dict(min_area_m2=6),dict(max_area_m2=3),dict(min_strip_length_m=0),
                           dict(min_passage_width_m=-1),dict(extra=0)]:
                call(base,path2,dict(v2,**change),422)
            call(base,route,dict(v2,direction_mode='AUTO'),422)
            expected=call(base,path2,v2)
            assert expected==v2post['responses']['200']['content']['application/json']['example']
            job2=call(base,path2,v2,202,bg=True)
            poll2='/v1/jobs/'+job2['job_id']
            wait(base,poll2,False)
            call(base,poll2+'/result',user='bob',expected=404)
            assert call(base,poll2+'/result')==expected
            assert 'review' not in call(base,route,v2)
        result = call(base,route,data)
        job = call(base,route,data,202,bg=True)
        path = '/v1/jobs/'+job['job_id']
        wait(base,path,False)
        call(base,path,user='bob',expected=404)
        call(base,path+'/result',user='bob',expected=404)
        assert result == call(base,path+'/result')
    api = start(stack,'platform-api',PLATFORM_MANIFEST_DIR=str(folder))
    for version in (None, '1.0.0'):
        legacy=dict(algorithm=names[0],inputs=dict(request=v2))
        if version:
            legacy['version']=version
        path=call(api,'/tasks',legacy,202)['data']['poll'].replace('/api/v1','',1)
        wait(api,path,True)
        assert call(api,path)['data']['version']=='1.0.0'
        assert call(api,path+'/results')['data']['result']==call(split_base,'/v1/split',v2)
    call(api,'/tasks',dict(algorithm=names[0],version='2.0.0',inputs=dict(request=inputs[0])),400)
    versions=call(api,'/algorithms/workface-split/versions')['data']
    assert versions['versions']==['1.0.0','2.0.0'] and versions['default']=='1.0.0'
    unified_manifest=json.loads((ROOT/'gateway/apisix/services/v1.json').read_text())
    unified_manifest['target']=api[7:]
    (folder/'v1.json').write_text(json.dumps(unified_manifest))
    docs=start(stack,'api-docs',DOCS_MANIFEST_DIR=str(folder))
    call(docs,'/openapi.json',user=None,expected=401)
    call(docs,'/api/workface-split/openapi.json',user=None,expected=401)
    merged=call(docs,'/openapi.json')
    verify_refs(merged,merged)
    from verify_guides import coverage
    coverage(merged)
    from verify_openapi import operations
    routes=operations(merged,bearer=True)
    assert {('/api/workface-split/v1/split','post'),('/api/workface-split/v2/split','post')} <= routes
    guide=call(docs,'/api/workface-split/openapi.json')
    assert guide['tags'][0] in merged['tags']
    assert guide['tags'][0]['x-guide-version']==guide['info']['version']=='2.0.0'
    assert '目标面积' in guide['tags'][0]['description']
    examples=guide['paths']['/api/workface-split/v2/split']['post']['requestBody']['content']['application/json']['examples']
    unified_examples=merged['paths']['/api/v1/tasks']['post']['requestBody']['content']['application/json']['examples']
    assert unified_examples['balanced']['value']==dict(algorithm=names[0],version='2.0.0',inputs=dict(request=examples['balanced']['value']))
    assert set(examples)=={'balanced','simpleV2','narrow'}
    for key,entry in examples.items():
        value=entry['value']
        direct=call(split_base,path2,value)
        if key=='balanced':
            assert [x['area_m2'] for x in direct['orders']]==[42,42] and not direct['needs_review']
        if key=='narrow':
            assert sorted(x['area_m2'] for x in direct['orders'])==[1,1,16]
            assert any(set(flags)=={'SMALL_AREA','NARROW_PASSAGE','SHORT_STRIP'} for flags in direct['review'].values())
        payload=dict(algorithm=names[0],version='2.0.0',inputs=dict(request=value))
        task=call(api,'/tasks',payload,202)['data']
        path=task['poll'].replace('/api/v1','',1)
        wait(api,path,True)
        assert call(api,path)['data']['version']=='2.0.0'
        assert call(api,path+'/results')['data']['result']==direct
        retry=call(api,path+'/retry',{},202)['data']['poll'].replace('/api/v1','',1)
        wait(api,retry,True)
        assert call(api,retry+'/results')['data']['result']==direct
    print('V2 validation, async, authenticated docs, guide examples and unified retry OK')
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
