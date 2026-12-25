"""Run the released SSH client path against a private local account simulation."""
import os, subprocess, tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as d:
    home = Path(d)
    for name in ['config','networks','inventory']:
        (home/(name+'.toml')).write_bytes(Path(name+'.example.toml').read_bytes())
    remote = home/'remote'
    remote.mkdir()
    cfg=remote/'.ssh/config'
    (home/'.ssh').mkdir()
    ssh=home/'ssh'
    ssh.write_text("""#!/bin/sh
if test "$1" = -G; then exec /usr/bin/ssh "$@"; fi
for last do :; done
export HOME="$HOME/remote" PATH=/usr/bin:/bin
exec sh -c "$last"
""")
    ssh.chmod(0o700)
    env=dict(os.environ, HOME=d, PATH=d, LABENCIO_CONFIG=str(home/'config.toml'))
    def run(op='apply',ok=True):
        p=subprocess.run(['target/release/labencio','sync-ssh','--'+op],env=env,text=True,capture_output=True,timeout=10)
        assert (p.returncode==0)==ok,(p.stdout,p.stderr)
    run('check')
    assert not cfg.exists()
    run()
    assert cfg.stat().st_mode & 0o777==0o600
    initial=cfg.read_bytes()
    run()
    assert cfg.read_bytes()==initial
    extra=b'Host unrelated\n    User test\n'
    cfg.write_bytes(extra+initial.replace(b'.10\n',b'.45\n'))
    run()
    assert cfg.read_bytes()==extra+initial
    assert list(cfg.parent.glob('.labencio-backup-*'))
    for conflict in [b'Host node\n    User admin\n',b'# BEGIN Labencio LAN shortcuts\n',b'Host *\n    User admin\n']:
        cfg.write_bytes(conflict)
        run(ok=False)
        assert cfg.read_bytes()==conflict
    cfg.unlink()
    cfg.symlink_to(home/'config.toml')
    run(ok=False)
    print('Sync preview, creation, permissions, idempotence, update and collision tests passed.')
