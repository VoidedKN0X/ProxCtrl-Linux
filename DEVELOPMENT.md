# ProxCtrl for Linux phones: development

Building, testing and the test hooks. What the app does and how to install it: [README.md](README.md).

## Build

```sh
scripts/make-sysroot.sh                          # once: the phone's libraries (Alpine aarch64)
scripts/build-phone.sh --release                 # cross-build for the phone
PHONE=user@172.16.42.1 scripts/install-phone.sh  # build and install into the phone's ~/.local
scripts/make-release.sh                          # the release tarball
cargo build --no-default-features                # quick check on a computer without VTE
python3 -I scripts/make-icon.py <ProxCtrl>/app/src/main/res/ data/icons/com.vknxworks.ProxCtrl.png night
```

Translations come from the Android app's strings: `python3 -I scripts/i18n.py table . <ProxCtrl>/app/src/main/res`
(with `data/i18n/manual-*.json` for the Linux-only wording).

## Test hooks

Test and debug hooks exist only in builds with the `testhooks` cargo feature, which is off by default
and never used by `scripts/build-phone.sh --release` or `scripts/make-release.sh`:
`scripts/build-phone.sh --profile phonetest --features testhooks`, `cargo test --features testhooks`.
Release binaries contain none of them.

For checking screens on a phone: `PROXCTRL_TEST=1` runs a separate test instance
(`com.vknxworks.ProxCtrl.Test`, its own keyring items; use it with temporary `XDG_CONFIG_HOME`,
`XDG_DATA_HOME` and `XDG_CACHE_HOME`), `PROXCTRL_TAB=overview|guests|storage|tasks|node` opens a tab,
`PROXCTRL_PAGE=you|settings|guest/<id>|…` a screen, and `PROXCTRL_TEST_SETUP="address,token id,secret"`
fills in the setup form. `PROXCTRL_TEST_FRAMES=<seconds>`
scrolls the open tab's list for 4 s after that many seconds and prints the frame times; `CTRL_BLUR=0`
turns the tab bar's blur off and `CTRL_BLUR_RADIUS=<dp>` changes its radius (44 dp, as on Android).
