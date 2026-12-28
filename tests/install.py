"""Exercise the actual Rust CLI with isolated SSH and switch simulators."""
import json
import os
from pathlib import Path
import pexpect
import socket
import subprocess as sp
import tempfile
import time
from unittest import TestCase, main

# These executables never contact a host or run the supplied command.
FAKE = r'''#!/usr/bin/python3
import sys,json,os
from pathlib import Path
from urllib.parse import urlparse, parse_qs
args=sys.argv
cmd=args[-1]
file=Path(os.environ['HOME'])/'state'
s=json.loads(file.read_text())
if args[0].endswith('ssh'):
    if s['tls'] and '-L' in args:
        assert any('127.0.0.1:16995:' in arg for arg in args)
        assert not any('127.0.0.1:16994:' in arg for arg in args)
    if s['manual']: assert 'node' not in args and 'efibootmgr' not in cmd
    if cmd.startswith('grep -ilx'): print('eth0')
    elif cmd=='uname -m': print('aarch64' if s['arm'] else 'x86_64')
    elif cmd=='LC_ALL=C efibootmgr':
        print('Boot0004* UEFI PXEv4 (MAC:020000000010)\nBoot0008* UEFI PXEv4 (MAC:020000000012)' if s['arm'] else 'Boot001C* PCI LAN')
    elif cmd=='id -u; id -g': print('1000\n1000')
    elif cmd.startswith('set -e; set -- $SSH_CONNECTION'):
        size=int(cmd.split()[-2])
        port=3 if args[-2]=='node' else 7
        if s['move'] and s['started'] and port==7: port=6
        s['pkts'][port*4+2]+=size//1400
        s['pkts'][0]+=size//1400
        sys.stdout.buffer.write(bytes(size))
    elif cmd.startswith('sudo systemd-run'):
        assert 'python' not in cmd and 'systemd-socket-activate' in cmd
        assert cmd.endswith('bootaa64.efi' if s['arm'] else 'bootx64.efi')
        s['started']=True
    elif cmd.startswith('cat /sys'):
        assert s['step']==3
        print('wrong' if s['wrong'] else '02:00:00:00:00:10')
    elif 'systemctl reboot' in cmd:
        assert s['step']==3 and ('efibootmgr -n 0004' if s['arm'] else 'efibootmgr -n 001C') in cmd and '-tt' in args
        s['reboot']=True
    elif '/stop' in cmd: s['stopped']=True
else:
    url=urlparse(cmd)
    if url.hostname=='127.0.0.1':
        if s['tls']:
            assert url.scheme=='https' and url.port==16993 and '--pinnedpubkey' in args
        print('401')
    elif url.path=='/logon.cgi':
        assert 'password=test' in sys.stdin.read()
        Path(args[args.index('--cookie-jar')+1]).write_text('test\tFALSE\t/\tFALSE\t0\tid\t123\n')
    elif 'Statistics' in cmd:
        print('var max_port_num = 8; var all_info = {link_status:[6,6,6,6,6,6,6,6],pkts:'+str(s['pkts'])+'};')
    elif url.path.endswith('.htm'):
        i=s['step']
        d=dict(state=1,portNum=8,lagIds=[0]*8,vids=[1,154] if i else [1],count=2 if i else 1)
        default=247 if i==3 else 255
        if 'Pvid' in cmd:
            d.update(mbrs=[default,136] if i else [255],pvids=[1,1,1,154 if i>=2 else 1,1,1,1,1])
            print('var pvid_ds = '+json.dumps(d))
        else:
            d.update(names=['Default','PXE'] if i else ['Default'],tagMbrs=[0,128] if i else [0],untagMbrs=[default,8] if i else [255])
            print('var qvlan_ds = '+json.dumps(d))
    else:
        q=parse_qs(url.query)
        if 'pvid' in q:
            assert q['pbm']==['8']
            step=2 if q['pvid']==['154'] else 1
        elif 'selVlans' in q:
            assert q['selVlans']==['154']
            step=0
        elif q['vid']==['154']:
            assert q['selType_1']==['2'] and q['selType_8']==['1'] and q['selType_4']==['0']
            step=1
        else:
            assert q['vid']==['1'] and q['selType_1']==['0']
            step=3 if q['selType_4']==['2'] else 2
        assert abs(s['step']-step)==1
        s['step']=step
file.write_text(json.dumps(s))
'''

class Install(TestCase):
    def simulate(self,mode,wrong=False,move=False,interrupt=False,arm=False,manual=False,tls=False):
        with tempfile.TemporaryDirectory() as d:
            base=Path(d)
            for name in ['config','networks','inventory']:
                (base/(name+'.toml')).write_bytes(Path(name+'.example.toml').read_bytes())
            with (base/'inventory.toml').open('a') as f:
                f.write('\n[hosts.nas]\nip="10.52.0.11"\nuser="tester"\nethernet_mac="02:00:00:00:00:11"\n')
            if not arm:
                inv=base/'inventory.toml'
                inv.write_text(inv.read_text().replace('# console =', 'console =').replace('# [providers.node-amt]', '[providers.node-amt]').replace('# type = "amt"', 'type = "amt"').replace('# address = "ssh:node"', 'address = "ssh:node"').replace('# allow_plaintext = true','allow_plaintext = true'))
            if tls:
                inv.write_text(inv.read_text().replace('allow_plaintext = true','tls_spki_sha256 = "'+'A'*43+'="'))
            for name in ['ssh','curl']:
                (base/name).write_text(FAKE)
                (base/name).chmod(0o700)
            state=base/'state'
            state.write_text(json.dumps(dict(tls=tls,arm=arm,manual=manual,pkts=[0]*32,step=0,wrong=wrong,move=move,started=False,reboot=False)))
            env=dict(os.environ,PATH=d,HOME=d,XDG_STATE_HOME=d,LABENCIO_CONFIG=str(base/'config.toml'))
            def start(op):
                proc=pexpect.spawn('./target/release/labencio',['install']+(['--manual','arm64','4'] if manual and op=='install' else [] if op=='install' else ['--'+op])+['node'],env=env,encoding='utf8',timeout=18)
                proc.expect('switch password')
                proc.sendline('test')
                proc.expect('to continue:')
                proc.sendline(op+' node')
                return proc
            proc=start(mode)
            if mode=='install':
                if not arm:
                    proc.expect('AMT password')
                    proc.sendline('fake')
                else:
                    proc.expect('local console')
                proc.expect('to restore LAN:')
                if interrupt: proc.sendeof()
                else: proc.sendline('finish')
            proc.expect(pexpect.EOF)
            proc.close()
            self.assertEqual(proc.exitstatus!=0,wrong or move or interrupt,proc.before)
            record=base/'labencio/install-10.52.0.20.json'
            if interrupt:
                self.assertTrue(record.exists())
                self.assertEqual(json.loads(state.read_text())['step'],3)
                proc=start('restore')
                proc.expect(pexpect.EOF)
                proc.close()
                self.assertEqual(proc.exitstatus,0,proc.before)
            s=json.loads(state.read_text())
            self.assertEqual(s['step'],0)
            self.assertEqual(s['reboot'],mode=='install' and not manual)
            self.assertFalse(record.exists())
            if not interrupt: self.assertTrue(s['stopped'])
    def test_exclusions(self):
        with tempfile.TemporaryDirectory() as d:
            base = Path(d)
            for name in ['config','networks','inventory']:
                (base/(name+'.toml')).write_bytes(Path(name+'.example.toml').read_bytes())
            with (base/'networks.toml').open('a') as f:
                f.write('excluded_hosts=["runner", "10.52.0.25"]\n[pxe.layout]\nreserved_ports=[6,7]\n')
            env = dict(os.environ, HOME=d, PATH=d, LABENCIO_CONFIG=str(base/'config.toml'))
            def refused(message, *args):
                result = sp.run(['target/release/labencio', *args], env=env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
            for name in ['runner', 'runner.local', 'RUNNER', '10.52.0.25']:
                refused('excluded from PXE', 'pxe', '--check', name)
                refused('excluded from PXE', 'install', name)
            for port in ['6','7']:
                refused('reserved', 'install', '--manual', 'arm64', port, 'node')
            network = base/'networks.toml'
            network.write_text(network.read_text().replace('[pxe]', '[pxe]\nexcluded_macs=["02:00:00:00:00:10"]'))
            refused('excluded from PXE', 'install', '--test', 'node')
            refused('excluded from PXE', 'pxe', 'node')

    def test_manual(self): self.simulate('install',arm=True,manual=True)
    def test_manual_restore(self): self.simulate('install',arm=True,manual=True,interrupt=True)
    def test_arm_local(self): self.simulate('install',arm=True)
    def test_isolation(self): self.simulate('test')
    def test_identity(self): self.simulate('test',wrong=True)
    def test_moved(self): self.simulate('test',move=True)
    def test_tls(self): self.simulate('install',tls=True)
    def test_finish(self): self.simulate('install')
    def test_restore(self): self.simulate('install',interrupt=True)

    def test_relay(self):
        with tempfile.TemporaryDirectory() as d, socket.socket() as server:
            server.bind(('127.0.0.1',0))
            server.listen()
            server.settimeout(4)
            path=d+'/test'
            proxy=sp.Popen(['systemd-socket-activate','--listen='+path,
                '/usr/lib/systemd/systemd-socket-proxyd','127.0.0.1:'+str(server.getsockname()[1])])
            try:
                for _ in range(100):
                    if Path(path).exists(): break
                    time.sleep(.02)
                for _ in range(2):
                    with socket.socket(socket.AF_UNIX) as client:
                        client.settimeout(4)
                        client.connect(path)
                        client.sendall(b'hello')
                        with server.accept()[0] as peer:
                            peer.settimeout(4)
                            self.assertEqual(peer.recv(5),b'hello')
                            peer.sendall(b'world')
                            self.assertEqual(client.recv(5),b'world')
            finally:
                proxy.terminate()
                proxy.wait(timeout=5)

    def test_live_sleep_masks(self):
        import tempfile
        script = Path('src/install-server.sh').read_text()
        rewrite = script[script.index('rewrite_menu()'):script.index('rewrite_menu "$base')]
        with tempfile.TemporaryDirectory() as d:
            f = Path(d)/'grub.cfg'
            f.write_text('set timeout=10\n    linux (http,192.0.2.1:8080)/kernel ip=dhcp ---\n    initrd /initrd\n')
            sp.run(['bash','-ec', 'old=192.0.2.1; server=192.0.2.2; grub-script-check() { :; }; '
                    + rewrite + 'rewrite_menu "$1"', 'test', str(f)],check=True)
            data = f.read_text()
            self.assertIn('192.0.2.2:8080',data)
            before, after = data.split(' ---')
            for unit in ('sleep','suspend','hibernate','hybrid-sleep','suspend-then-hibernate'):
                self.assertIn('systemd.mask='+unit+'.target',before)
            self.assertEqual(after,'\n    initrd /initrd\n')

if __name__ == "__main__": main()
