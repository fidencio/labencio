import os,subprocess,tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as d:
    env=dict(os.environ, HOME=d)
    block="Host example\n    HostName 10.52.0.44\n    User operator\n    HostKeyAlias example.local\n    ForwardAgent no\n    ConnectTimeout 8\n"
    cfg=Path(d)/'.ssh/config'
    def run(op='apply',ok=True):
        p=subprocess.run(['python3','src/sync.py',op,block],env=env,text=True,capture_output=True)
        assert (p.returncode==0)==ok,(p.stdout,p.stderr)
    run('check')
    assert not cfg.exists()
    run()
    assert cfg.stat().st_mode & 0o777==0o600
    initial=cfg.read_bytes()
    run()
    assert cfg.read_bytes()==initial
    extra=b'Host unrelated\n    User test\n'
    cfg.write_bytes(extra+initial)
    block=block.replace('.44','.45')
    run()
    assert cfg.read_bytes().startswith(extra) and '.45' in cfg.read_text()
    conflict=b'Host example\n    User admin\n'
    cfg.write_bytes(conflict)
    run(ok=False)
    assert cfg.read_bytes()==conflict
    print('Sync preview, creation, permissions, idempotence, update and collision tests passed.')
