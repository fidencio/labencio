import os, subprocess, tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as tmp:
    home=Path(tmp)
    (home/'.ssh').mkdir()
    aliases=home/'.ssh/config'
    original='Host unrelated\n    User tester\n'
    aliases.write_text(original)
    config=home/'config'
    config.write_text('networks="networks.toml"\ninventory="inventory.toml"\n')
    (home/'networks.toml').write_text(Path('networks.example.toml').read_text())
    (home/'inventory.toml').touch()
    ssh=home/'ssh'
    ssh.write_text("""#!/bin/sh
case "$*" in
 "-G -F "*|"-G lab") if /bin/grep -q '^Host lab$' "$HOME/.ssh/config"; then echo hostname 10.52.0.44; else echo hostname lab; fi
 echo user tester; echo port 22; echo hostkeyalias lab.local;;
 *SSH_CONNECTION*) echo eth0 02:ab:cd:00:00:01 10.52.0.44 lab tester no;;
 *make-static*) : > "$HOME/static"; echo 1;;
 *"router :put "*"address-list"*) echo 1; echo 1;;
 *"router :put "*) if test -f "$HOME/static"; then echo 1; echo 0; else echo 0; echo 1; fi;;
 *"lab true") test "$FAIL" != yes;;
 *"router /ip firewall filter"*) : > "$HOME/provision"; echo "14 chain=forward action=accept protocol=tcp src-address=10.53.0.1 dst-address-list=lab-access in-interface=wg-lab out-interface=lan dst-port=22";;
 *"jump sudo "*" check") echo present;;
 *"lab sh -ec"*) echo CONFIG 0; /bin/cat >/dev/null; echo OK;;
 *) exit 99;;
esac
""")
    ssh.chmod(0o700)
    def run(flag,fail='no',extra=()):
        env=dict(os.environ,PATH=tmp, HOME=tmp, LABENCIO_CONFIG=str(config),FAIL=fail)
        r=subprocess.run(['target/release/labencio','onboard',flag,*extra,'--no-wake','tester@lab.local'],env=env,capture_output=True,text=True)
        if fail=='yes':
            assert r.returncode and 'Restored' in r.stderr,r.stderr
        else:
            assert not r.returncode,r.stdout+r.stderr
    run('--check')
    assert not (home/'static').exists() and aliases.read_text()==original
    run('--apply','yes')
    assert aliases.read_text()==original and (home/'static').exists()
    run('--apply')
    saved=aliases.read_text()
    run('--apply')
    assert saved.startswith(original) and saved==aliases.read_text() and (home/'inventory.toml').read_text().count('[hosts.lab]')==1
    assert not (home/'provision').exists()
    run('--apply',extra=['--external'])
    assert (home/'provision').exists()
    print('Onboarding checks passed')
