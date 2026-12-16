# Security policy

Thank you for helping keep ProxCtrl for Linux and its users safe.

## Reporting a problem

**Please don't report security problems in a public issue.** Report them privately instead:

1. Go to the [Security tab](https://github.com/VoidedKN0X/ProxCtrl-Linux/security) of this repo.
2. Click **Report a vulnerability** and describe what you found, how to reproduce it, and which version of ProxCtrl you used.

Only the maintainer can see the report. I'll reply as soon as I can, work on a fix, and credit you in the release notes if you'd like.

## Supported versions

Only the latest release gets security fixes. Please update before reporting, and check the [releases](https://github.com/VoidedKN0X/ProxCtrl-Linux/releases) to see whether it's already fixed.

## What counts

ProxCtrl has no server of its own and no analytics. These count:

- Any way for ProxCtrl to send your data, sign-ins or keys anywhere other than the servers and services you set up or that the app is for
- A password, token or key ending up in a log, a settings backup, the clipboard or a file outside the keyring and the app's encrypted files
- A server's answer, a file or a link that makes ProxCtrl contact another host, run code, write outside its own folders or crash in a way that could be abused
- Ways around the app lock, or weaknesses in how the PIN protects what it protects
- Another program's data or settings being changed by ProxCtrl when you didn't ask for it

One limit of every Linux phone app is known and not a finding: programs that run as you can read your keyring and your files. ProxCtrl protects against copied files, a lost phone and other people holding the phone, not against malware running in your own session.

## How releases are protected

Every release is built from this repo by GitHub Actions, with a locked dependency list (`Cargo.lock`), and comes with a SHA-256 file and a signed build record (GitHub artifact attestation). The [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk) only packages a release whose build record names this repo and the shared release workflow, and signs its package index with its own key.
