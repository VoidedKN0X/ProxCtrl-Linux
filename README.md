# ProxCtrl for Linux phones

[![Tests](https://github.com/VoidedKN0X/ProxCtrl-Linux/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/VoidedKN0X/ProxCtrl-Linux/actions/workflows/ci.yml) [![Latest release](https://img.shields.io/github/v/release/VoidedKN0X/ProxCtrl-Linux?label=release)](https://github.com/VoidedKN0X/ProxCtrl-Linux/releases/latest) [![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue)](LICENSE)

A native GTK4/libadwaita version of [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl), the app that
manages your [Proxmox VE](https://www.proxmox.com/en/proxmox-virtual-environment) 8 or 9 server,
for Linux phones (postmarketOS/Alpine, Phosh). Written in Rust against the Proxmox VE API, with the
Ctrl Tonal look of the Android app. No Android runtime, no emulation, no web view: the consoles
are native too (a VTE terminal for containers and the node shell, and a built-in VNC client for VM
screens).

## Screenshots

<p><img src="data/screenshots/1-overview.png" width="200" alt="Your Proxmox node at a glance"> <img src="data/screenshots/2-guests.png" width="200" alt="Virtual machines and containers"> <img src="data/screenshots/3-storage.png" width="200" alt="Storage"></p>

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
- **Datacenter and node firewall** on the Node tab: on or off (always asked first), rules, security
  groups, IP sets and aliases. Seeing them needs `Sys.Audit`, changing them `Sys.Modify`.
- **System log** of a node: the newest lines, follow along, filter by words, problems only (needs
  `Sys.Syslog`).
- **Resource pools** as a filter on Guests.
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
- **Users and access** on the Node tab: the server's users, their API tokens and permissions; turn a user
  off or on, or remove an API token (always asked first; never the user or token ProxCtrl signs in with).
- **Clusters** (shown when there is more than one node): members and quorum, high availability,
  storage replication and Ceph.
- **Notifications**: ProxCtrl's own background checks every 15, 30 or 60 minutes (guest disk almost
  full, node memory or CPU high for a chosen period, guest stopped unexpectedly, task failed, backup
  failed, storage almost full, ZFS pool degraded, disk SMART failure, server unreachable, updates
  available), one notification per problem that goes away when the problem does, and **push from
  Proxmox** through your own ntfy server (see below). With [NtfyCtrl](https://github.com/VoidedKN0X/NtfyCtrl-Linux) installed and switched on, ProxCtrl doesn't keep running for this: NtfyCtrl's small service wakes it for each push or check.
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
  your logins are also encrypted with the PIN while ProxCtrl is locked), and "Forgot PIN?", which asks for the phone's own
  password and erases everything ProxCtrl keeps here, the lock last.
- **Short vibrations** when you switch tabs, flip a switch or type your PIN; a firmer one when you hold
  a guest in the list or a VM's screen, and after a wrong PIN. They follow the phone's own feedback
  setting (feedbackd): on silent nothing vibrates. The app has no switch of its own for them.
- **Ctrl Tonal look**: every screen in deep tones of one colour (soft light ones in light mode),
  worked out from ProxCtrl's yellow or, with **Colour from wallpaper** (on by default), from the
  phone's accent colour; solid rounded cards, the CPU load as a glowing ring, a floating pill tab
  bar that blurs what scrolls under it, **Reduce transparency**, and the system
  fonts only. System, Light, Dark and Pure black themes, a tablet layout, and English, Dutch, French
  and German following the phone's language. And a hidden easter egg.

## Install on your phone (postmarketOS / Alpine, aarch64)

**With apk (recommended).** Add the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk) to the phone once (three commands, in its README), then:

```sh
sudo apk add proxctrl
```

It installs in `/usr` with everything it needs, and updates with the rest of the system (`sudo apk upgrade`, or GNOME Software's updates).

**Or by hand, from a release:**

Download `ProxCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the
[latest release](https://github.com/VoidedKN0X/ProxCtrl-Linux/releases/latest), then on the phone:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring vte3-gtk4
tar xzf ProxCtrl-Linux-*-aarch64-alpine.tar.gz && cd ProxCtrl-Linux-*-aarch64-alpine
sh install.sh
```

Open ProxCtrl and enter your node's address, like `192.168.0.10` (without `https://` and a port,
ProxCtrl uses HTTPS on port 8006; for a reverse proxy enter the full address, like
`https://pve.example.com`). Sign in with an **API token** (recommended, see below) or with a
**password** (two-factor codes and recovery keys work too). If your node uses the self-signed
certificate Proxmox created on install, compare the fingerprint ProxCtrl shows with the one under
Datacenter › your node › System › Certificates (or `pvenode cert info`), then tap **Trust**.

## Built by GitHub

**Built by GitHub, not on a personal computer.** Releases are built by [GitHub Actions](.github/workflows/ci.yml)
from the code in this repository, natively on aarch64 in Alpine edge, after the tests pass; the job that
builds has no secrets and the job that publishes runs none of the app's code.

**Check a download.** Compare `sha256sum ProxCtrl-Linux-<version>-aarch64-alpine.tar.gz` with the SHA-256 in
the release notes, and check where it was built with the [GitHub CLI](https://cli.github.com/):
`gh attestation verify ProxCtrl-Linux-<version>-aarch64-alpine.tar.gz -R VoidedKN0X/ProxCtrl-Linux --signer-workflow VoidedKN0X/ctrl-apk/.github/workflows/app-release.yml`
(the release workflow is shared by all Ctrl apps and lives in the Ctrl apk repository).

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

## Privacy

ProxCtrl only talks to the Proxmox servers you add (and, if you turn on push, your own ntfy server). No
analytics, no crash reports, no third parties. Token secrets and passwords are kept encrypted, with a key in the phone's keyring; the
app lock can seal them with your PIN. **Run in the background** (Settings › Notifications) decides
whether ProxCtrl keeps running after you close it: off, nothing of ProxCtrl runs or starts at login.

## Security

Found a security problem? Please don't open a public issue: [report it privately](https://github.com/VoidedKN0X/ProxCtrl-Linux/security/advisories/new). [SECURITY.md](SECURITY.md) says what counts, which versions get fixes and how releases are built and protected.

## Not possible on Phosh

**Hide in screenshots**, **Hide in recent apps** and keeping the sign-in, PIN
and password screens out of screenshots (apps can't hide themselves from screenshots or the app
switcher there; the two switches are still kept in exported settings files), hiding other apps'
floating windows over confirmations (Phosh has none), the Android battery-optimisation advice and the
ntfy app's battery note (Linux has no per-app battery limits; ProxCtrl keeps running in the
background and starts at login while notifications are on), the notification permission prompt and
notification channels, hiding notification text on the lock screen (that's Phosh's own setting),
marking copied console text as sensitive for keyboards, the console's
rotate button (apps can't turn the screen), the Material You wallpaper palette (Phosh offers one
accent colour, so the tones are worked out from it the way ProxCtrl works them out from its own
yellow), the Android Share menu (console text is saved to a file
you pick instead), and the Android Keystore (secrets and keys live in the keyring instead).
On Android the ntfy app receives pushes; here ProxCtrl subscribes to your ntfy server itself.

## Development

Building from source and testing: [DEVELOPMENT.md](DEVELOPMENT.md).

## Support the project

ProxCtrl is free and open source. If it's useful to you, you can support development on [GitHub Sponsors](https://github.com/sponsors/VoidedKN0X). Bugs and ideas are welcome in the [issue tracker](https://github.com/VoidedKN0X/ProxCtrl-Linux/issues). Starring the repo helps too.

## The Ctrl series

Native apps for self-hosted services and everyday tools, all with the same design. Most of them exist for Android and for Linux phones (postmarketOS / Phosh). The Android apps install from their Releases page or the [CtrlF-Droid](https://github.com/VoidedKN0X/CtrlF-Droid) F-Droid repo, the Linux apps with apk from the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk).

| App | What it's for | Android | Linux |
| --- | --- | --- | --- |
| AdCtrl | Control your AdGuard Home DNS server | [AdCtrl](https://github.com/VoidedKN0X/AdCtrl) | [AdCtrl-Linux](https://github.com/VoidedKN0X/AdCtrl-Linux) |
| ArrCtrl | Radarr, Sonarr, Prowlarr, Bazarr, qBittorrent, autobrr and Cleanuparr in one app | [ArrCtrl](https://github.com/VoidedKN0X/ArrCtrl) | [ArrCtrl-Linux](https://github.com/VoidedKN0X/ArrCtrl-Linux) |
| AskCtrl | Chat with Claude, OpenAI and your own AI servers, with your own keys | [AskCtrl](https://github.com/VoidedKN0X/AskCtrl) | [AskCtrl-Linux](https://github.com/VoidedKN0X/AskCtrl-Linux) |
| AuthCtrl | Offline two-factor authenticator with an encrypted vault | [AuthCtrl](https://github.com/VoidedKN0X/AuthCtrl) | [AuthCtrl-Linux](https://github.com/VoidedKN0X/AuthCtrl-Linux) |
| BeamCtrl | TV remote for phones with an IR blaster | [BeamCtrl](https://github.com/VoidedKN0X/BeamCtrl) | – |
| BinCtrl | Waste collection calendar for Belgium, with reminders | [BinCtrl](https://github.com/VoidedKN0X/BinCtrl) | [BinCtrl-Linux](https://github.com/VoidedKN0X/BinCtrl-Linux) |
| CallCtrl | Phone app: dialer, call history and in-call screen | [CallCtrl](https://github.com/VoidedKN0X/CallCtrl) | – |
| CameraCtrl | Private camera with RAW (DNG) on every lens | [CameraCtrl](https://github.com/VoidedKN0X/CameraCtrl) | [CameraCtrl-Linux](https://github.com/VoidedKN0X/CameraCtrl-Linux) |
| ChatCtrl | Matrix chat client for matrix.org and self-hosted Synapse | [ChatCtrl](https://github.com/VoidedKN0X/ChatCtrl) | [ChatCtrl-Linux](https://github.com/VoidedKN0X/ChatCtrl-Linux) |
| ClockCtrl | Alarms, timers, stopwatch and world clock | [ClockCtrl](https://github.com/VoidedKN0X/ClockCtrl) | [ClockCtrl-Linux](https://github.com/VoidedKN0X/ClockCtrl-Linux) |
| ContactCtrl | Contacts: browse, edit, import and export | [ContactCtrl](https://github.com/VoidedKN0X/ContactCtrl) | – |
| CordCtrl | Unofficial, native Discord client | [CordCtrl](https://github.com/VoidedKN0X/CordCtrl) | [CordCtrl-Linux](https://github.com/VoidedKN0X/CordCtrl-Linux) |
| CraftyCtrl | Manage Minecraft servers on Crafty Controller | [CraftyCtrl](https://github.com/VoidedKN0X/CraftyCtrl) | [CraftyCtrl-Linux](https://github.com/VoidedKN0X/CraftyCtrl-Linux) |
| DateCtrl | Calendar for the calendars on your phone and your accounts | [DateCtrl](https://github.com/VoidedKN0X/DateCtrl) | [DateCtrl-Linux](https://github.com/VoidedKN0X/DateCtrl-Linux) |
| DiagCtrl | Offline phone tests and reports | [DiagCtrl](https://github.com/VoidedKN0X/DiagCtrl) | – |
| DocCtrl | Private, offline viewer for PDFs, e-books and comics | [DocCtrl](https://github.com/VoidedKN0X/DocCtrl) | [DocCtrl-Linux](https://github.com/VoidedKN0X/DocCtrl-Linux) |
| FilesCtrl | File manager with NFS, SMB, SFTP, FTP and WebDAV | [FilesCtrl](https://github.com/VoidedKN0X/FilesCtrl) | [FilesCtrl-Linux](https://github.com/VoidedKN0X/FilesCtrl-Linux) |
| FluxCtrl | Native Fluxer chat client with voice and video calls | [FluxCtrl](https://github.com/VoidedKN0X/FluxCtrl) | [FluxCtrl-Linux](https://github.com/VoidedKN0X/FluxCtrl-Linux) |
| FrigateCtrl | Watch and review your Frigate NVR cameras | [FrigateCtrl](https://github.com/VoidedKN0X/FrigateCtrl) | [FrigateCtrl-Linux](https://github.com/VoidedKN0X/FrigateCtrl-Linux) |
| GalleryCtrl | Private, offline gallery with an encrypted vault | [GalleryCtrl](https://github.com/VoidedKN0X/GalleryCtrl) | [GalleryCtrl-Linux](https://github.com/VoidedKN0X/GalleryCtrl-Linux) |
| HomeCtrl | Native app for your Home Assistant | [HomeCtrl](https://github.com/VoidedKN0X/HomeCtrl) | [HomeCtrl-Linux](https://github.com/VoidedKN0X/HomeCtrl-Linux) |
| ImmichCtrl | Photos and backup for your Immich server | [ImmichCtrl](https://github.com/VoidedKN0X/ImmichCtrl) | [ImmichCtrl-Linux](https://github.com/VoidedKN0X/ImmichCtrl-Linux) |
| JellyCtrl | Movies, shows, music and Live TV from Jellyfin | [JellyCtrl](https://github.com/VoidedKN0X/JellyCtrl) | [JellyCtrl-Linux](https://github.com/VoidedKN0X/JellyCtrl-Linux) |
| LijnCtrl | Live De Lijn bus and tram departures | [LijnCtrl](https://github.com/VoidedKN0X/LijnCtrl) | [LijnCtrl-Linux](https://github.com/VoidedKN0X/LijnCtrl-Linux) |
| LinkCtrl | Connect your phone and computer (KDE Connect) | [LinkCtrl](https://github.com/VoidedKN0X/LinkCtrl) | [LinkCtrl-Linux](https://github.com/VoidedKN0X/LinkCtrl-Linux) |
| LumenCtrl | Private, offline photo and video editor | [LumenCtrl](https://github.com/VoidedKN0X/LumenCtrl) | [LumenCtrl-Linux](https://github.com/VoidedKN0X/LumenCtrl-Linux) |
| MailCtrl | Email for Gmail and Proton Mail | [MailCtrl](https://github.com/VoidedKN0X/MailCtrl) | [MailCtrl-Linux](https://github.com/VoidedKN0X/MailCtrl-Linux) |
| MapsCtrl | Private, offline maps and navigation | [MapsCtrl](https://github.com/VoidedKN0X/MapsCtrl) | [MapsCtrl-Linux](https://github.com/VoidedKN0X/MapsCtrl-Linux) |
| MemoCtrl | Notes on your Memos server | [MemoCtrl](https://github.com/VoidedKN0X/MemoCtrl) | [MemoCtrl-Linux](https://github.com/VoidedKN0X/MemoCtrl-Linux) |
| NaviCtrl | Music player for Navidrome servers | [NaviCtrl](https://github.com/VoidedKN0X/NaviCtrl) | [NaviCtrl-Linux](https://github.com/VoidedKN0X/NaviCtrl-Linux) |
| NtfyCtrl | Shared ntfy push service for the Ctrl apps, with topics and history | – | [NtfyCtrl-Linux](https://github.com/VoidedKN0X/NtfyCtrl-Linux) |
| PaperCtrl | Scan and browse documents on Paperless-ngx | [PaperCtrl](https://github.com/VoidedKN0X/PaperCtrl) | [PaperCtrl-Linux](https://github.com/VoidedKN0X/PaperCtrl-Linux) |
| PrintCtrl | Bambu Lab printers through Bambuddy, and Spoolman spools | [PrintCtrl](https://github.com/VoidedKN0X/PrintCtrl) | [PrintCtrl-Linux](https://github.com/VoidedKN0X/PrintCtrl-Linux) |
| **ProxCtrl** (this app) | Manage your Proxmox VE server | [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl) | [ProxCtrl-Linux](https://github.com/VoidedKN0X/ProxCtrl-Linux) |
| RecorderCtrl | Private, offline voice recorder | [RecorderCtrl](https://github.com/VoidedKN0X/RecorderCtrl) | [RecorderCtrl-Linux](https://github.com/VoidedKN0X/RecorderCtrl-Linux) |
| ReelCtrl | Video and music player for the files on your phone and network streams | [ReelCtrl](https://github.com/VoidedKN0X/ReelCtrl) | [ReelCtrl-Linux](https://github.com/VoidedKN0X/ReelCtrl-Linux) |
| RideCtrl | Offline maintenance, fuel and mod log for your vehicles | [RideCtrl](https://github.com/VoidedKN0X/RideCtrl) | [RideCtrl-Linux](https://github.com/VoidedKN0X/RideCtrl-Linux) |
| SeerrCtrl | Request movies and shows on Seerr / Jellyseerr | [SeerrCtrl](https://github.com/VoidedKN0X/SeerrCtrl) | [SeerrCtrl-Linux](https://github.com/VoidedKN0X/SeerrCtrl-Linux) |
| SendCtrl | Send files and text to nearby devices with LocalSend | [SendCtrl](https://github.com/VoidedKN0X/SendCtrl) | [SendCtrl-Linux](https://github.com/VoidedKN0X/SendCtrl-Linux) |
| ShutterCtrl | Remote control and photo transfer for Canon cameras | [ShutterCtrl](https://github.com/VoidedKN0X/ShutterCtrl) | – |
| SkyCtrl | Weather, air quality, pollen and warnings for your places | [SkyCtrl](https://github.com/VoidedKN0X/SkyCtrl) | [SkyCtrl-Linux](https://github.com/VoidedKN0X/SkyCtrl-Linux) |
| SoundCtrl | JBL headphones and speakers, without the account | [SoundCtrl](https://github.com/VoidedKN0X/SoundCtrl) | – |
| SumCtrl | Offline calculator, unit converter and work tools | [SumCtrl](https://github.com/VoidedKN0X/SumCtrl) | [SumCtrl-Linux](https://github.com/VoidedKN0X/SumCtrl-Linux) |
| SynapseCtrl | Administer your Matrix Synapse server | [SynapseCtrl](https://github.com/VoidedKN0X/SynapseCtrl) | [SynapseCtrl-Linux](https://github.com/VoidedKN0X/SynapseCtrl-Linux) |
| TalkCtrl | Cardo intercom settings, radio and updates | [TalkCtrl](https://github.com/VoidedKN0X/TalkCtrl) | – |
| TapoCtrl | Tapo plugs, bulbs and cameras on your home network | [TapoCtrl](https://github.com/VoidedKN0X/TapoCtrl) | [TapoCtrl-Linux](https://github.com/VoidedKN0X/TapoCtrl-Linux) |
| TextCtrl | Private SMS and MMS messaging | [TextCtrl](https://github.com/VoidedKN0X/TextCtrl) | – |
| TrueCtrl | Monitor and manage your TrueNAS server | [TrueCtrl](https://github.com/VoidedKN0X/TrueCtrl) | [TrueCtrl-Linux](https://github.com/VoidedKN0X/TrueCtrl-Linux) |
| TubeCtrl | YouTube without ads, with SponsorBlock, Return YouTube Dislike and DeArrow | [TubeCtrl](https://github.com/VoidedKN0X/TubeCtrl) | [TubeCtrl-Linux](https://github.com/VoidedKN0X/TubeCtrl-Linux) |
| VaultCtrl | Bitwarden and Vaultwarden password manager | [VaultCtrl](https://github.com/VoidedKN0X/VaultCtrl) | [VaultCtrl-Linux](https://github.com/VoidedKN0X/VaultCtrl-Linux) |
| WakeCtrl | Keep the screen awake, per app or while charging | [WakeCtrl](https://github.com/VoidedKN0X/WakeCtrl) | – |
| WrtCtrl | Manage your OpenWrt router | [WrtCtrl](https://github.com/VoidedKN0X/WrtCtrl) | [WrtCtrl-Linux](https://github.com/VoidedKN0X/WrtCtrl-Linux) |

## License

GPL-3.0-only, like ProxCtrl.
