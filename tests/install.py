"""Simulate SG108E membership and readback after partial writes."""
import runpy
import tempfile
import os
from unittest.mock import patch, Mock
import tomllib
import time
import subprocess as sp
from pathlib import Path
from unittest import TestCase, main

m = runpy.run_path("src/install.py")
Plan, Switch = m["Plan"], m["Switch"]
plan = Plan(4, 8, 1, 100)


def example():
    net = tomllib.loads(Path("networks.example.toml").read_text())
    return dict(net["pxe"], lan=net["subnet"], original_ip="10.52.0.11",
                server_mac="02:00:00:00:00:01", username="admin")


class Fake:
    def __init__(self):
        self.rows = {1: ('Default', 0, 255)}
        self.pvids = [1]*8

    def read(self):
        return self.rows, self.pvids

    def write(self, change):
        key, value = change
        if key == 'pvid':
            mask, vid = value
            self.pvids[mask.bit_length()-1] = vid
        elif value:
            self.rows[key] = value
        else:
            del self.rows[key]
        for i, vid in enumerate(self.pvids):
            assert self.rows[vid][2] & (1 << i)
        assert not self.rows.get(100, ('',0,0))[1] & 1


class Tests(TestCase):
    def setUp(self):
        self.state = tempfile.TemporaryDirectory()
        self.addCleanup(self.state.cleanup)
        env = patch.dict(os.environ, XDG_STATE_HOME=self.state.name)
        env.start()
        self.addCleanup(env.stop)

    def test_partial(self):
        for stop in range(4):
            s = Fake()
            for change in plan.forward[:stop]:
                s.write(change)
            plan.move(s, True)
            self.assertEqual(s.read(), plan.states[0])

    def test_session(self):
        s = Fake()
        plan.move(s)
        self.assertEqual(s.rows, {1: ('Default',0,247),100: ('PXE',128,8)})
        self.assertEqual(s.pvids, [1,1,1,100,1,1,1,1])
        plan.move(s, True)

    def test_refuse(self):
        for ports in [(1,8,1),(4,4,1),(4,8,8),(9,8,1)]:
            with self.assertRaises(RuntimeError):
                Plan(*ports,100)
        s = Fake()
        s.rows[88] = ('other',1,0)
        for restore in [True,False]:
            with self.assertRaises(ValueError):
                plan.move(s,restore)
        self.assertIn(88,s.rows)

    def test_failed_write(self):
        s = Fake()
        s.write = lambda x: None
        with self.assertRaises(RuntimeError):
            plan.move(s)

    def test_forms(self):
        s = Switch.__new__(Switch)
        calls = []
        s.get = calls.append
        for change in plan.forward + plan.reverse[::-1]:
            s.write(change)
        self.assertIn('selType_4=0', calls[0])
        self.assertIn('selType_8=1', calls[0])
        self.assertIn('selType_1=2', calls[0])
        self.assertEqual(calls[1], 'vlanPvidSet.cgi?pbm=8&pvid=100')
        self.assertIn('selType_4=2', calls[2])
        self.assertEqual(calls[-1], 'qvlanSet.cgi?selVlans=100&qvlan_del=Delete')

    def test_parser(self):
        base = 'state:1,portNum:8,vids:[1],count:1,lagIds:[0,0,0,0,0,0,0,0],'
        q = "var qvlan_ds = {"+base+"names:['Default'],tagMbrs:[0],untagMbrs:[0xFF]};"
        p = 'var pvid_ds = {'+base+'mbrs:[0xFF],pvids:[1,1,1,1,1,1,1,1]};'
        s = Switch.__new__(Switch)
        s.get = lambda url: p if 'Pvid' in url else q
        self.assertEqual(s.read(), plan.states[0])
        q = q.replace('state:1', 'state:0')
        with self.assertRaises(RuntimeError):
            s.read()

    def test_mock_install(self):
        simulate = m["install"]
        cfg = example()
        mac = '02:00:00:00:00:02'
        for mode, mismatch, interrupt in [('install',False,False), ('install',False,True), ('install',True,False), ('--test',False,False), ('--test',True,False)]:
            sw = Fake()
            sw.started = time.monotonic()
            actions = []
            def execute(cmd, **kwargs):
                last = cmd[-1]
                val = ''
                if last == 'id -u; id -g':
                    val = '1000\n1000'
                elif last.startswith('grep -ilx'):
                    val = 'eth0'
                elif last.startswith('cat /sys'):
                    self.assertEqual(sw.read(),plan.states[-1])
                    val = 'invalid' if mismatch else mac
                elif last == 'LC_ALL=C efibootmgr':
                    val = 'Boot001C* PCI LAN'
                elif last == 'install-select':
                    val = '001C'
                elif 'systemctl reboot' in last:
                    self.assertEqual(sw.read(),plan.states[-1])
                    self.assertIn('efibootmgr -n 001C', last)
                    actions.append('reboot')
                elif 'kvm' in cmd:
                    actions.append('kvm')
                    if interrupt:
                        raise KeyboardInterrupt
                elif 'touch /run/' in last:
                    actions.append('stop')
                return sp.CompletedProcess(cmd,0,stdout=val)
            with patch.dict(simulate.__globals__,Switch=lambda _:sw, verify_ports=Mock(return_value=(4,8,1)), wait_for_amt=lambda:True), patch.object(sp,'run',execute), patch.object(time,'sleep'), patch('builtins.input',side_effect=[mode.lstrip('-')+' node','finish']):
                args = ('labencio','server',cfg,'node',mac,'node.local','test',mode)
                if mismatch:
                    with self.assertRaisesRegex(RuntimeError,'Wrong machine'):
                        simulate(*args)
                    self.assertEqual(actions,['stop'])
                else:
                    simulate(*args)
                    self.assertEqual(actions,['stop'] if mode=='--test' else ['reboot','kvm','stop'])
                self.assertEqual(sw.read(),plan.states[0])

    def test_keyring(self):
        cfg = {'switch':'192.168.10.20','username':'admin','switch_keyring':True}
        vault = Mock()
        vault.lookup.side_effect = [None, 'example', None, None]
        def login(sw, path, form):
            sw.jar = ['session']
            return 'ok'
        with patch.dict(Switch.__init__.__globals__, SwitchKeyring=lambda *a:vault), \
                patch('getpass.getpass',return_value='example') as prompt, \
                patch.object(Switch,'get',login), patch.object(Switch,'read') as read:
            Switch(cfg)
            Switch(cfg)
            prompt.assert_called_once()
            vault.store.assert_called_once_with('example')
            read.side_effect = RuntimeError('No valid switch data')
            with self.assertRaises(RuntimeError):
                Switch(cfg)
            with patch.object(Switch,'get',return_value='errType=1'):
                with self.assertRaises(RuntimeError):
                    Switch(cfg)
            vault.store.assert_called_once()

    def test_amt_startup(self):
        with patch('http.client.HTTPConnection') as connect, patch.object(time,'sleep'):
            conn = connect.return_value
            conn.getresponse.side_effect = [ConnectionResetError(),Mock(status=303)]
            self.assertTrue(m['wait_for_amt'](2))
            self.assertEqual(conn.close.call_count,2)
            conn.getresponse.side_effect = TimeoutError()
            self.assertFalse(m['wait_for_amt'](1))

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

    def test_counter_layout(self):
        page = "var max_port_num = 8; var all_info = {link_status:[6,6,6,6,0,6,6,6,0,0],pkts:[" + ','.join(map(str, range(34))) + "]};"
        self.assertEqual(m['counters'](page)[7],(6,30,28))
        with self.assertRaises(RuntimeError):
            m['counters'](page.replace('8;', '16;'))

    def test_inference(self):
        before = [(6,10,10)]*8
        after = before.copy()
        after[0], after[3] = (6,80,400),(6,391,79)
        self.assertEqual(m['infer_pair'](before,after,524288),(4,1))
        for bad in [(6,390,10),(6,10,399),(0,10,10),(6,0,0),(6,1100,10)]:
            after[5] = bad
            with self.assertRaises(RuntimeError):
                m['infer_pair'](before,after,524288)
        with self.assertRaises(RuntimeError):
            m['infer_pair'](before,before,524288)

    def test_verify_ports(self):
        import os
        cfg = example()
        verify = m['verify_ports']
        for target,server in [((4,1),(8,1)),((3,1),(8,1)),((4,1),(7,1)),((4,2),(8,2)),((4,1),(8,3)),((8,1),(8,1))]:
            with patch.dict(verify.__globals__,discover=Mock(side_effect=[target,server])):
                if target[1] == server[1] and target[0] != server[0]:
                    self.assertEqual(verify(None,[],cfg,'node','test'),(target[0],server[0],target[1]))
                else:
                    with self.assertRaises(RuntimeError):
                        verify(None,[],cfg,'node','test')

    def test_stale_before_write(self):
        simulate = m['install']
        cfg = example()
        sw = Fake()
        sw.write = Mock()
        with patch.dict(simulate.__globals__,Switch=lambda _:sw,output=lambda *a:'eth0',
                        run=Mock(),verify_ports=Mock(side_effect=RuntimeError('mismatch'))):
            with self.assertRaisesRegex(RuntimeError,'mismatch'):
                simulate('labencio','server',cfg,'node','test','node.local','test','install')
            sw.write.assert_not_called()

    def test_recover_unmapped(self):
        cfg = example()
        simulate = m['install']
        sw = Fake()
        record = m['Recovery'](cfg,'node','mac')
        record.save((6,8,1))
        with self.assertRaises(FileExistsError):
            record.save((7,8,1))
        with self.assertRaises(RuntimeError):
            m['Recovery'](cfg,'other','mac').ports()
        Plan(6,8,1,100).move(sw)
        with patch.dict(simulate.__globals__,Switch=lambda _:sw,run=Mock(),confirm=Mock(),
                        verify_ports=Mock(side_effect=AssertionError)):
            simulate('labencio','server',cfg,'node','mac','node.local','test','--restore')
        self.assertEqual(sw.read(),plan.states[0])
        self.assertFalse(record.path.exists())

    def test_moved_after_confirmation(self):
        simulate = m['install']
        cfg = example()
        sw = Fake()
        sw.write = Mock()
        sw.started = time.monotonic()
        with patch.dict(simulate.__globals__,Switch=lambda _:sw,run=Mock(),confirm=Mock(),
                        output=Mock(side_effect=['eth0','','eth0','1000\n1000']),
                        verify_ports=Mock(side_effect=[(4,8,1),(4,7,1)])), patch.object(sp,'run',return_value=Mock(returncode=0)):
            with self.assertRaisesRegex(RuntimeError,'moved after confirmation'):
                simulate('labencio','server',cfg,'node','mac','node.local','test','install')
        sw.write.assert_not_called()

    def test_helper(self):
        sp.run(['bash','-n','src/install-server.sh'],check=True)
        py = Path('src/install-server.sh').read_text().split("<<'PY' &\n")[1].split('\nPY\n')[0]
        compile(py,'relay','exec')


if __name__ == '__main__':
    main()
