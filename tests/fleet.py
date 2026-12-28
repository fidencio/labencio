"""Exercise JSON without contacting any real machines."""
import json, os, subprocess, tempfile
from pathlib import Path

with tempfile.TemporaryDirectory() as root:
    home = Path(root)
    for name in ('config','inventory','networks'):
        (home/(name+'.toml')).write_bytes(Path(name+'.example.toml').read_bytes())
    ssh = home/'ssh'
    ssh.write_text('#!/bin/sh\nexit 0\n')
    ssh.chmod(0o700)
    env = dict(os.environ, HOME=root, LABENCIO_CONFIG=str(home/'config.toml'), PATH=root)
    def run(*args,ok=True):
        p=subprocess.run(['target/release/labencio',*args],capture_output=True,env=env,timeout=10)
        assert (p.returncode==0)==ok,p
        if ok: return json.loads(p.stdout)

    doc=run('list','--json')
    assert doc['version']==1 and doc['hosts']['node']['wake']
    assert doc['network']['topology']['links']['node']['port']==2
    assert doc['hosts']['node']['hardware']['ram']=='16 GB'
    assert 'operator' not in json.dumps(doc)
    assert run('status','--json')['hosts']['node']['internal']=='UP'
    path=home/'networks.toml'
    path.write_text(path.read_text().replace('port = 2\n','port = 1\n'))
    run('list','--json',ok=False)
    path.write_text(Path('networks.example.toml').read_text())
    ssh.write_text('#!/bin/sh\necho "net eth0 4 6"\necho "usage CPU 41000 12% 567 2.5 31"\n')
    assert run('metrics','--json')['hosts']['node']['temperature_c']==41
    run('metrics','--json','unregistered',ok=False)
    ssh.write_text('#!/bin/sh\nexit 1\n')
    assert run('metrics','--json')['hosts']=={'node':None}
