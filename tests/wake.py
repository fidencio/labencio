"""Simulate SSH and RouterOS with a private HOME and an isolated PATH."""
from pathlib import Path
import tempfile, os, subprocess, stat

binary=Path('target/release/labencio').resolve()
with tempfile.TemporaryDirectory() as tmp:
    home=Path(tmp)
    (home/'wake').symlink_to(binary)
    config=home/'.config/labencio'
    config.mkdir(parents=True)
    (config/'config.toml').write_text('networks="networks.toml"')
    (config/'networks.toml').write_text(Path('networks.example.toml').read_text())
    env=dict(os.environ,HOME=tmp,PATH=tmp)
    ssh=home/'ssh'
    ssh.write_text('''#!/bin/sh
set -eu
echo "$*" >>"$HOME/calls"
case "$*" in
 *StrictHostKeyChecking=yes*) ;;
 *) exit 99 ;;
esac
case "$*" in
 *" sh -s")
   while read -r line;do :;done
   echo 'eth0 02:ab:cd:00:00:01' ;;
 *"sudo sh -ec"*)
   case "$*" in *"ethtool"*"wol g"*"eth0 02:ab:cd:00:00:01") exit 0;; *) exit 1;; esac ;;
 *"router /tool wol interface=lan mac=02:AB:CD:00:00:01;"*)
   if [ "$MODE" = retry ];then echo WAKE-SENT; : >"$HOME/up";fi ;;
 *"relay.local etherwake -b -i eno1.51 02:AB:CD:00:00:01 && echo WAKE-SENT")
   echo WAKE-SENT; : >"$HOME/up" ;;
 *"testhost true")
   if [ "$MODE" = denied ];then echo 'Permission denied' >&2;exit 255;fi
   [ -f "$HOME/up" ] ;;
 *) exit 98 ;;
esac
''')
    ssh.chmod(0o700)
    def run(*args,mode='',ok=True,alias=False):
        result=subprocess.run([home/'wake' if alias else binary,*args],env=dict(env,MODE=mode),capture_output=True,text=True,timeout=10)
        assert (result.returncode==0)==ok,result
        return result.stdout
    run('wake','setup','testhost')
    f=home/'.config/wake/testhost'
    assert f.read_text().strip()=='02:ab:cd:00:00:01'
    assert stat.S_IMODE(f.stat().st_mode)==0o600
    assert 'wake=yes' in run('list')
    run('wake','../bad',ok=False)
    calls=home/'calls'
    run('wake','testhost',mode='denied',ok=False)
    assert '/tool wol' not in calls.read_text()
    run('wake','testhost',mode='unconfirmed',ok=False)
    assert 'online' in run('wake','testhost',mode='retry')
    assert 'online' in run('testhost',alias=True)
    assert calls.read_text().count('/tool wol')==2
    print('Setup, registration permissions, SSH failure, router acknowledgement, retry, and legacy command passed')

    net = config/'networks.toml'
    base = 'routed_inventory = { testhost = "10.51.0.10" }\n' + net.read_text()
    net.write_text(base)
    (home/'up').unlink()
    run('wake','testhost',ok=False)
    assert calls.read_text().count('/tool wol') == 2
    relay = 'wake_relays = { testhost = { host = "relay.local", interface = "eno1.51" } }\n'
    net.write_text(relay.replace('eno1.51','x;id') + base)
    run('wake','testhost',ok=False)
    net.write_text(relay + base)
    assert 'relay.local sent' in run('wake','testhost')
    assert calls.read_text().count('etherwake') == 1
