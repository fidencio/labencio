# Labencio

Remote console, boot and power controls for a small lab. The built-in AMT provider draws the desktop in a native Rust window on Linux and macOS. No browser, npm, VNC viewer, or local listening port is involved.

## Install a binary

Download the archive for your platform and SHA256SUMS from the
[releases page](https://github.com/fidencio/labencio/releases).
Choose aarch64-apple-darwin for Apple Silicon, aarch64-unknown-linux-gnu
for ARM64 Linux or x86_64-unknown-linux-gnu for Intel/AMD Linux.
Linux packages are built on Ubuntu 24.04 with glibc. The macOS binary
has an ad hoc signature and is not notarized by Apple.

From the download directory, set the archive name to match your platform.

    archive=labencio-v0.1.1-x86_64-unknown-linux-gnu.tar.gz
    grep -F "  $archive" SHA256SUMS | shasum -a 256 -c - &&
        tar -xzf "$archive" &&
        cd "${archive%.tar.gz}" &&
        mkdir -p ~/.local/bin &&
        install -m 755 labencio ~/.local/bin/labencio
    ~/.local/bin/labencio --version

Add ~/.local/bin to your PATH. See the configuration steps below.
OpenSSH and curl are required for management operations.

## Build from source and configure

Build with a recent stable Rust toolchain and a system linker. On Ubuntu the desktop needs Wayland or X11, libxkbcommon0 and, for X11, libxkbcommon-x11-0. On macOS install the Xcode command line tools. Management requests use system curl with Digest support.

    cargo install --locked --path .
    mkdir -p ~/.config/labencio
    cp -n config.example.toml ~/.config/labencio/config.toml

    cp -n inventory.example.toml ~/.config/labencio/inventory.toml
    cp -n networks.example.toml ~/.config/labencio/networks.toml

Replace the example node or start with an empty inventory file. The inventory
owns IPs, SSH users, host-key aliases, MACs, wake flags and provider routes.
The network file describes one private IPv4 LAN, a RouterOS router and a Linux
WireGuard bastion. Edit both files before use. Their paths resolve relative
to config.toml. Keep these files private and separate from the source tree.

Run `labencio sync-ssh --local --apply` to generate workstation shortcuts
without contacting the fleet. Create ~/.ssh first and keep custom identity
settings outside the managed section. The workstation uses OpenSSH with
Match localnetwork support and verifies the gateway via SSH to select the
direct path. Otherwise it uses ProxyJump through the bastion. Configure
the infrastructure SSH aliases and verify their host keys separately.

 LABENCIO_CONFIG can select another file. Protect this file like a script because it can name executable providers.

## Fleet status

Run `labencio status` for direct and external SSH results across inventory machines. Set bastion in networks.toml. Use an SSH host alias with trusted keys. Without it, external checks show NOT CONFIGURED.

Both `labencio list` and `labencio status` show configured AMT web URLs for direct use on the trusted LAN. SSH reachability through a bastion does not imply remote AMT access.

Each route uses a fresh noninteractive SSH connection to run `true`, with a nine-second limit for direct access or 16 seconds via the bastion. A timeout gets one retry after 300 ms. A second timeout is reported as TIMEOUT. SSH authentication and host-key failures are never retried. Internal checks bypass SSH proxies. External checks go through the specified bastion even on the LAN. UP means the login succeeded. UNREACHABLE can also mean a blocked route or a failed jump host. The remaining columns describe registered wake and management capabilities. The overview never sends wake packets or requests AMT credentials. Use `labencio status HOST` for detailed provider status.

## Wake-on-LAN

    labencio wake --help
    labencio wake setup HOST
    labencio wake HOST

The native wake command uses inventory wake flags and MACs. Legacy single-file configurations still read ~/.config/wake/HOST. It uses OpenSSH with trusted host keys and your configured network routes. Setup discovers the wired Linux interface serving SSH and uses remote sudo to enable magic packets with ethtool and NetworkManager or Netplan. Configure firmware support first. Existing registrations do not need setup again.

Wake checks SSH first. For an offline host it asks the configured MikroTik router to send a magic packet on the configured LAN interface, checks the router acknowledgement, then polls SSH and resends after 30 seconds if needed. Ctrl+C cancels the loop. SSH authentication and host-key failures stop the command. No AMT credentials are used. Wake is separate from the management provider's power-on command.

An optional symlink named wake pointing to the labencio binary supports the original wake HOST and wake setup HOST syntax. Wake does not require the original script or Python.

## Try a console

    labencio list
    # Enable the example AMT provider and routes first
    labencio status node
    labencio kvm node

The console opens in a resizable window and fits the remote display without stretching it. Press Ctrl+Shift+C to copy visible text using local Tesseract English OCR, or Ctrl+Shift+S to copy the original console image. Verify OCR output before using commands or identifiers. Linux requires wl-clipboard on Wayland or xclip on X11. macOS uses pbcopy and osascript. Only text extraction requires Tesseract. Check the launching terminal for copy errors. The interactive window sends keyboard, pointer, buttons and wheel events to the target. Closing the window ends the session. Clipboard contents are never sent to the remote host. The target needs AMT KVM provisioned and its redirection listener enabled. For unattended use, the local consent policy must already allow the connection. Firmware and keyboard layouts can affect particular keys. The raw RGB565 stream uses substantial LAN bandwidth.

This provider targets older, non-TLS AMT on 16992 and 16994. It requires explicit allow_plaintext and private IPv4. Digest authentication does not encrypt screen contents, keys or management traffic. Use an isolated trusted management network. Do not expose these ports to the Internet. This version does not support TLS-only AMT. The address ssh:node uses ssh -G for the HostName only. A proxy route is refused. No SSH tunnel is created. A literal private address also works.

The default password prompt does not save credentials. For an existing keychain entry, set keyring to its service name. The account is the AMT user. macOS uses the security command. Linux uses secret-tool with service and user attributes.

## Power and next boot

    labencio power-on node
    labencio bios node
    labencio reboot node
    labencio power-off node

Each asks for the exact command and host without the labencio prefix. Reboot is a hardware reset and power-off is hard power loss. Shut down the OS normally whenever possible. For a running AMT host, bios opens the interactive console, waits for video, requests firmware setup for one boot and performs a hard reset. Save work first. Console, boot and power must use the same AMT provider. Use the firmware menus to select a boot device or change boot order. Available options depend on the firmware. After a BIOS reset the window reconnects automatically, retrying only the console up to eight times. If that fails, reconnect with labencio kvm node. If firmware rejects the second request, the flag may have changed without activation. Check the target before retrying.

## Adding other management hardware

Each host maps console (kvm), power (status and power commands), and boot (bios) independently to named providers. Missing routes fail explicitly. A provider with type external launches an absolute executable with exactly two arguments, the operation and the provider target. No shell is involved. The adapter handles authentication and the complete requested operation. Exit zero on success. Below is an example of the interface. The referenced adapters are placeholders.

    [hosts.example]
    ip = "10.52.0.11"
    user = "operator"
    console = "desk"
    power = "board"
    boot = "board"

    [providers.desk]
    type = "external"
    program = "/opt/lab/console-adapter"
    target = "desk-kvm"

    [providers.board]
    type = "external"
    program = "/opt/lab/bmc-adapter"
    target = "server-bmc"

Native JetKVM, PiKVM and Redfish/IPMI adapters are future work. The AMT handshake is isolated in src/kvm.rs. Framebuffer handling, rendering, and WS-Management live in separate modules.

## Tests

    cargo test --locked
    cargo build --release --locked
    for suite in inventory wake status sync onboard external pxe; do python3 tests/$suite.py; done
    python3 tests/management.py
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET xvfb-run -a sh -c 'LABENCIO_TEST_DISPLAY="$DISPLAY" python3 tests/console.py'

The integration tests use loopback simulators. They need Python 3 and pexpect. The Linux GUI test additionally uses Xvfb, xdotool and Pillow under a disposable display. Do not point that test at an interactive desktop.

## One-time network boot

Use `labencio pxe --check node` while the installed Linux OS is reachable via SSH. Check that the selected firmware entry is correct. `labencio pxe node` asks for confirmation and uses sudo and efibootmgr to set BootNext. An existing BootNext or ambiguous selection stops the command. Keep the local OS first in BootOrder. The command leaves the machine running. Arrange the installation VLAN before restarting. Switch configuration and AMT relay setup remain separate.

## Control external SSH for a home lab host

Set router and bastion in networks.toml to your SSH aliases.
Run from the home LAN with a trusted SSH key and an existing wake registration.

    labencio external HOST status
    labencio external HOST on
    labencio external HOST off

Status reads the router allowlist. It does not test a login. Off removes
the exact static allowlist entry for new bastion SSH connections. It leaves
existing sessions, LAN access and WireGuard routes alone. Both operations
require a matching static DHCP reservation and work with the target offline.
Permission changes persist until explicitly changed. Keep another access
path available when disabling a relay.

Run `labencio external HOST` for a preview. On requires direct SSH access
and adds only the host /32
to the existing single-peer WireGuard config and live routes on the Linux bastion,
and the reserved IP to the configured RouterOS firewall list. This adapter assumes
a bound static DHCP lease and a forwarding rule matching the configured
tunnel, interfaces, address list and SSH port. It requires passwordless sudo
on the bastion and RouterOS access. No public listener or NAT rule is created.
A fresh SSH login through the bastion verifies access. If verification fails,
the command attempts to reverse its additions. If interrupted, inspect both
systems and the root-only backup in /etc/wireguard before retrying.

### Onboarding a wired Linux machine

From the home workstation, first verify the host key and key-based login
with `ssh user@machine.local`. Configure the router and bastion as for the external command.

    labencio onboard --check user@machine.local
    labencio onboard user@machine.local

Review the plan and type the requested confirmation. Use --apply to skip
that confirmation. Onboarding reserves the current lease, adds a workstation
SSH alias with a bastion fallback, registers the host, sets up wired wake
unless --no-wake is given, and refreshes LAN aliases. Onboarding leaves
bastion permissions unchanged by default. Pass --external to explicitly
enable external SSH or use `labencio external HOST on` later.
Detected AMT on port 16992 creates a trusted-LAN plaintext profile for new
hosts. Firmware provisioning is separate. Wake setup may prompt for sudo.
Only add --passwordless-sudo to grant unrestricted passwordless root access.
Steps can persist after a later failure. Resolve the reported issue and rerun.

    labencio sync-ssh --check
    labencio sync-ssh --apply

Each run generates workstation and fleet SSH settings from inventory.toml. Each Linux
account needs Python 3 and OpenSSH. Labencio manages a marked section of
~/.ssh/config with direct LAN addresses, login names and host-key aliases.
Conflicting entries are refused. Existing nonempty files are backed up.
Authentication and host trust remain local to each machine. Retry --apply
after offline hosts return. There is no background synchronization.
