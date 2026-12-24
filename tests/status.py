"""Simulate fleet status without a network or AMT credentials."""
import os, subprocess, tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as d:
    home = Path(d)
    wake = home / '.config/wake'
    wake.mkdir(parents=True)
    env = dict(os.environ, HOME=d, PATH=d)
    env.pop('LABENCIO_CONFIG', None)
    ssh = home/'ssh'
    ssh.write_text("""#!/bin/sh
echo "$*" >> "$HOME/calls"
case "$*" in
  *"ProxyCommand=ssh "*"flaky true")
    if test -f "$HOME/retried"; then exit 0; fi
    : > "$HOME/retried"
    echo "Connection timed out during banner exchange" >&2 ;;
  *"persistent true") echo "Connection timeout" >&2 ;;
  *"ProxyCommand=ssh "*"via.example"*"up true") echo "Connection refused" >&2 ;;
  *"up true") exit 0 ;;
  *"denied true") echo 'Permission denied' >&2 ;;
  *"key true") echo 'Host key verification failed' >&2 ;;
  *) echo 'No route to host' >&2 ;;
esac
exit 255
""")
    ssh.chmod(0o700)
    for name in ('up','denied','key','other'):
        (wake/name).touch()
    out = subprocess.check_output(['target/release/labencio','status'],env=env,text=True)
    assert 'NOT CONFIGURED' in out and 'AUTH ERROR' in out and 'HOST KEY ERROR' in out
    calls=home/'calls'
    assert len(calls.read_text().splitlines())==4
    calls.write_text('')
    config=home/'config.toml'
    config.write_text('status_bastion="via.example"\n[hosts]\n[providers]\n')
    env['LABENCIO_CONFIG']=str(config)
    out=subprocess.check_output(['target/release/labencio','status'],env=env,text=True)
    assert 'up UP SSH REFUSED yes' in ' '.join(out.split()),out
    lines=calls.read_text().splitlines()
    assert len(lines)==8
    assert sum('ProxyCommand=none' in c and 'ProxyJump=none' in c for c in lines)==4
    assert sum('ProxyCommand=ssh ' in c and 'via.example' in c for c in lines)==4
    assert all('-S none' in c and 'BatchMode=yes' in c and 'StrictHostKeyChecking=yes' in c and c.endswith(' true') for c in lines)
    config.write_text('status_bastion="bad;alias"\n[hosts]\n[providers]\n')
    assert subprocess.run(['target/release/labencio','status'],env=env,capture_output=True).returncode
    assert calls.read_text().splitlines()==lines
    config.write_text('status_bastion="via.example"\n[hosts.flaky]\n[hosts.persistent]\n')
    calls.write_text('')
    out=subprocess.check_output(['target/release/labencio','status'],env=env,text=True,timeout=8)
    lines=calls.read_text().splitlines()
    assert 'flaky UNREACHABLE UP' in ' '.join(out.split()),out
    assert 'persistent TIMEOUT TIMEOUT' in ' '.join(out.split()),out
    assert sum('flaky true' in c for c in lines)==3
    assert sum('persistent true' in c for c in lines)==4
    assert all('ConnectTimeout=12' in c for c in lines if 'ProxyCommand=ssh ' in c)
    assert len(lines)==15,lines
    print('Fleet status and bounded retry passed')
