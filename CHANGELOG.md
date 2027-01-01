# Changelog

What changed in each release of ProxCtrl for Linux, newest first. Every release on the [Releases page](https://github.com/VoidedKN0X/ProxCtrl-Linux/releases) has the same notes, with the download and its SHA-256.

This file follows the release list in the app's AppStream metadata (`data/com.vknxworks.ProxCtrl.metainfo.xml`), which is what GNOME Software shows.

## v1.0.37 (2027-01-02)

**Fixed**

- With the phone on its side and the keyboard open there is only a low strip left for the app. The field you type in now stays in sight there in more cases, also with very large text
- When an ntfy server sends the app on to another server, that one is no longer told the address the app came from
- A newer library for the connection with the phone's keyring, where the app keeps its keys

Tested on a PC with the phone's system and a made-up server: user, password, SSH key and DNS of a container changed; 400 starts with and without a PIN. On a Fairphone 6: the update from 1.0.36 with a PIN, the sign-in kept, a wrong and the right PIN, five starts while locked. Not tried: a real Proxmox server.

## v1.0.36 (2027-01-01)

**Fixed:** **Cores and memory of a guest.** A container without a number of cores of its own may use all of its node's cores. ProxCtrl showed "1 core" for it, and 1 couldn't be set. Now it says "All of the node's cores", and any number can be set.

- A VM's memory can't go below its ballooning minimum, because Proxmox refuses that. The window now says how much is needed, instead of an error afterwards.
- Long messages are no longer cut off at the top and bottom in a narrow window or with very large text.

Tested on a PC in the phone's system against a stand-in written from Proxmox's published source, not against a real Proxmox server.

## v1.0.35 (2027-01-01)

**Only one connection for push notifications.** When you turn push off or enter another ntfy address, the connection to the old address is closed at once. Before, it could stay open until ProxCtrl was ended.

**Settings saved for the first time are always kept.** Rarely, a file that was read at the very moment it was first saved counted as unreadable until the next start. That was found in a test, never seen in the app.

Seen on a PC with the phone's system: push turned off and on again, and another address entered, with a made-up ntfy server that logs its connections; 16 pages in German and French on a screen of 360 points, also with larger text; starting with the app lock's file cut short, missing and damaged: ProxCtrl stayed locked; 400 starts, half of them on one processor core and half of them with the app lock on. On a Fairphone 6: the update from the version before with a PIN, a wrong and the right PIN, and five locked starts. Not seen on the phone itself: push.

## v1.0.34 (2026-12-31)

**Screen readers no longer end the app.** When a page with a link in it (a note of a guest, for example) was closed while a screen reader was on, ProxCtrl could end by itself a moment later: GTK entered such a link twice, and the second entry pointed nowhere once the page was gone. It is entered once now. Nothing changes when no screen reader is used.

Seen on a PC with the phone's system and a made-up Proxmox server, with a test program that reads the pages the way a screen reader does: 1.0.33 ended at the fourth page, this version went through 34 pages. There too: every page in German and French on a screen of 360 points, and the pages at rest. On a Fairphone 6: the update from 1.0.33 with a PIN, a wrong and the right PIN, five starts. Not tried: a real screen reader on the phone, a real server, and a reader whose very first question to the app is what's under the finger, on a link; that may still go wrong.

## v1.0.33 (2026-12-31)

**Fixed: Settings after a restore.** After restoring a backup, the page went on showing the old choices until it was opened again; now it shows the restored ones at once.

**Fixed: a rare crash.** ProxCtrl could, rarely, close by itself while a window to save a file closed.

Checked on a PC with the phone's system and a made-up Proxmox server: a backup saved, cancelled and replaced, and restored, with the page the same as after a restart; every page in German and French on a screen of 360 points; the pages at rest. On a Fairphone 6: updated from the last version with a PIN, a wrong and the right PIN, five starts. Not tried: a file window on the phone itself.

## v1.0.32 (2026-12-31)

**Fixed: the question for the two-factor code in German.** The panel was wider than the screen: the close button and half of the confirm button were out of sight. "Stattdessen einen Wiederherstellungsschlüssel verwenden" now goes on to a second line. The panel also scrolls when the screen is too low for it.

**Easier to compare:** when you add a server with its own certificate, the fingerprint is shown in groups of four.

Checked on a PC with the phone's system and made-up data: the question for the code upright and on its side, in English and German, at normal and twice the text size, on screens of 405 and 360 points. On a Fairphone 6: updated from the last version with an app PIN, a wrong and the right PIN, five starts. Not tried: turning the phone itself, a real finger on the screen.

## v1.0.31 (2026-12-30)

**"Forgot PIN?"** now asks this phone's keyring first. When the keyring had been locked while the PIN page was up and its question was closed or not answered, the servers with their sign-ins and ProxCtrl's settings were deleted, and only then it turned out that the lock couldn't go. Now nothing is deleted until the keyring is open. (Found in tests on a PC with the phone's system.)

Tested on a PC with the phone's system and made-up data: "Forgot PIN?" refused at the phone's question, and with the keyring locked after the PIN page came: its question closed, not answered for two minutes, answered after 25 seconds, and a PIN typed meanwhile, with the app's files compared before and after; the PIN page; the pages in a window 360 px wide, in normal and larger text, in German and French; the first pages left alone for 30 seconds. On a Fairphone 6: the update from 1.0.30 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: the phone's own password prompt and fingerprint reader.

## v1.0.30 (2026-12-30)

**The PIN page** says "Waiting for the keyring" when the phone's keyring takes its time, instead of standing there without a word.

**Very large text:** the hints in empty fields get smaller letters instead of being cut off, and long German words break where they should. The page with a node's updates no longer is wider than the window ("Refresh" and "Shell" stand below each other).

**New VM, last step:** the values stand whole in the overview; "130" or "Linux" was split over two lines. Notes of a network card are shown to their end.

**Screen readers:** the search fields, the command field of the guest agent and the fields of cloud-init are read out with their name.

**German dates** are written with their dot ("29. Dez."), and in French a question mark or colon no longer stands alone on a line.

Tested on a PC with the phone's system and a made-up Proxmox server: every page and small window, light and dark, in normal and in very large text, in English, German and French, upright and on its side; the keyring shut, refused, asked again, and opened later, with and without a PIN, and with the newer keyring service oo7, new and moved over; the PIN page with a keyboard and by touch, "Forgot PIN?" refused and agreed to; 400 starts, half of them locked. On a Fairphone 6, also with the made-up server: the update from 1.0.29 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: a real Proxmox server, the phone's own password prompt and fingerprint reader.

## v1.0.29 (2026-12-30)

**Turning the app lock off** could lose a server's sign-in when it was renewed at that very moment (sign-in with a password; seen on a PC with the phone's system): it was saved with the lock's key, which was deleted right after, and you had to sign in again. Not any more.

**The phone's keyring still shut** (for example after a start unlocked by finger): the settings page no longer makes the window stand still while the keyring is silent, and a silent keyring can no longer hold up the rest of the app.

Turning "Background checks while locked" on and off quickly always ends the way the switch says.

**Very large text:** the names of the fields in the dialogs stand above them and can be read whole, titles wrap instead of being cut off, a name that has to be typed as confirmation is shown whole, and the name of the page in the tab bar fits.

Tested on a PC with the phone's system and a made-up Proxmox server: every page and small window, light and dark, in normal and in very large text, in English, German and French, upright and on its side, with looking rights only and with all rights (creating a VM and a container, clone, migrate, backups, restore, jobs); a sign-in renewed while the app lock was being turned off, and with the lock staying on; the keyring shut, refused, and opened after 25 seconds, with and without a PIN; the PIN page with a keyboard and by touch, "Forgot PIN?" refused and agreed to; 400 starts, half of them locked. On a Fairphone 6, also with the made-up server: the update from 1.0.28 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: a real Proxmox server, the phone's own password prompt and fingerprint reader.

## v1.0.28 (2026-12-30)

**Texts that were cut can be read to their end:** names of templates, disks and storage, what is wrong with a storage pool and what to do about it, services, updates, tasks and the small headings. In very large text a guest's state stands under its name, which goes on in the next line.

**The lock page on its side.** It starts at its top and goes back there after a wrong PIN, so "Wrong PIN" is in sight. The same for "Confirm the change".

**German:** a few texts whose words broke in the middle in very large text are worded differently.

Tested on a PC with the phone's system and a made-up server: 39 pages in German and French in very large text and with long names; a list of 200 tasks; "Confirm the change" with a wrong and the right PIN, upright and on its side; the PIN page with a keyboard and by touch, "Forgot PIN?" refused and agreed to; 400 starts, half of them locked. On a Fairphone 6, with the same made-up server: the update from 1.0.27 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: a real Proxmox server, the phone's own password prompt and fingerprint reader.

## v1.0.27 (2026-12-30)

**Fixed: used and total memory can be read in very large text.** The numbers of processor, memory and disk stand under their name there, on a node and on a guest, and long names go on in the next line. While your server doesn't answer, the overview no longer says that a node is online.

**The app lock.** With a keyboard, Enter gives your PIN also when a digit button has the focus; before, it typed that digit. After "Forgot PIN?" and Cancel you can type at once. And "Forgot PIN?" erases nothing any more if you opened the app with your finger while your phone was still asking for its password.

Tested on a PC with the phone's system and a made-up server: the pages with long names in normal and very large text, the pages in German and French in very large text, the PIN page with a keyboard, the PIN page and its questions in German and French in very large text upright and on its side, "Forgot PIN?" refused, agreed to, and agreed to after the app was opened by a made-up fingerprint. On a Fairphone 6: the update from 1.0.26 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: a real Proxmox server, the phone's own password prompt and fingerprint reader.

## v1.0.26 (2026-12-29)

With a finger, a page now also scrolls when you start on a guest's notes, and scrolling from a link in them no longer opens it. A drag to the right on a chart or on a VM's screen stays there instead of taking you back to the previous page; from the left edge you still go back, and the VM no longer gets a click from that. Tested with a real touch on a PC with the phone's system and a stand-in for the server. On a Fairphone 6 the notes, the charts, the update from 1.0.25 with PIN unlock, a new PIN and a restart were checked, with a mouse pointer instead of a finger. A real Proxmox server was not tried.

## v1.0.25 (2026-12-29)

With large text or the phone on its side, a guest's menu could end below the screen; it scrolls now, so "Delete" can be reached. Long choices in a dialog wrap instead of being cut off. Notes and SSH keys scroll along while you type, notices scroll with the page, and the field you type in comes back into sight when you turn the phone or the window gets low. Tested on a PC with the phone's system and a stand-in for the server, at normal and double text size; a guest's menu, a long note, and the update from 1.0.24 with PIN unlock, a new PIN and a restart were also checked on a Fairphone 6.

## v1.0.24 (2026-12-28)

The keys that protect your saved servers and the app PIN are now read back from the keyring before they are used, and are never written over one that is already there. "Forgot PIN?" checks that everything it should delete from the keyring is gone. A rare case in which the app wouldn't have opened is gone; it was found by reading the code and never seen in ProxCtrl. Tested on a PC with the phone's system and a stand-in server; on a Fairphone 6 the update from 1.0.23 with an app PIN was tried, with a change of the PIN and a restart after it. A real Proxmox server was not tried.

## v1.0.23 (2026-12-28)

The question before a guest is deleted was wider than the screen, with its red button almost out of sight, also at normal text size: it fits now and shows its options in full. The question before several guests are stopped fits at large text too, and long button texts in questions take two lines there instead of being cut off. Tried on a PC with the phone's system and a stand-in server, in English, Dutch, German and French; on a Fairphone 6 with the same stand-in: deleting a guest, the stop question at large text in German, and the update from 1.0.22 with an app PIN. A real Proxmox server was not tried.

## v1.0.22 (2026-12-27)

The Node page no longer jumps up by itself. It did so every few seconds when you had scrolled down, because the page is made anew with the latest numbers.
- **Better:** With a keyboard, the row you are on stays chosen while the numbers on the page change, as long as you keep moving.

## v1.0.21 (2026-12-27)

Leaving Settings while ProxCtrl asked for your finger could still turn fingerprint unlock on. The question now ends when you leave the page. (Seen on a Fairphone 6 with a stand-in fingerprint reader; not tried with a real finger.)

- A screen reader says what the account button is, not only its letter.
- With very large text the sign-in page fits the screen in German and the system log page in French; the buttons there wrap.

## v1.0.20 (2026-12-27)

**Fixed:** ProxCtrl no longer sends anything to your server when a saved sign-in can't be opened, for example while the app is locked during a slow refresh; it says why instead. Before, a console or a refresh could go out with an empty sign-in, which your server counts as a failed one. When a saved sign-in is damaged, the app says so and offers to sign in again. When the app lock comes on while your PIN is being checked or while "Turn off app lock" is still at work, the lock now stays on and the PIN is asked again; before, the lock could go off anyway (found by reading the code). "Confirm the change" goes away when the app locks. Unlocking with your fingerprint: the app asks for your finger on every lock while it is in front, stops asking when you leave it, and tries once more when another program has the reader. Before, the reader could stay busy after you left, so that nothing else could use it. A setting you change now counts everywhere in the app at once. A sign-in that your server refused is no longer sent again by itself, also not by the checks in the background; "Retry" or opening the app sends it once more. One notification says so, also when "Server unreachable" is off. When the app locks while you are changing your PIN and a finger opens it again, the current PIN is asked first once more; before, a new PIN could be set without it. The delete key of the PIN page has a name for screen readers. Short messages at the bottom are no longer broken inside a word, and long ones stay inside their frame. Dates are in your phone's language. A damaged saved sign-in stays as it is until you sign in again; before, unlocking the app could replace it with an empty one (found by reading the code). An open menu (the three dots) of a guest, node or service no longer closes by itself when the page refreshes, and a button that you press while the page refreshes still works. With very large text, pages are no longer wider than the screen: long words, buttons and rows go on a second line. Checked with a stand-in server on a Fairphone 6 and on a PC with the phone's system; the fingerprint only with a stand-in reader, not with a real finger. A real Proxmox server hasn't been tried.

## v1.0.19 (2026-12-26)

**Fixed:** Another app could bring up the page that sets a new PIN while the app lock was on; it can't any more (found by reading the code). Of the pages asked for while ProxCtrl is locked, only the last one opens after unlocking. If the phone's keyring only answers while ProxCtrl is starting, or the app was locked at that moment, the saved login is read again instead of being used empty; found by reading the code, not tried. When a change went out and the server gave no answer, ProxCtrl no longer calls it failed: it says that it isn't known whether it was done and where to look first. For what goes through the guest agent that is the guest itself, because Proxmox makes no task for it; a command that was started can be checked again. After a freeze or thaw that got no answer, the rows of that page can be used again right away; before, they stayed greyed out. In English, the help below "Run a command" was missing its first half; it is whole again. When something can't be saved, for example because the phone's storage is full, ProxCtrl says so. Turning on "Unlock with fingerprint" asks for your PIN first. The PIN pages in Settings have a back button, and leaving one while the PIN is being checked no longer turns anything on or off afterwards. Checked with a stand-in server and a stand-in fingerprint reader on the phone; a real Proxmox, a real finger, and a thaw, "Shut down through the agent" or an upload without an answer haven't been tried.

## v1.0.18 (2026-12-26)

**Fixed:** Users and access shows its list again instead of an error, and you can turn "Can sign in" on and off there. A damaged settings or server file is kept aside and reported; read-only mode stays on then, and so does Confirm changes when the app lock is on. Nothing is saved unencrypted while the phone's keyring doesn't answer. A change that couldn't be saved now says so. The PIN keys stay in place when the text above them changes. **New:** short vibrations in the same places as on Android; they follow the phone's feedback setting. Checked on a Fairphone 6 with a test server. Not tried: "Wake node", the clipboard, the fingerprint and a real Proxmox; the vibrations were seen as requests to the phone, not felt.

## v1.0.17 (2026-12-24)

**Fixed:** If your phone's keyring doesn't answer, ProxCtrl now opens its window right away and says what it's waiting for, with a Retry button. Before, no window appeared until it gave up waiting. It goes on by itself once the keyring answers. Source code and Report a bug now open this app's own page.

## v1.0.16 (2026-12-24)

If your phone's keyring doesn't answer, ProxCtrl says so and no longer counts your PIN as wrong, and turning off the app lock then can't cost you a saved login any more. After wrong PINs, a wait that is over no longer starts again when you open ProxCtrl again.

## v1.0.15 (2026-12-23)

"Forgot PIN?" now erases everything ProxCtrl keeps on this phone (servers, saved overview, settings) and says exactly what goes, as on Android; cut off halfway, it finishes at the next start.

## v1.0.14 (2026-12-23)

New: users, API tokens and permissions. Turn a user on or off, and remove a token you no longer need.

## v1.0.13 (2026-12-23)

The overview uses about two thirds less of the processor while you watch it: only the figures that changed are drawn again. It now opens at the top instead of at its first warning, the memory card keeps its height, and the warning signs stand beside their text.

## v1.0.12 (2026-12-23)

"Forgot PIN?" erases your servers and kept data before the lock comes off, and finishes at the next start if it was interrupted. At large text in German and French the tabs no longer run off the screen, and the power buttons show their whole names. Taps during a refresh are no longer lost, and the texts say correctly where the keys are kept on Linux.

## v1.0.11 (2026-12-22)

**New:** a node's system log with a filter, problems only and following along; the datacenter's and the nodes' own firewall (on or off, rules, security groups, IP sets, aliases); resource pools as a filter on Guests. The page of a running task needs a third of the processor time it did, and its log stays where you scrolled to.

## v1.0.10 (2026-12-22)

Tapping the tab you are on scrolls back to the top. Messages now sit above the tab bar and the Create button and show their whole text.

## v1.0.9 (2026-12-16)

App lock hardening: the lock survives a deleted lock file, "Forgot PIN?" asks for the phone password, and the app locks when the screen locks. Plain HTTP is only accepted for new servers on your own network.

## v1.0.8 (2026-12-16)

Final review on a real phone: layout and text fixes (labels no longer cut off, in all four languages), lower idle CPU use where found, and screenshots for GNOME Software. Details in the commits.

## v1.0.7 (2026-12-15)

The floating tab bar sits lower: 12 px above the bottom edge instead of higher up, with lists, mini player, buttons and toasts moved along.

## v1.0.6 (2026-12-15)

Full review: memory leaks fixed, lower idle battery use, smoother scrolling with the Android blur, text grows with the system text size, no keyboard popping up on page open, a "Run in the background" switch where the app can run in the background, translations and dates in your language, and many smaller look and stability fixes.

## v1.0.5 (2026-12-14)

Can hand its notifications to NtfyCtrl, the shared ntfy service: one small background process for all Ctrl apps instead of each app staying resident. Notifications look exactly the same. Without NtfyCtrl the app works on its own as before.

## v1.0.4 (2026-12-14)

Screens line up with the Android app: content and top bars 20 px from both edges, no doubled top bar padding.

## v1.0.3 (2026-12-14)

The Ctrl Tonal look of the Android app: colours from one tone (colour from the system accent by default), floating tab bar, new hero, cards, switches and top bars, new app icon, system fonts. CPU ring on the Overview.

## v1.0.2 (2026-12-13)

The app could make two encryption keys at once and lose data sealed with the first; background checks could hang the first time they needed the keyring.

## v1.0.1 (2026-12-13)

Background checks could hang the first time they needed the keyring.

## v1.0.0 (2026-12-13)

First release.
