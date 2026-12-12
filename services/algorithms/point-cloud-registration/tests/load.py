"""Measure end-to-end registration via APISIX on a freshly started service."""
import concurrent.futures as futures
import json
import math
import os
from pathlib import Path
import statistics
import sys
import threading
import time
import uuid
from urllib.request import Request, urlopen
from urllib.error import HTTPError

base = os.getenv('REG_HOST','http://127.0.0.1:18765')+'/api/point-cloud-registration'
headers = {'Authorization':'Bearer '+os.environ['OBV_ACCESS_TOKEN']}
boundary = uuid.uuid4().hex
payload = bytearray()
for field, path in zip(['reference_pcd','moving_pcd'],sys.argv[1:3]):
    payload.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{field}"; filename="input.pcd"\r\n\r\n'.encode())
    payload.extend(Path(path).read_bytes())
    payload.extend(b'\r\n')
payload.extend(f'--{boundary}--\r\n'.encode())
payload = bytes(payload)
headers['Content-Type'] = 'multipart/form-data; boundary='+boundary
n = int(os.environ['PCD_WORKERS'])
plan = list(map(int,os.environ['PCD_THREADS'].split(',')))
if len(plan)==1:
    plan *= n
reps = int(os.getenv('REG_REQUESTS','12'))
assert reps >= n
folder = Path(sys.argv[3])
folder.mkdir(exist_ok=True,parents=True)
for _ in range(45):
    try:
        health = json.load(urlopen(base+'/health',timeout=3))
        if health.get('threads')==plan and health.get('available')==n:
            break
    except OSError:
        pass
    time.sleep(1)
else:
    raise RuntimeError('gateway or worker budget mismatch')

throttles=[]

def request():
    start = time.perf_counter()
    for attempt in range(3):
        try:
            with urlopen(Request(base+'/v1/align',payload,headers),timeout=180) as r:
                j = json.load(r)
                assert r.status==200
            break
        except HTTPError as e:
            if e.code!=429 or attempt==2:
                raise RuntimeError(f'load test failed: HTTP {e.code}') from None
            throttles.append(429)
            time.sleep(max(1, int(e.headers.get('Retry-After','1'))))
    latency = time.perf_counter()-start
    assert j['files_status']=='ready' and len(j['files'])==3
    assert j['status']=='needs_review' and j['aligned_pose'] is None
    assert abs(j['candidate_pose']['yaw_deg']+89)<.3
    return latency,j

def batch(total):
    throttles.clear()
    barrier = threading.Barrier(n+1)
    def client(i):
        barrier.wait()
        return [request() for _ in range(i,total,n)]
    with futures.ThreadPoolExecutor(max_workers=n) as pool:
        jobs = [pool.submit(client,i) for i in range(n)]
        start = time.perf_counter()
        barrier.wait()
        results = [r for job in jobs for r in job.result()]
        elapsed = time.perf_counter()-start
    values=sorted(t for t,_ in results)
    return {'count':total,'retries_429':len(throttles),'elapsed_s':elapsed,'qps':total/elapsed,
            'mean_s':statistics.mean(values),'p50_s':statistics.median(values),
            'p95_s':values[math.ceil(.95*total)-1],'latencies_s':values,
            'solver_ms':[j['solver_ms'] for _,j in results],
            'hits':sum(j['reference_cache']=='hit' for _,j in results)},results

cold,first=batch(n)
warm,rows=batch(reps)
assert cold['hits']==0 and warm['hits']==reps,(cold,warm)
assert len(set(j['job_id'] for _,j in first+rows))==reps+n
def solution(j):
    return {key:j[key] for key in ('status','review_reasons','candidate_pose','metrics','candidates')}

baseline=folder/'solution.json'
if not baseline.exists():
    baseline.write_text(json.dumps(solution(first[0][1]),indent=2))
expected=json.loads(baseline.read_text())
assert all(solution(j)==expected for _,j in first+rows)
summary={'workers':n,'threads':plan,'upload_bytes':len(payload),'cold':cold,'warm':warm,
         'identical_results':True,'status':expected['status']}
if 'REG_CGROUP' in os.environ:
    cg=Path(os.environ['REG_CGROUP'])
    summary['peak_mib']=int((cg/'memory.peak').read_text())/1048576
    summary['end_mib']=int((cg/'memory.current').read_text())/1048576
    summary['memory_events']=(cg/'memory.events').read_text()
    summary['cpu_max']=(cg/'cpu.max').read_text().strip()
    summary['workers_seen']=sum(Path(f'/proc/{p}/comm').read_text().strip()=='register3d'
                                for p in (cg/'cgroup.procs').read_text().split() if Path(f'/proc/{p}/comm').exists())
    assert summary['workers_seen']==n
name=str(n)+'x'+os.environ['PCD_THREADS']
(folder/(name+'.json')).write_text(json.dumps(summary,indent=2))
print(name,'cold',round(cold['mean_s'],3),'warm',round(warm['qps'],3),'req/s',
      'mean', round(warm['mean_s'],3),'p95',round(warm['p95_s'],3),'peak',summary.get('peak_mib'),flush=True)
