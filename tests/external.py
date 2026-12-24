"""Simulate the home router and bastion without network access."""
import os, subprocess, tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as tmp:
    home=Path(tmp)
    wake=home/'.config/wake'
    wake.mkdir(parents=True)
    (wake/'lab').write_text('02:00:00:00:00:12')
    config=home/'config'
    config.write_text('networks="networks.toml"\n')
    (home/'networks.toml').write_text(Path('networks.example.toml').read_text())
    (home/'inventory.toml').touch()
    ssh=home/'ssh'
    ssh.write_text('''#!/bin/sh
echo "$*" >>"$HOME/calls"
case "$*" in
  "-G lab") echo "hostname 10.52.0.12";;
  *"ProxyCommand=ssh "*"lab true") [ "$FAIL" != yes ];;
  *"lab true") exit 0;;
  *"router /ip firewall filter"*) echo "14 chain=forward action=accept protocol=tcp src-address=10.53.0.1 dst-address-list=lab-access in-interface=wg-lab out-interface=lan dst-port=22";;
  *"router :put "*) echo "$LEASE"; if test -f "$HOME/allowed"; then echo 1; else echo 0; fi;;
  *"router :if "*"address-list remove "*) /bin/rm "$HOME/allowed"; echo 0;;
  *"router :if "*) echo add >> "$HOME/change"; : > "$HOME/allowed"; echo 1;;
  *"router /ip firewall address-list remove"*) /bin/rm "$HOME/allowed"; echo 0;;
  *"jump sudo "*" check") if test -f "$HOME/route"; then echo present; else echo missing; fi;;
  *"jump sudo "*" apply") echo route >> "$HOME/change"; : > "$HOME/route"; echo wg-lab.before-labencio.test;;
  *"jump sudo "*" undo wg-lab.before-labencio.test") /bin/rm "$HOME/route";;
  *) exit 99;;
esac
''')
    ssh.chmod(0o700)
    def run(*opts,fail='no',lease='1'):
        env=dict(os.environ,PATH=tmp, HOME=tmp, LABENCIO_CONFIG=str(config),FAIL=fail,LEASE=lease)
        return subprocess.run(['target/release/labencio','external',*opts,'lab'],env=env,capture_output=True,text=True)
    assert run().returncode==0
    assert run('--apply',lease='0').returncode!=0
    assert not (home/'change').exists()
    assert run('--apply',fail='yes').returncode!=0
    assert not (home/'route').exists() and not (home/'allowed').exists()
    assert run('--apply').returncode==0
    assert run('--apply').returncode==0
    assert (home/'change').read_text().splitlines()==['route','add','route','add']
    config.write_text('networks="networks.toml"\ninventory="inventory.toml"\n')
    (home/'inventory.toml').write_text('[hosts.lab]\nuser="operator"\nip="10.52.0.12"\nethernet_mac="02:00:00:00:00:12"\n')
    def toggle(mode,lease='1',name='lab'):
        env=dict(os.environ,PATH=tmp, HOME=tmp, LABENCIO_CONFIG=str(config),FAIL='no',LEASE=lease)
        return subprocess.run(['target/release/labencio','external',name,mode],env=env,capture_output=True,text=True)
    (home/'calls').write_text('')
    assert 'permission on' in toggle('status',name='lab.local').stdout
    assert toggle('off',lease='0').returncode!=0 and (home/'allowed').exists()
    assert toggle('off',name='unknown').returncode!=0
    assert toggle('bad').returncode!=0
    assert 'permission off' in toggle('off').stdout
    assert 'permission off' in toggle('off').stdout
    assert 'permission off' in toggle('status').stdout
    assert (home/'route').exists() and not (home/'allowed').exists()
    calls=(home/'calls').read_text()
    assert 'lab true' not in calls and 'jump sudo' not in calls and 'bound' not in calls
    assert calls.count('address-list remove')==1
    assert toggle('on').returncode==0 and (home/'allowed').exists()
    print('Preview, lease refusal, rollback, on, offline status and idempotent off passed.')
