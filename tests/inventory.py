"""Exercise the split configuration and real OpenSSH parsing without a LAN."""
from pathlib import Path
import tempfile, os, subprocess
with tempfile.TemporaryDirectory() as tmp:
    home=Path(tmp)
    (home/'.ssh').mkdir()
    cfg=home/'config.toml'
    for name in ['config','inventory','networks']:
        (home/(name+'.toml')).write_bytes(Path(name+'.example.toml').read_bytes())
    legacy=home/'.config/wake'
    legacy.mkdir(parents=True)
    (legacy/'ignored').touch()
    def run(*args,ok=True):
        result=subprocess.run(['target/release/labencio',*args],capture_output=True,text=True,
            env=dict(os.environ,HOME=tmp,LABENCIO_CONFIG=str(cfg),PATH=tmp if (home/"ssh").exists() else os.environ["PATH"]))
        assert (result.returncode==0)==ok,result
        return result.stdout
    listing=run('list')
    assert 'node' in listing and 'ignored' not in listing and 'wake=yes' in listing
    net=home/'networks.toml'
    net.write_text(net.read_text().replace('22','2222'))
    run('sync-ssh','--local','--apply')
    config=home/'.ssh/config'
    initial=config.read_text()
    assert 'Port 2222' in initial and 'ProxyJump jump' in initial
    run('sync-ssh','--local','--apply')
    assert config.read_text()==initial
    inv=home/'inventory.toml'
    orig=inv.read_text()
    inv.write_text(orig + """
console = "test-amt"
power = "test-amt"
boot = "test-amt"
[providers.test-amt]
type = "amt"
address = "ssh:node"
allow_plaintext = true
""")
    # Stub SSH to keep the overview offline.
    client=home/'ssh'
    client.write_text("#!/bin/sh\nexit 0\n")
    client.chmod(0o700)
    for command in ["list","status"]:
        assert run(command).count("http://10.52.0.10:16992/")==1
    plain=inv.read_text()
    inv.write_text(plain.replace('allow_plaintext = true','tls_spki_sha256 = "'+'A'*43+'="'))
    for command in ["list","status"]:
        assert run(command).count("https://10.52.0.10:16993/")==1
    assert run("status").count("AMT/TLS")==3
    inv.write_text(inv.read_text()+'allow_plaintext = true\n')
    run('kvm','--check','node',ok=False)
    inv.write_text(plain.replace('allow_plaintext = true','tls_spki_sha256 = "bad"'))
    run('list',ok=False)
    for bad in ['10.52.0.0','10.52.0.1','10.52.0.255','10.51.0.10']:
        inv.write_text(orig.replace('10.52.0.10',bad))
        run('list',ok=False)
    original_net = net.read_text()
    net.write_text('routed_inventory = { node = "10.51.0.10" }\n' + original_net)
    inv.write_text(orig.replace('10.52.0.10','10.51.0.10'))
    run('list')
    inv.write_text(orig.replace('10.52.0.10','10.51.0.11'))
    run('list',ok=False)
    # A stale LAN address must not keep using the VLAN wake relay.
    inv.write_text(orig)
    run('list',ok=False)
    net.write_text(original_net)
    net.write_text(net.read_text().replace('wg-lab','wg;bad'))
    run('list',ok=False)
    print('Split inventory, custom port, local sync and network guards passed')
