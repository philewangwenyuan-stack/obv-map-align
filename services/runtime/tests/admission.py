"""Check admission.lua on an isolated Redis 7 instance with redis-cli."""
import json
from pathlib import Path
import subprocess
import uuid

key = 'test:' + uuid.uuid4().hex
script = (Path(__file__).parents[1]/'src/admission.lua').read_text()


def redis(*args):
    return subprocess.check_output(['redis-cli', '--raw', *map(str, args)], text=True).strip()


def check(name, expected, op='join', cpu=1, mem=1, service='a'):
    data = dict(id=name, name=service, cpu=cpu, mem=mem, limit=2)
    actual = redis('EVAL', script, 1, key, name, op, 8, 500, 3, 2, json.dumps(data))
    assert int(actual) == expected, (name, op, expected, actual)


try:
    check('first', 0, cpu=7, mem=300)
    check('large', 1, cpu=2)
    check('large', 1, cpu=2)
    check('memory', 2, mem=201)
    check('excess', -1, cpu=8)
    check('small', 0, service='b')
    check('first', 0, 'release')
    check('memory', 0, 'poll')
    check('large', 0, 'poll')
    check('limited', 1)
    check('small', 0, 'release')
    check('limited', 1, 'poll')
    redis('DEL', key + ':memory')
    check('limited', 0, 'poll')
    check('gone', -2, 'poll')
    print('PASS admission, queue, expiry and per-service limits')
finally:
    ids = redis('ZRANGE', key, 0, -1).splitlines()
    redis('DEL', key, key + ':seq', *(key + ':' + i for i in ids))
