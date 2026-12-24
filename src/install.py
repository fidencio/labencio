"""Isolated UEFI install for a flat eight-port Easy Smart switch."""
import ast
import getpass
import warnings
import http.cookiejar
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import subprocess as sp
import sys
import tempfile
import time
import tomllib
import urllib.parse
import urllib.request


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def parse(page, key):
    match = re.search(r'var\s+' + key + r'\s*=\s*({[^}]*})', page)
    require(match, "Unexpected switch response. Check login and firmware")
    data = ast.literal_eval(re.sub(r'([a-zA-Z]+)\s*:', r'"\1":', match[1]))
    require(data['state'] == 1 and data['portNum'] == 8 and not any(data['lagIds']),
            "Expected 802.1Q enabled, eight ports and no aggregation")
    return data


def decode(q, p):
    require(q['vids'] == p['vids'] and q['count'] == p['count'] == len(set(q['vids'])),
            "Inconsistent VLAN tables")
    rows = dict(zip(q['vids'], zip(q['names'], q['tagMbrs'], q['untagMbrs'], strict=True), strict=True))
    require([t | u for _, t, u in rows.values()] == p['mbrs'], "Membership mismatch")
    return rows, p['pvids']


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


class SwitchKeyring:
    """Store only credentials for a specific management address and account."""
    def __init__(self, ip, username):
        import gi
        gi.require_version('Secret', '1')
        from gi.repository import Secret
        self.api = Secret
        self.attrs = {'service': f'labencio-switch-{ip}', 'user': username}
        self.schema = Secret.Schema.new('org.labencio.Switch', Secret.SchemaFlags.NONE,
            {key: Secret.SchemaAttributeType.STRING for key in self.attrs})
        self.label = f'Labencio switch {username}@{ip}'

    def lookup(self):
        return self.api.password_lookup_sync(self.schema, self.attrs, None)

    def store(self, password):
        require(self.api.password_store_sync(self.schema, self.attrs, self.api.COLLECTION_DEFAULT,
                self.label, password, None), 'Could not save switch password')


class Switch:
    def __init__(self, cfg):
        ip = ipaddress.IPv4Address(cfg['switch'])
        require(ip.is_private, "Expected private switch IP")
        self.base = f'http://{ip}/'
        self.jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect(),
            urllib.request.HTTPCookieProcessor(self.jar))
        warnings.filterwarnings('error', category=getpass.GetPassWarning)
        keyring = SwitchKeyring(ip, cfg['username']) if cfg.get('switch_keyring') is True else None
        password = keyring.lookup() if keyring else None
        save = keyring is not None and not password
        if not password:
            if save:
                print('Will save the switch password in GNOME Keyring after successful verification.', flush=True)
            password = getpass.getpass(f'{ip} switch password (HTTP, trusted LAN only): ')
        require(password, 'Empty switch password')
        login = self.get('logon.cgi', dict(username=cfg['username'], password=password, logon='Login'))
        error = re.search(r'(?:logonInfo\s*=\s*new Array\(|errType\s*=)\s*(\d+)', login)
        if error and int(error[1]):
            raise RuntimeError(f"Switch rejected login (code {error[1]}). Check username and saved switch credential")
        require(list(self.jar), 'Switch login returned no session cookie')
        self.started = time.monotonic()
        if save:
            self.read()
            keyring.store(password)
            print('Switch password saved in GNOME Keyring.')

    def get(self, path, form=None):
        data = urllib.parse.urlencode(form).encode() if form else None
        req = urllib.request.Request(self.base + path, data=data, headers={'Referer': self.base})
        with self.opener.open(req, timeout=6) as response:
            text = response.read(200000).decode()
            if path.startswith('Vlan') and path.endswith('.htm') and '_ds' not in text:
                names = re.findall(r'var\s+([A-Za-z0-9_]{1,32})\s*=', text)
                raise RuntimeError(f'{path} unexpected page ({len(text)} bytes, fields {names[:6]})')
            return text

    def counters(self):
        return counters(self.get('PortStatisticsRpm.htm'))

    def read(self):
        return decode(parse(self.get('Vlan8021QRpm.htm'), 'qvlan_ds'),
                      parse(self.get('Vlan8021QPvidRpm.htm'), 'pvid_ds'))

    def write(self, change):
        key, value = change
        if key == 'pvid':
            mask, vid = value
            self.get(f'vlanPvidSet.cgi?pbm={mask}&pvid={vid}')
            return
        if value is None:
            params = dict(selVlans=key, qvlan_del='Delete')
        else:
            name, tag, untag = value
            params = dict(vid=key, vname=name)
            for i in range(8):
                params[f'selType_{i+1}'] = 1 if tag & (1 << i) else 0 if untag & (1 << i) else 2
            params['qvlan_add'] = 'Add/Modify'
        self.get('qvlanSet.cgi?' + urllib.parse.urlencode(params))


def counters(page):
    # SG108E v6 includes padding after the eight physical ports.
    def array(name, size):
        match = re.search(r'\b' + name + r'\s*:\s*\[([0-9,\s]+)\]', page)
        require(match, 'Missing switch counter field ' + name)
        values = list(map(int, match[1].strip().rstrip(',').split(',')))
        require(len(values) >= size, 'Incomplete port statistics')
        return values[:size]

    require(re.search(r'var\s+max_port_num\s*=\s*8\s*;', page), 'Expected eight physical ports')
    links = array('link_status', 8)
    data = array('pkts', 32)
    return [(links[i], data[4*i+2], data[4*i]) for i in range(8)]


def infer_pair(before, after, size):
    # An SSH download enters the switch at the host and leaves towards
    # the workstation. Reject background transfers rather than ranking ports.
    minimum = size // 1500
    pair = []
    for field in (1, 2):
        candidates = []
        for port, (a, b) in enumerate(zip(before, after, strict=True), 1):
            delta = b[field] - a[field]
            require(a[0] == b[0] and delta >= 0, 'Link or counter reset during check')
            if delta >= minimum:
                require(b[0] and delta <= minimum * 1.5, 'Unexpected traffic volume. Retry when idle')
                candidates.append((port, delta))
        require(len(candidates) == 1, 'Ambiguous port counters. Retry when the switch is quiet')
        pair.append(candidates[0])
    (source, rx), (uplink, tx) = pair
    require(source != uplink and abs(rx - tx) <= minimum * 0.1, 'Inconsistent switch path')
    return source, uplink


def discover(sw, ssh, host, mac, device=None):
    # Verify the interface actually carrying this SSH stream, including
    # on hosts that have both wired and wireless addresses.
    require(re.fullmatch(r'(?:[0-9a-f]{2}:){5}[0-9a-f]{2}', mac), 'Invalid Ethernet MAC')
    guard = ('set -e; set -- $SSH_CONNECTION; '
             """nic=$(ip -o -4 route get "$1" from "$3" | awk '{for(i=1;i<NF;i++) if($i=="dev") print $(i+1)}'); """
             f'test "$(cat /sys/class/net/$nic/address)" = {mac}; ')
    if device:
        guard += 'test "$nic" = ' + shlex.quote(device) + '; '
    pairs = []
    for size in (524288, 1048576):
        before = sw.counters()
        data = run(*ssh, '-oCompression=no', '-oControlPath=none', host,
                   guard + f'head -c {size} /dev/zero', stdout=sp.PIPE, timeout=15).stdout
        require(len(data) == size, 'Incomplete SSH transfer')
        time.sleep(0.35)
        pairs.append(infer_pair(before, sw.counters(), size))
    require(pairs[0] == pairs[1], f'Inconsistent port for {host}')
    return pairs[0]


def verify_ports(sw, ssh, cfg, target, mac):
    server = cfg['server']
    target_port, uplink = discover(sw, ssh, target, mac)
    nas_port, nas_uplink = discover(sw, ssh, server, cfg['server_mac'].lower(), cfg.get('device'))
    require(len({target_port, nas_port, uplink}) == 3 and uplink == nas_uplink,
            'Expected separate wired ports and one common uplink')
    print(f'Detected {target} on port {target_port}, {server} on port {nas_port}, uplink on port {uplink}', flush=True)
    return target_port, nas_port, uplink


BASELINE = ({1: ('Default', 0, 255)}, [1] * 8)


class Recovery:
    """Remember the exact physical session even when SSH is no longer reachable."""
    def __init__(self, cfg, target, mac):
        root = Path(os.environ.get('XDG_STATE_HOME') or Path.home()/'.local/state')
        address = ipaddress.IPv4Address(cfg['switch'])
        self.path = root / 'labencio' / f'install-{address}.json'
        self.identity = {k: cfg[k] for k in ('switch', 'server', 'vlan')}
        self.identity.update(target=target, mac=mac)

    def save(self, ports):
        self.path.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=self.path.parent, mode='w') as f:
            json.dump(dict(self.identity, port=ports[0], server_port=ports[1], uplink_port=ports[2]), f)
            f.flush()
            os.fsync(f.fileno())
            os.link(f.name, self.path)

    def ports(self):
        record = json.loads(self.path.read_text())
        ports = tuple(record.pop(k) for k in ('port', 'server_port', 'uplink_port'))
        require(record == self.identity, 'Recovery record belongs to a different target or switch configuration')
        return ports


class Plan:
    def __init__(self, target, server, uplink, vid):
        require(len({target, server, uplink}) == 3 and
                all(type(i) is int and 1 <= i <= 8 for i in (target, server, uplink))
                and 2 <= vid <= 4094, "Invalid VLAN or conflicting ports")
        t, s = 1 << (target - 1), 1 << (server - 1)
        normal = ('Default', 0, 255)
        private = ('PXE', s, t)
        initial = [1] * 8
        isolated = initial.copy()
        isolated[target-1] = vid
        both = {1: normal, vid: private}
        reduced = ('Default', 0, 255 ^ t)
        self.states = [({1: normal}, initial), (both, initial), (both, isolated),
                       ({1: reduced, vid: private}, isolated)]
        self.forward = [(vid, private), ('pvid', (t, vid)), (1, reduced)]
        self.reverse = [(vid, None), ('pvid', (t, 1)), (1, normal)]

    def move(self, switch, restore=False):
        idx = self.states.index(switch.read())
        require(restore or idx == 0, "Switch is not at baseline")
        while idx != (0 if restore else 3):
            require(switch.read() == self.states[idx], "Switch changed concurrently")
            switch.write(self.reverse[idx-1] if restore else self.forward[idx])
            idx += -1 if restore else 1
            require(switch.read() == self.states[idx], "Switch did not confirm change")


def run(*args, **kw):
    return sp.run(args, check=True, **kw)


def output(*args, input_data=None):
    return run(*args, input=input_data, stdout=sp.PIPE, text=True, timeout=20).stdout.strip()


def confirm(text):
    require(input(f"Type '{text}' to continue: ") == text, "Cancelled")


def wait_for_amt(attempts=16):
    # A local ssh listener accepts TCP even while the remote AMT is down.
    # Wait for an HTTP reply without sending any credentials.
    print('Waiting for AMT after reboot...', flush=True)
    for attempt in range(attempts):
        conn = http.client.HTTPConnection('127.0.0.1', 16992, timeout=4)
        try:
            conn.request('GET', '/')
            if conn.getresponse().status in (200, 301, 302, 303, 401):
                return True
        except (OSError, http.client.HTTPException):
            pass
        finally:
            conn.close()
        if attempt + 1 < attempts:
            time.sleep(3)
    return False


def install(binary, script, cfg, target, mac, hostkey, user, mode):
    server = cfg['server']
    require(server != target and re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_.-]*', server),
            'Invalid server')
    ssh = ['ssh', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-oConnectTimeout=6']
    if mode == '--ports':
        verify_ports(Switch(cfg), ssh, cfg, target, mac)
        return
    vid = cfg['vlan']
    if mode == '--check-switch':
        require(Switch(cfg).read() == BASELINE, 'Unexpected VLAN baseline')
        print('Switch matches saved baseline. No settings changed.')
        return
    recovery = Recovery(cfg, target, mac)
    if mode == '--restore':
        require(recovery.path.exists(), 'No saved installation session')
        ports = recovery.ports()
        plan = Plan(*ports, vid)
        sw = Switch(cfg)
        print(f'Restoring {target} port {ports[0]} from VLAN {vid}')
        confirm('restore ' + target)
        plan.move(sw, True)
        run('ssh', '-tt', '-oStrictHostKeyChecking=yes', server,
            'if systemctl is-active --quiet labencio-install.service; then sudo systemctl stop labencio-install.service; fi')
        recovery.path.unlink(missing_ok=True)
        return
    require(not recovery.path.exists(), f'Unfinished install session. Check {recovery.path} before using --restore')
    net = ipaddress.IPv4Network(cfg['subnet'])
    require(net.is_private and net.prefixlen == 24 and
            not net.overlaps(ipaddress.IPv4Network(cfg['lan'])), 'Use a separate private /24')
    ip, client = str(net[1]), str(net[2])
    remote = [*ssh, server]
    tree = cfg['tree']
    require(tree.startswith('/') and re.fullmatch(r'[/a-zA-Z0-9_.-]+', tree), 'Invalid NAS path')
    server_mac = cfg['server_mac'].lower()
    require(re.fullmatch(r'(?:[0-9a-f]{2}:){5}[0-9a-f]{2}', server_mac), 'Invalid server MAC')
    device = output(*remote, f"grep -ilx {server_mac} /sys/class/net/*/address | cut -d/ -f5")
    cfg = dict(cfg, device=device)
    require(re.fullmatch(r'[a-zA-Z0-9_-]+', device), 'Invalid device')
    prefix = f'test -d /sys/class/net/{device} && test -r {tree}/tftp/bootx64.efi && '
    output(*remote, prefix + f'test -r {tree}/tftp/grub/grub.cfg && test -d {tree}/http && '
           'test ! -e /run/labencio-install && command -v dnsmasq busybox grub-script-check setpriv curl ip')
    iface = output(*ssh, target, f"grep -ilx {mac} /sys/class/net/*/address | cut -d/ -f5")
    require(re.fullmatch(r'[a-zA-Z0-9_-]+', iface), "Target NIC doesn't match inventory")
    run(binary, 'pxe', '--check', target)
    sw = Switch(cfg)
    require(sw.read() == BASELINE, 'Expected only untagged VLAN 1 on all ports, PVID 1')
    ports = verify_ports(sw, ssh, cfg, target, mac)
    plan = Plan(*ports, vid)
    if mode == '--check':
        print('Read-only checks passed. Port mappings match.')
        return
    testing = mode == '--test'
    require(testing or mode == 'install', 'Unknown mode')
    if testing:
        print('Ports verified. Temporary loss of LAN access to the target. No reboot or PXE.')
    else:
        print('Ports verified. Keep this terminal open until the installer has finished.')
    confirm(('test ' if testing else 'install ') + target)
    with tempfile.TemporaryDirectory() as tmp:
        token = secrets.token_hex(8)
        path = '/run/labencio-install/' + token
        ctl = tmp + '/ssh'
        uid, gid = output(*remote, 'id -u; id -g').splitlines()
        require(uid.isdecimal() and gid.isdecimal() and int(uid) > 0, "Invalid SSH identity")
        args = [device, str(vid), ip, client, mac, tree, str(ipaddress.IPv4Address(cfg['original_ip'])), token, uid, gid, 'test' if testing else 'install']
        command = shlex.join(['sudo', 'systemd-run', '--expand-environment=no', '--collect', '--unit=labencio-install',
                              '--property=RuntimeMaxSec=' + ('3min' if testing else '3h'), '/bin/bash', '-c', script, 'install', *args])
        tunnel = [*ssh, '-S', ctl]
        changed = connected = armed = False
        try:
            run(*ssh, '-tt', server, command)
            for _ in range(12):
                if sp.run([*remote, 'test -f ' + path + '/ready'], timeout=12).returncode == 0:
                    break
                time.sleep(1)
            else:
                raise RuntimeError('Isolated server failed startup. Check journalctl -u labencio-install')
            forwards = []
            for local, dest in ([(22022,22)] if testing else [(16992,16992), (16994,16994), (22022,22)]):
                forwards += ['-L', f'127.0.0.1:{local}:{path}/{dest}']
            run(*tunnel, '-M', '-fNT', '-oExitOnForwardFailure=yes', *forwards, server)
            connected = True
            require(verify_ports(sw, ssh, cfg, target, mac) == ports,
                    'Switch path moved after confirmation. No VLAN changes made')
            run(*ssh, target, f'sudo -n ip addr add {client}/24 dev {iface} valid_lft 180 preferred_lft 180')
            recovery.save(ports)
            changed = True
            plan.move(sw)
            isolated = [*ssh, '-oHostname=127.0.0.1', '-oProxyJump=none', '-oControlPath=none',
                        '-oHostKeyAlias=' + hostkey, '-p', '22022', '-l', user, target]
            time.sleep(2)
            require(output(*isolated, f'cat /sys/class/net/{iface}/address').lower() == mac,
                    'Wrong machine in isolated network')
            if testing:
                require(sw.read() == plan.states[-1], 'Isolation changed')
                print('Confirmed target SSH host key and NIC over isolated VLAN. Restoring LAN.')
                return
            entry = output(*isolated, 'LC_ALL=C efibootmgr')
            boot = output(binary, 'install-select', input_data=entry)
            output(*remote, 'test -f ' + path + '/ready')
            require(sw.read() == plan.states[-1], 'Isolation changed')
            reboot = ('set -e; export LC_ALL=C; test "$(efibootmgr)" = ' + shlex.quote(entry) +
                      f'; sudo -n efibootmgr -n {boot} >/dev/null; efibootmgr | grep -ix "BootNext: {boot}"; '
                      'sudo -n systemctl reboot --no-block')
            # A reboot can close SSH before it returns an exit status. Keep isolation
            # in place until the operator confirms the boot has completed.
            armed = True
            result = sp.run([*isolated, reboot])
            if result.returncode:
                print('Boot status uncertain. Check console and clear any pending BootNext before restoring LAN.')
            viewer = Path(tmp) / 'console.toml'
            viewer.write_text(f'[hosts.{json.dumps(target)}]\nconsole="local"\n[providers.local]\n'
                              'type="amt"\naddress="127.0.0.1"\nallow_plaintext=true\n')
            while True:
                print('Close the viewer when the installation has finished. Session limit 3 hours.')
                try:
                    if wait_for_amt():
                        sp.run([binary, 'kvm', target], env=dict(os.environ, LABENCIO_CONFIG=str(viewer)))
                    else:
                        print('AMT has not answered yet. The isolated session is still running.')
                except KeyboardInterrupt:
                    print('Viewer interrupted. The temporary network is still active.')
                if input("Enter to reconnect or type 'finish' to restore LAN: ").strip() == 'finish':
                    armed = False
                    break
        finally:
            if connected:
                sp.run([*tunnel, '-O', 'exit', server])
            if armed:
                raise RuntimeError('Boot may still be in progress. Leaving VLAN isolated. After checking local boot, use labencio install --restore ' + target)
            if changed:
                print('Restoring LAN. If interrupted, use labencio install --restore ' + target, flush=True)
            try:
                if changed:
                    try:
                        if time.monotonic() - sw.started > 480:
                            print('Renew switch login for LAN restore')
                            sw = Switch(cfg)
                        plan.move(sw, True)
                    except Exception:
                        print('Automatic restore failed. Run labencio install --restore ' + target, file=sys.stderr)
                        raise
                    print('Original VLAN and PVID verified')
                    if testing:
                        run(*ssh, target, f'sudo -n ip addr del {client}/24 dev {iface} && '
                            f'test "$(cat /sys/class/net/{iface}/address)" = {mac}', timeout=15)
                        print('Normal SSH verified and temporary address removed.')
            finally:
                run(*remote, f'if test -d {path}; then touch {path}/stop; '
                    f'for n in 1 2 3 4 5; do test -d {path} || exit 0; sleep 1; done; exit 1; fi')
            if changed:
                recovery.path.unlink()


if __name__ == '__main__':
    try:
        binary, config, target, mac, hostkey, user, mode = sys.argv[1:]
        install(binary, os.environ['LABENCIO_SERVER_SCRIPT'], tomllib.loads(config), target,
                    mac.lower(), hostkey, user, mode)
    except (Exception, KeyboardInterrupt) as e:
        print('Install stopped:', str(e) if not isinstance(e, sp.SubprocessError) else 'command failed', file=sys.stderr)
        sys.exit(1)
