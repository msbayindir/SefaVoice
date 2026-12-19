SefaVoice (Mac trial version) — README
======================================

SefaVoice is a small program for direct, encrypted voice calls between two
people's computers. This is a TRIAL VERSION for Apple Silicon (M1 and later)
Macs: the main target is Windows; the Mac version is only for trying out.
Problems may occur.

The macOS steps in this file (especially section 2) have NOT YET BEEN TRIED on
your macOS version (UNVERIFIED). If a step looks different, note down what you
see on the screen.

Required macOS version: macOS 14.2 or later is required. The program does not
open on an older macOS. To see your version: Apple menu → About This Mac.


1. What is in the archive?
--------------------------
  SefaVoice.app   The program itself.
                  (License texts: SefaVoice.app/Contents/Resources/licenses)
  SHA256SUMS      "Fingerprints" of the files (section 6 below).
  BENİOKU.txt     This file in Turkish.
  README.txt      This file in English.

Settings and log files are written to this folder:
  ~/Library/Application Support/SefaVoice
Your identity and your paired sibling's information are kept in your Mac's
Keychain (under the name "SefaVoice"). No invite code, key or IP address is
written to the log files.


2. First start: "SefaVoice Not Opened" / "Apple could not verify" warning
-------------------------------------------------------------------------
SefaVoice is not signed or notarized by Apple (that costs money). Because of
this, macOS blocks the program at the first start. If you got the program from
the person who sent it to you and you checked its fingerprint (section 6):

macOS 15 (Sequoia) and later:
  1. Double-click SefaVoice.app. When the warning appears, choose "Done" (or
     "OK").
  2. Open Apple menu → System Settings → Privacy & Security.
  3. Scroll down; click the "Open Anyway" button next to the "SefaVoice was
     blocked…" line.
  4. In the window that appears, choose "Open Anyway" again; your Mac may ask
     for your password.
Note: since macOS 15, the "right-click → Open" way does not get past this
warning.

Alternative (Terminal): open Terminal in the folder where SefaVoice.app is, type
the following, then double-click the program:

  xattr -dr com.apple.quarantine SefaVoice.app

This command only removes this program's "downloaded from the internet" mark; it
changes no other setting.

This step may be needed again with every new trial version (every new download).


3. Permission windows
---------------------
SefaVoice asks for some permissions at first use. The program itself does not
change these settings; the decision is yours.

  - Microphone: "SefaVoice would like to access the microphone" → "Allow". If
    you do not allow it, the other side will not hear you. To change it later:
    System Settings → Privacy & Security → Microphone.
  - Local Network: "SefaVoice would like to find and connect to devices on your
    local network" → "Allow" if you will talk over the network in the same
    home. Later: System Settings → Privacy & Security → Local Network.
  - Keychain: if it asks "SefaVoice wants to use the 'SefaVoice' information in
    your keychain", type your Mac password and choose "Always Allow". If you
    refuse, the pairing is not remembered.
  - If the firewall is on, it may ask for permission for incoming connections:
    "Allow".
  - Input Monitoring (needed only if you set a push-to-talk or shortcut key):
    press the "Ask for permission" button in Settings → "Push-to-talk and
    shortcuts". If macOS opens a window, allow SefaVoice; if it does not, turn
    SefaVoice on in System Settings → Privacy & Security → Input Monitoring.
    Then quit SefaVoice and open it again. SefaVoice checks each key press only
    to see whether it is one of your keys; it keeps nothing and does not read
    what you type. Until the permission is given, push-to-talk does not work
    and your microphone stays always on; use the "Mute microphone" button when
    you are not talking.

Because this trial version is unsigned, these questions may come again WITH
EVERY NEW VERSION. This is expected.


4. Not in the Mac trial version
-------------------------------
  - Menu bar / tray icon and hiding the window: closing the window quits the
    program.
  - Starting automatically at login.
  - Sleep / network change notifications.
In their place the program shows a one-line note that says what is missing
(for example "The Mac trial has no tray icon; closing the window quits the
app.").

Push-to-talk and shortcut keys ARE in this version, but they need macOS's
"Input Monitoring" permission (section 3). On the Mac, Caps Lock, Num Lock,
Scroll Lock, Insert, F21–F24 and the Command (⌘) key cannot be set. While a
password field is open in another app, macOS may not show the keys to
SefaVoice; push-to-talk and the shortcuts may not work then (UNVERIFIED).


5. If the program opens but the window looks empty or broken
------------------------------------------------------------
Try starting the program with the backup drawing method from a Terminal opened
in the folder where SefaVoice.app is (the program runs as long as Terminal stays
open):

  SEFAVOICE_RENDERER=glow ./SefaVoice.app/Contents/MacOS/SefaVoice

When it is opened this way, macOS may ask for microphone permission for Terminal
instead of SefaVoice.


6. Checking that the file has not changed (SHA-256 fingerprint)
---------------------------------------------------------------
The SHA256SUMS file contains the fingerprint of every file in the archive. To
check, open Terminal in the folder where you extracted the archive and type:

  shasum -a 256 -c SHA256SUMS

You should see "OK" at the end of every line.

Important: because the SHA256SUMS file comes with the archive, someone who
changes the archive can change it too. For real assurance, get the fingerprint on
the SefaVoice.app/Contents/MacOS/SefaVoice line from the person who sent the
program BY A SECOND WAY (for example by reading it out on the phone) and compare.
If the values differ, do not open the program.


7. Privacy
----------
SefaVoice asks for no account, sends no telemetry and records no audio. The sound
goes only between the two computers, encrypted. The outside address discovery
(STUN) feature is off by default and is used only if you give your consent.

During pairing, four words are shown on both sides. Compare these words with the
other side on the phone or face to face; if they are not the same, do not confirm
the pairing.


8. License
----------
SefaVoice is MIT licensed
(SefaVoice.app/Contents/Resources/licenses/SefaVoice-LICENSE.txt). The licenses
of the other open-source parts used are in the same folder.
