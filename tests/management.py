"""Local WS-Man integration tests. Requires pexpect. No physical target."""
import os, tempfile, threading, xml.etree.ElementTree as ET
from pathlib import Path
from http.server import BaseHTTPRequestHandler, HTTPServer
import pexpect, ssl

seen=[]
class Mock(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_POST(self):
        data=self.rfile.read(int(self.headers['Content-Length']))
        if not self.headers.get("Authorization","").startswith("Digest "):
            self.send_response(401)
            self.send_header('Content-Length','0')
            self.send_header('WWW-Authenticate','Digest realm="lab", nonce="nonce", qop="auth"')
            self.end_headers()
            return
        assert b'fake-password' not in data
        root=ET.fromstring(data)
        obj=root.findtext('.//{*}ResourceURI').split('/')[-1]
        op=root.findtext('.//{*}Action').split('/')[-1]
        seen.append((obj,op))
        if op=='Enumerate':
            body='<EnumerationContext>0</EnumerationContext>'
        elif op=='Pull':
            body='<'+obj+'>'+{
            'CIM_AssociatedPowerManagementService':'<PowerState>2</PowerState>',
            'CIM_KVMRedirectionSAP':'<EnabledState>6</EnabledState>',
            'AMT_RedirectionService':'<ListenerEnabled>true</ListenerEnabled>',
            'IPS_OptInService':'<OptInRequired>0</OptInRequired><CanModifyOptInPolicy>1</CanModifyOptInPolicy>',
            'AMT_BootSettingData':'<InstanceID>boot</InstanceID><BIOSSetup>false</BIOSSetup><Other>A&amp;B</Other>',
            }[obj]+'</'+obj+'>'
        elif op=='Put':
            assert root.findtext('.//{*}BIOSSetup')=='true'
            assert root.findtext('.//{*}Other')=='A&B'
            body='<ok/>'
        elif op=='RequestPowerStateChange':
            seen[-1]=(obj,root.findtext('.//{*}PowerState'))
            body='<ReturnValue>0</ReturnValue>'
        elif op=='SetBootConfigRole':
            assert root.findtext('.//{*}Role')=='1'
            body='<ReturnValue>0</ReturnValue>'
        else: raise AssertionError(op)
        payload=('<reply>'+body+'</reply>').encode()
        self.send_response(200)
        self.send_header('Content-Length',str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

def encrypted(directory):
    """Create a disposable self-signed AMT endpoint and its SPKI pin."""
    import ssl, subprocess, hashlib, base64
    cert = Path(directory)/'cert.pem'
    key = Path(directory)/'key.pem'
    subprocess.run(['openssl','req','-x509','-newkey','rsa:2048','-nodes',
                    '-keyout',key,'-out',cert,'-days','1','-subj','/CN=mock'],
                   check=True,stderr=subprocess.DEVNULL)
    der = subprocess.check_output(['openssl','pkey','-in',key,'-pubout','-outform','DER'])
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert,key)
    return ctx, base64.b64encode(hashlib.sha256(der).digest()).decode()

if __name__ == '__main__':
  for tls in [False, True]:
    with tempfile.TemporaryDirectory() as d, HTTPServer(('127.0.0.1',16992+tls),Mock) as srv:
        if tls:
            ctx,pin=encrypted(d)
            ctx.maximum_version=ssl.TLSVersion.TLSv1_2
            srv.socket=ctx.wrap_socket(srv.socket,server_side=True)
        threading.Thread(target=srv.serve_forever,daemon=True).start()
        cfg=Path(d)/'config.toml'
        cfg.write_text('[hosts.fake]\npower="sim"\nboot="sim"\n[providers.sim]\ntype="amt"\naddress="127.0.0.1"\nallow_plaintext=true\n')
        if tls:
            cfg.write_text(cfg.read_text().replace('allow_plaintext=true',f'tls_spki_sha256="{pin}"'))
            bad=Path(d)/'bad.toml'
            bad.write_text(cfg.read_text().replace(pin,'A'*43+'='))
            c=pexpect.spawn('./target/release/labencio',['status','fake'],env=dict(os.environ,LABENCIO_CONFIG=str(bad)),encoding='utf8',timeout=6)
            c.expect('AMT password for admin: ')
            c.sendline('fake-password')
            c.expect(pexpect.EOF)
            c.close()
            assert c.exitstatus!=0 and 'WS-Man transport failed' in c.before
        for op in ('status','power-on','power-off','reboot'):
            seen.clear()
            c=pexpect.spawn('./target/release/labencio',[op,'fake'],env=dict(os.environ,LABENCIO_CONFIG=str(cfg)),encoding='utf8',timeout=6)
            if op!='status':
                c.expect('to confirm: ')
                c.sendline(op+' fake')
            c.expect('AMT password for admin: ')
            c.sendline('fake-password')
            c.expect(pexpect.EOF)
            c.close()
            assert c.exitstatus==0,c.before
            if op=='status':
                assert len(seen)==8 and all(x[1] in ('Enumerate','Pull') for x in seen)
                assert 'KVM enabled, idle' in c.before
            else: assert seen==[('CIM_PowerManagementService',{'power-on':'2','power-off':'8','reboot':'10'}[op])]
            print(op,'passed')
        srv.shutdown()
