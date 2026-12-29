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

    archive=labencio-v0.5.1-x86_64-unknown-linux-gnu.tar.gz
    grep -F "  $archive" SHA256SUMS | shasum -a 256 -c - &&
        tar -xzf "$archive" &&
        cd "${archive%.tar.gz}" &&
        mkdir -p ~/.local/bin &&
        install -m 755 labencio ~/.local/bin/labencio
    ~/.local/bin/labencio --version

Add ~/.local/bin to your PATH. See the configuration steps below.
OpenSSH and curl are required for management operations. No Labencio command requires Python at runtime.

## Updating Labencio

Run `labencio update --check` to check GitHub for a newer stable release.
Run `labencio update` to install it, or use **Update Labencio** on the
dashboard map and select **Install** after reviewing the version.

Updates preserve the current edition and architecture. They require curl,
tar and a writable user installation at `~/.local/bin/labencio`. The updater
checks the GitHub release asset's SHA-256 digest and runs the new binary's
version check before atomically replacing the executable. It leaves your
configuration, installer files and shortcuts untouched. The desktop edition
restarts the wallpaper service if active. Quit and reopen the dashboard when
you finish any SSH sessions. Checks run only on request.

## Live desktop on GNOME

The Linux desktop archive includes the CLI, Rust wallpaper renderer, GTK 4
dashboard and VTE terminal. Choose the **desktop** archive for GNOME or
the standard archive for CLI use. Both editions install the same executable
name. To install on Ubuntu 24.04 with an existing Labencio configuration, run
these commands from the download directory. Substitute aarch64 for x86_64
on ARM64.

    archive=labencio-desktop-v0.5.1-x86_64-unknown-linux-gnu.tar.gz
    grep -F "  $archive" SHA256SUMS | sha256sum -c - &&
        tar -xzf "$archive" &&
        cd "${archive%.tar.gz}" &&
        sudo apt-get install libgtk-4-1 libvte-2.91-gtk4-0 fonts-dejavu-core iproute2 iputils-ping openssh-client curl &&
        desktop/install.sh

To build the desktop from source on Ubuntu, add
`libgtk-4-dev libvte-2.91-gtk4-dev pkg-config fonts-dejavu-core iproute2
iputils-ping openssh-client curl` to the normal build and runtime tools.

    cargo build --locked --release --features desktop
    target/release/labencio wallpaper --preview /tmp/lab-preview
    target/release/labencio wallpaper --once
    target/release/labencio desktop --test
    desktop/install.sh

Use your own Labencio configuration first. The installer targets the default
`~/.config/labencio/config.toml`. It replaces `~/.local/bin/labencio`, installs
a launcher and a systemd user unit, sets the light and dark wallpapers, and
registers **Super+Alt+B**. Back up your previous binary and GNOME settings
if you want to restore them. Stop updates with
`systemctl --user disable --now labencio-wallpaper.service` and choose another
background in GNOME Settings.

### What gets displayed

- The service rereads inventory and network settings every 30 seconds. Add
  optional hardware descriptions and OS controls in `inventory.toml`, and
  switch ports, uplinks, VLANs and mesh nodes in `networks.toml`. See the
  example files. Unassigned computers appear automatically. Large inventories
  rotate through pages.
- Optionally copy `desktop.example.toml` to `desktop.toml` beside the main
  configuration. Set the local IPv4 address to restrict remote polling to that
  source. The service checks for a direct route to the configured gateway.
  Other networks can reuse the same subnet. Keep SSH host keys verified and
  use the desktop on trusted networks.
- The dots show ICMP results. A management controller can answer while the
  OS is asleep. Mesh replies require a matching neighbor MAC. SSH indicates
  a successful login and probe. AMT indicates a management response. An
  em dash means a measurement is unavailable. CPU, memory, filesystem usage,
  uptime, temperature and network rates depend on OS support. ACPI identifies
  a firmware thermal zone. On Apple Silicon, install `macmon` on the Mac
  for average CPU temperature. The probe checks the SSH path and both
  standard Homebrew bin directories, with `osx-cpu-temp` as a fallback.
  Runner state uses the listener and worker processes.
- The service uses read-only SSH probes with strict host key checking. Check
  aliases with `labencio sync-ssh --local --check`. The current snapshot and
  two PNG frames live under `$XDG_RUNTIME_DIR/labencio`. GNOME reads the
  animation from `~/.local/share/labencio/live.xml`. These files and previews
  contain private network information.
- Use `--features wallpaper` for rendering alone. A preview skips probes.
  `labencio wallpaper` runs continuously and `--once` samples once. The
  dashboard reads the current snapshot. Run `journalctl --user -u
  labencio-wallpaper.service` to diagnose missing updates.

### Interaction

Open **Super+Alt+B** and click a row or use the arrow keys. Select another
machine in the sidebar. **Open SSH** starts an embedded terminal after a
verified login. **Machine details** or **Ctrl+Shift+D** returns to the host
without disconnecting. Use **Resume SSH** to return, **Ctrl+Shift+C/V** to
copy or paste, and `exit` to disconnect. Escape backs out of the dashboard
outside the terminal.

Wake uses the existing Wake-on-LAN registration and checks for SSH. Remote
OS shutdown and reboot require an explicit hardware setting. Local controls
use systemd. Forced operations use the configured AMT provider and can lose
unsaved work. Power cycle turns the machine off, checks for the off state,
then requests power on. Check the machine manually if the second step fails.
The dashboard asks for confirmation inline and never saves typed passwords.

### Machine-readable reports

    labencio list --json
    labencio status --json
    labencio metrics --json
    labencio metrics --json node --details
    labencio metrics --json --local

Run `python3 tests/fleet.py` and `python3 tests/desktop.py` against the
desktop release build for offline integration tests. The installed desktop
has no Python dependency.

## Build from source and configure

Build with a recent stable Rust toolchain and a system linker. On Ubuntu the desktop needs Wayland or X11, libxkbcommon0 and, for X11, libxkbcommon-x11-0. On macOS install the Xcode command line tools. Management requests use system curl with Digest support.

    cargo install --locked --path .
    mkdir -p ~/.config/labencio
    cp -n config.example.toml ~/.config/labencio/config.toml

    cp -n inventory.example.toml ~/.config/labencio/inventory.toml
    cp -n networks.example.toml ~/.config/labencio/networks.toml

Replace the example node or start with an empty inventory file. The inventory
owns IPs, SSH users, host-key aliases, MACs, wake flags and provider routes.
The network file describes the main private IPv4 LAN, a RouterOS router and
a Linux WireGuard bastion. For a machine on a routed VLAN, add its inventory
name and exact private IP to `routed_inventory`. A stale address in either
file stops inventory loading. Remove the mapping and any wake relay when
moving a machine back to the main LAN. Onboarding and external access
management still require a LAN address.

Edit both files before use. Their paths resolve relative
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

For a host listed in `routed_inventory`, configure its matching `wake_relays` entry in networks.toml (see networks.example.toml). The relay SSH account needs permission to run `etherwake` on that VLAN. A routed wake without a relay fails before sending any packet. Other hosts use the RouterOS bridge.

An optional symlink named wake pointing to the labencio binary supports the original wake HOST and wake setup HOST syntax. Wake does not require the original script or Python.

## Try a console

    labencio list
    # Enable the example AMT provider and routes first
    labencio status node
    labencio kvm node

The console opens in a resizable window and fits the remote display without stretching it. Press Ctrl+Shift+C to copy visible text using local Tesseract English OCR, or Ctrl+Shift+S to copy the original console image. Verify OCR output before using commands or identifiers. Linux requires wl-clipboard on Wayland or xclip on X11. macOS uses pbcopy and osascript. Only text extraction requires Tesseract. Check the launching terminal for copy errors. The interactive window sends keyboard, pointer, buttons and wheel events to the target. Closing the window ends the session. Clipboard contents are never sent to the remote host. The target needs AMT KVM provisioned and its redirection listener enabled. For unattended use, the local consent policy must already allow the connection. Firmware and keyboard layouts can affect particular keys. The raw RGB565 stream uses substantial LAN bandwidth.

For TLS-capable AMT, configure the built-in provider with
`tls_spki_sha256` set to the base64-encoded SHA-256 digest of the DER
SubjectPublicKeyInfo. Obtain the pin from a trusted provisioning record.
Verify that management and redirection use the same key. Labencio uses
that key as the trust anchor for HTTPS on 16993 and KVM on 16995, including
BIOS reconnection. It does not check the certificate name, expiry or CA
chain in this mode. Verify key changes independently before updating the pin.
Management requires curl with HTTPS and --pinnedpubkey support.

Run `labencio kvm --check node` to check the selected transport and KVM
greeting without sending credentials or opening a window. This does not
test authentication or video.

Older AMT requires explicit `allow_plaintext = true` on an isolated trusted
LAN. Ports 16992 and 16994 carry unencrypted management traffic, screen
contents and keystrokes. Choose exactly one transport per provider.
Labencio never falls back from TLS to plaintext. Keep all AMT ports off
the public internet. Use a private IPv4 address or `ssh:node` for direct
address lookup with `ssh -G`. Proxy routes are refused.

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
    for suite in inventory wake status sync onboard external pxe install; do python3 tests/$suite.py; done
    python3 tests/management.py
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET xvfb-run -a sh -c 'LABENCIO_TEST_DISPLAY="$DISPLAY" python3 tests/console.py'

The integration tests use loopback simulators. They need Python 3, pexpect and OpenSSL. The installer tests need Linux with systemd-socket-activate and systemd-socket-proxyd. The Linux GUI test additionally uses Xvfb, xdotool and Pillow under a disposable display. Do not point that test at an interactive desktop.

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
account needs OpenSSH, sh, awk, flock, cmp, find and GNU coreutils.
The workstation reads the remote SSH config over SSH into memory, merges
the shortcuts in Rust and sends changes over the same connection. The remote
helper holds a lock and verifies each entry with ssh -G before replacing the
file. Labencio manages a marked section of
~/.ssh/config with direct LAN addresses, login names and host-key aliases.
Conflicting entries are refused. Existing nonempty files are backed up.
Authentication and host trust remain local to each machine. Retry --apply
after offline hosts return. There is no background synchronization.

## Experimental isolated installation

Use only with a TL-SG108E v6 on a trusted LAN. The switch uses plain HTTP.
Keep the workstation on the normal LAN. Copy the optional [pxe] section from
networks.example.toml into networks.toml. Set the server inventory name,
NAS tree, switch address, VLAN ID and isolated subnet. Labencio reads the
server IP and Ethernet MAC from inventory and discovers its interface.
Older releases reject the new section. Upgrade before adding it.
Enable 802.1Q and disable link aggregation. By default Labencio expects
all eight ports untagged on VLAN 1 with PVID 1. For a shared switch, describe
the exact existing table in `[pxe.layout]` as shown in networks.example.toml.
Each permanent VLAN is tagged on the uplink. An optional `access_port`
removes that reserved port from VLAN 1 and sets its PVID in the expected
table. A reserved port can also stay on VLAN 1. Labencio never provisions
these permanent VLANs. It checks the table before setup and during recovery.
Keep the same configuration until the session has been restored.

Set `excluded_hosts` (names and IP addresses) and `excluded_macs` under
`[pxe]` to exclude targets from both `install` and standalone `pxe`.
Standalone PXE uses the supplied name and inventory without switch discovery.
List any alternate SSH names or IP addresses you use. Reserved ports cannot
be used for the installation target or server.
Run one installation at a time and avoid concurrent switch administration.

The workstation requires curl and OpenSSH. The target needs an active amd64 or arm64 UEFI IPv4 network entry, SSH host
trust, a matching inventory MAC and sudo for ip, efibootmgr and systemctl.
Labencio matches MAC-qualified UEFI entries to the wired interface and stops
on ambiguity. Configure an AMT console with DHCP or use a local monitor and
keyboard. Interactive sudo prompts may appear before and after isolation.
The Linux server needs interactive sudo, systemd-run with --expand-environment,
iproute2, util-linux, dnsmasq, BusyBox httpd, curl with TFTP, grub-script-check,
systemd-socket-activate and /usr/lib/systemd/systemd-socket-proxyd. Its local tree must contain the matching EFI pair under tftp (bootx64.efi and grubx64.efi for amd64, bootaa64.efi and grubaa64.efi for arm64),
both grub.cfg and grub/grub.cfg under tftp, and http/ containing the Ubuntu
kernels, initrds and ISOs referenced by the interactive menu. The server
rewrites the server inventory IP on port 8080 in a temporary copy. The live Ubuntu menu masks systemd sleep, suspend and
hibernation targets for the installer session only. No WAN is provided.

    labencio install --ports node
    labencio install --check-switch node
    labencio install --check node
    labencio install --test node
    labencio install node

On Linux with a Secret Service provider such as GNOME Keyring, set `switch_keyring = true` in
`[pxe]` in networks.toml to remember the switch login. The first successful
switch check saves the password after validating both VLAN pages. The unlocked
desktop keyring supplies it on later runs, including restore. To replace it,
delete the matching “Labencio switch” item in Passwords and Keys and run
the check again. The switch still uses HTTP. SSH sudo and AMT are separate.

Run `labencio install node` from the workstation on the uplink side of the switch.
It discovers the target, server and uplink ports automatically. Use `--ports` only for a standalone lookup.
Labencio measures packet
counter changes during 512 KiB and 1 MiB SSH transfers from each machine,
checking the wired MACs against inventory. Both paths must agree on the
same uplink. This infers the incoming switch port and cannot distinguish
a directly attached host from one behind a downstream switch. Use dedicated
host ports.

`--check`, `--test` and live installs verify the discovered ports. Test and
install repeat discovery immediately before staging the address and changing
VLANs. Busy links, changed mappings, or inconsistent samples stop the operation.
Retry on a quiet LAN. The switch-only check just reads VLANs. Before the
first switch write, Labencio records all three ports and session identity
under `$XDG_STATE_HOME/labencio` (default `~/.local/state/labencio`).
Use `--restore` from the same workstation if interrupted. Recovery validates
the saved mapping without needing the target online. Successful cleanup
removes the record.

Discovery and checks leave network configuration unchanged. Login may replace a browser
session. The `--test` command temporarily moves the target to the isolated VLAN,
checks its SSH identity and NIC through the server, restores the original
switch settings and verifies normal SSH. It skips DHCP, TFTP, HTTP, KVM
and all boot changes. Keep the terminal open during the test.

The live install command asks for confirmation, starts an isolated temporary
server, stages a three-minute secondary client address, moves the target port
and verifies SSH over the isolated link before setting BootNext and rebooting.
Only the operator selects an installer or confirms disk changes. For a local console, keep the terminal open while using the target directly. For AMT, close KVM or interrupt the viewer with Ctrl+C,
then press Enter to reconnect. Type finish only after the installer no longer
needs its network and the one-time boot has been consumed. Renew the switch
login if asked. The server has a three-hour limit. The switch retains changes
across power loss. If interrupted after boot is requested, isolation stays
in place to avoid an unintended network boot on the home LAN.

While an interactive Ubuntu installer is running, a second terminal can stage
one SSH public key for a subsequent PXE boot in the same isolated session.

    labencio install --live-key node ~/.ssh/id_ed25519.pub

Keep the original install terminal open. This command checks the recorded
switch state and the session DHCP lease. It adds a NoCloud seed on the
temporary network at port 8081 and updates only the temporary GRUB menus.
It grants administrative access to the live installer. Use only a trusted
public key and keep the installation network isolated. This does not enable
automatic disk installation or configure the installed OS. Use the firmware
boot menu to select the same wired IPv4 PXE entry again. SSH to the live
user through localhost port 22022, with a separate known-hosts file for each
new live system. The key service stops with the installation service.

### Booting a host with no working OS

Keep the target powered off and verify its physical switch port. For an ARM64 target on port 4, run

    labencio install --manual-check arm64 4 node
    labencio install --manual arm64 4 node ~/.ssh/id_ed25519.pub

Use `amd64` for x86-64. The optional public key provides access to the live installer. Manual mode verifies the server and uplink and trusts the operator for the target port and architecture. It skips target SSH and BootNext. Wait for “Isolated PXE ready” before choosing IPv4 PXE on the local console. Keep the terminal open until network boot has ended. Type `finish` to restore the LAN. If interrupted after isolation, use `labencio install --restore node` once the client is off or booted locally.

### Restoring a session

    labencio install --restore node

Use this recovery command after confirming the target will boot locally.
It handles known partial states, verifies the original table and stops the
temporary server. For manual recovery restore the target as untagged on
VLAN 1 first, set its PVID to 1, then delete only the temporary VLAN.
