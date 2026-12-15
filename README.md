# ProxCtrl for Linux phones

A native GTK4/libadwaita version of [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl), the app that
manages your [Proxmox VE](https://www.proxmox.com/en/proxmox-virtual-environment) 8 or 9 server,
for Linux phones (postmarketOS/Alpine, Phosh). Written in Rust against the Proxmox VE API, with the
Ctrl Tonal look of the Android app (1.17). No Android runtime, no emulation, no web view: the consoles
are native too (a VTE terminal for containers and the node shell, and a built-in VNC client for VM
screens).

## Install on your phone (postmarketOS / Alpine, aarch64)

Download `ProxCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the
[latest release](https://github.com/VoidedKN0X/ProxCtrl-Linux/releases/latest), then on the phone:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring vte3-gtk4
tar xzf ProxCtrl-Linux-*-aarch64-alpine.tar.gz && cd ProxCtrl-Linux-*-aarch64-alpine
sh install.sh
```

Open ProxCtrl and enter your node's address, like `192.168.1.10` (without `https://` and a port,
ProxCtrl uses HTTPS on port 8006; for a reverse proxy enter the full address, like
`https://pve.example.com`). Sign in with an **API token** (recommended, see below) or with a
**password** (two-factor codes and recovery keys work too). If your node uses the self-signed
certificate Proxmox created on install, compare the fingerprint ProxCtrl shows with the one under
Datacenter › your node › System › Certificates (or `pvenode cert info`), then tap **Trust**.

## Features

Everything ProxCtrl for Android does, on a Linux phone:

- **Overview** of your nodes: CPU load with its history, memory, root disk, swap, IO delay and
  load, live CPU, memory and network graphs, the node shell button, the guests running, and the
  **attention list** (full guest disks and storages, high memory, offline nodes, guests that should
  run, failed tasks and backups, backups too old, guests in no backup job, subscription, updates,
  high availability).
- **Guests**: every container and VM with CPU, memory and disk use (VM disks from the QEMU guest
  agent), tags in the web UI's colours, search, sorting, filters, a compact view, and bulk start,
  shut down, reboot and stop after a confirmation.
- **Create guests** from the + on Guests: a new container (template, password or SSH key,
  unprivileged, nesting, disk, CPU, memory, network with DHCP or static IPv4/IPv6 and VLAN, DNS) or
  a new VM (ISO, SeaBIOS or UEFI with Secure Boot and TPM, q35 or i440fx, SCSI controller, disk,
  CPU, memory, ballooning, network, guest agent), or a full or linked clone of a template, with the
  task log right after.
- **Guest pages** with live status, graphs for the last hour to year, power controls (start, shut
  down, reboot, stop, pause, resume, hibernate), IP addresses, notes (Markdown), resources (edit
  cores, memory and swap, edit tags, grow a disk after typing the guest ID), the console, snapshots,
  backups and restore, and the guest's task history.
- **Snapshots** as a tree with **Now**: take one (name checked as you type, description, RAM for
  running VMs), roll back or delete after typing the guest ID.
- **Backups** of a guest on every backup storage of its node (Proxmox Backup Server too): **Back up
  now** (storage, mode, compression, notes, protection), **Restore** with a typed guest ID, delete.
- **Firewall rules** of a guest: add, edit, switch on or off, move up or down and delete.
- **Guest agent** actions for VMs: freeze and thaw the file systems, a clean shutdown through the
  agent, and running a command with its exit code and output.
- **Cloud-init** for VMs: user, password, SSH keys, package upgrade, DNS, IP settings, and
  **Regenerate image** with what changed since the image was written.
- **Move disks** of VMs (also while running) and containers to another storage, with format,
  delete-original and speed-limit options. **Migrate** to another node on a cluster. **Clone**,
  **Convert to template** and **Delete** (after typing the guest ID).
- **Consoles**: containers and serial consoles open a terminal, VMs show their screen, and the
  **node shell** opens from the Overview and the Node tab, with an extra-keys bar (Esc, Tab,
  sticky Ctrl and Alt, Super for VMs, arrows, Home, End, Page Up/Down, Delete, Ctrl+Alt+Del for VMs,
  Paste) and font size buttons. **Console text**: the terminal's text (with up to 2,000 lines of
  scrollback) to select, copy all or save to a file.
- **Storage**: storages and their content (backups, ISO images, container templates, disks) with
  filters, deleting backups, **ISO upload** from the file picker or by opening an `.iso`/`.img` file
  with ProxCtrl (leaving the upload screen stops it, and nothing is stored), container templates to
  download, OCI images from a registry (Proxmox VE 9.1+), disks with S.M.A.R.T. health and wearout,
  ZFS pools with their devices, LVM and LVM-thin, and **backup jobs** you can run now and edit (on or
  off, name, schedule, mode, compression, which guests).
- **Tasks**: what runs right now with its latest log line, a progress bar and **Stop**; the history
  with status, type, user and guest filters and Load more; every task's details and full log, which
  follows new lines while the task runs, with copy and line wrapping.
- **Node**: status and hardware, graphs for the last hour to year, **services** (start, stop,
  restart), **updates** with changelogs and a package database refresh (and a note when a newer
  kernel waits for a reboot), **network and SDN**, **GPU and PCI passthrough** (which card is given to
  which guest), reboot and shutdown after typing the node name, and **Wake-on-LAN**.
- **Clusters** (shown when there is more than one node): members and quorum, high availability,
  storage replication and Ceph.
- **Notifications**: ProxCtrl's own background checks every 15, 30 or 60 minutes (guest disk almost
  full, node memory or CPU high for a chosen period, guest stopped unexpectedly, task failed, backup
  failed, storage almost full, ZFS pool degraded, disk SMART failure, server unreachable, updates
  available), one notification per problem that goes away when the problem does, and **push from
  Proxmox** through your own ntfy server (see below).
- **Several servers**, signed in with an API token or a password (two-factor codes too), with a list
  of what each sign-in is allowed to do; anything not allowed is greyed out.
- **Works offline**: the last Overview and guest list stay on screen, marked as out of date, when the
  server can't be reached (stored encrypted).
- **Open a guest from other apps** with a `proxctrl://guest/<id>` link; a link never changes anything.
- **Export and import** of ProxCtrl's own settings (the Android app's file format; never logins,
  certificates or the app lock).
- **Safe by design**: read-only mode that blocks every change at the connection level, confirmation
  before bulk actions, the guest ID typed in before rolling back or deleting a snapshot, restoring a
  backup, growing a disk, making a template or deleting a guest, the node name before a reboot or
  shutdown, certificate pinning, HTTPS by default (plain HTTP only for an address you accepted after a
  warning), redirects never followed, token secrets and passwords encrypted with a key in the keyring
  (gnome-keyring), and the **app lock** with its own PIN (600,000 rounds of PBKDF2), fingerprint
  unlock through fprintd, a wait after wrong PINs that survives restarts, "lock again" timing,
  **Confirm changes** before anything changes a server, **Background checks while locked** (off:
  your logins are also encrypted with the PIN while ProxCtrl is locked), and "Forgot PIN?".
- **Ctrl Tonal look**: every screen in deep tones of one colour (soft light ones in light mode),
  worked out from ProxCtrl's yellow or, with **Colour from wallpaper** (on by default), from the
  phone's accent colour; solid rounded cards, the CPU load as a glowing ring, a floating pill tab
  bar that blurs what scrolls under it, **Reduce transparency**, light ticks through feedbackd on switches and tabs, and the system
  fonts only. System, Light, Dark and Pure black themes, a tablet layout, and English, Dutch, French
  and German following the phone's language. And a hidden easter egg.

## Create an API token for ProxCtrl

ProxCtrl works best with its own Proxmox user and a token that can only do what the app needs. On
your node, as root (Proxmox VE 9; on 8 use `VM.Monitor` instead of `VM.GuestAgent.Audit`):

```sh
pveum role add ProxCtrl.Operator --privs "VM.Audit VM.GuestAgent.Audit Sys.Audit Datastore.Audit SDN.Audit VM.PowerMgmt VM.Console VM.Snapshot VM.Snapshot.Rollback VM.Backup Datastore.AllocateSpace Sys.Console"
pveum user add proxctrl@pve --comment "ProxCtrl app"
pveum user token add proxctrl@pve phone --privsep 1 --comment "ProxCtrl on my phone"
pveum acl modify / --users proxctrl@pve --roles ProxCtrl.Operator
pveum acl modify / --tokens 'proxctrl@pve!phone' --roles ProxCtrl.Operator
```

Enter the token ID `proxctrl@pve!phone` and the secret the second command printed. The
[Android README](https://github.com/VoidedKN0X/ProxCtrl#create-an-api-token-for-proxctrl) lists a
read-only role and the optional privileges for editing, creating guests, updates and services.

### Push from Proxmox through ntfy

Under Settings › Notifications, turn on **Receive Proxmox notifications** and enter your ntfy
server. ProxCtrl makes its own secret topic, listens on it, and shows the **push address** (treat it
like a password). Tap **Copy commands** and run them in your node's shell as root: they add a webhook
target `proxctrl` and four matchers (failed backups, fencing and replication, updates, system mail
for ZFS and SMART) and send a test notification. The background checks keep running alongside.

## Build

```sh
scripts/make-sysroot.sh                          # once: the phone's libraries (Alpine aarch64)
scripts/build-phone.sh --release                 # cross-build for the phone
PHONE=user@172.16.42.1 scripts/install-phone.sh  # build and install into the phone's ~/.local
scripts/make-release.sh                          # the release tarball
cargo build --no-default-features                # quick check on a computer without VTE
python3 -I scripts/make-icon.py <ProxCtrl>/app/src/main/res/ data/icons/com.vknxworks.ProxCtrl.png night
```

For checking screens on a phone: `PROXCTRL_TEST=1` runs a separate test instance
(`com.vknxworks.ProxCtrl.Test`, its own keyring items; use it with temporary `XDG_CONFIG_HOME`,
`XDG_DATA_HOME` and `XDG_CACHE_HOME`), `PROXCTRL_TAB=overview|guests|storage|tasks|node` opens a tab,
`PROXCTRL_PAGE=you|settings|guest/<id>|…` a screen, and `PROXCTRL_TEST_SETUP="address,token id,secret"`
fills in the setup form. In builds with the `testhooks` feature, `PROXCTRL_TEST_FRAMES=<seconds>`
scrolls the open tab's list for 4 s after that many seconds and prints the frame times; `CTRL_BLUR=0`
turns the tab bar's blur off and `CTRL_BLUR_RADIUS=<dp>` changes its radius (44 dp, as on Android).

Translations come from the Android app's strings: `python3 -I scripts/i18n.py table . <ProxCtrl>/app/src/main/res`
(with `data/i18n/manual-*.json` for the Linux-only wording).

License: GPL-3.0-only, like ProxCtrl.

Not possible on Phosh: **Hide in screenshots**, **Hide in recent apps** and keeping the sign-in, PIN
and password screens out of screenshots (apps can't hide themselves from screenshots or the app
switcher there; the two switches are still kept in exported settings files), hiding other apps'
floating windows over confirmations (Phosh has none), the Android battery-optimisation advice and the
ntfy app's battery note (Linux has no per-app battery limits; ProxCtrl keeps running in the
background and starts at login while notifications are on), the notification permission prompt and
notification channels, hiding notification text on the lock screen (that's Phosh's own setting),
confirming "Forgot PIN?" with the phone's screen lock (no such prompt for apps; with a fingerprint
enrolled it asks for that), marking copied console text as sensitive for keyboards, the console's
rotate button (apps can't turn the screen), the Material You wallpaper palette (Phosh offers one
accent colour, so the tones are worked out from it the way ProxCtrl works them out from its own
yellow), the Android Share menu (console text is saved to a file
you pick instead), and the Android Keystore/StrongBox (secrets and keys live in the keyring instead).
On Android the ntfy app receives pushes; here ProxCtrl subscribes to your ntfy server itself.
