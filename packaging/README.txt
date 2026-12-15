SefaVoice — README
==================

SefaVoice is a small Windows program for direct, encrypted voice calls between
two people's computers. It needs no installation: you open it by double-clicking
the SefaVoice.exe file in this folder.

This version is a PRE-RELEASE (trial stage). Problems may occur.


1. What is in the folder?
-------------------------
  SefaVoice.exe   The program itself.
  licenses\       License texts of the open-source parts used inside the program.
  SHA256SUMS      "Fingerprints" of the files (section 5 below).
  BENİOKU.txt     This file in Turkish.
  README.txt      This file in English.

The program's settings and its encrypted key are not saved in this folder but in
your own Windows user folder (%APPDATA%\SefaVoice). The program also keeps its log
files there, in the "logs" folder; no invite code, key or IP address is written to
these files.


2. Blue "Windows protected your PC" window at the first start
-------------------------------------------------------------
SefaVoice is not digitally signed (signing costs money). Because of this, Windows
SmartScreen may show a blue warning at the first start. If you got the program
from the person who sent you this folder and you checked its fingerprint
(section 5):

  1. Click "More info" in the window.
  2. Click the "Run anyway" button that appears below.

This warning usually appears only at the first start.


3. If the program does not open at all: Smart App Control
---------------------------------------------------------
On Windows 11, if "Smart App Control" is on, unsigned programs may not run at all;
in that case the "Run anyway" option does not appear either. To check:

  1. Open the "Windows Security" app from the Start menu.
  2. Go to "App & browser control".
  3. Click "Smart App Control settings".
  4. There you see which of "On", "Evaluation" or "Off" is selected.

If it is "On", SefaVoice is most likely blocked. Changing this setting affects the
computer's overall security; whether to turn it off is your decision. If you are
not sure, ask the person who sent you the program before changing the setting.
Windows 10 does not have this feature.


4. Firewall window
------------------
When starting a call, SefaVoice opens a UDP port on your computer. Windows may
show the "Windows Defender Firewall has blocked some features of this app" window
for this.

  - If you are on your home network, click "Allow access" with "Private networks"
    ticked.
  - You do not need to tick "Public networks".
  - If you do not allow it, the other side may not be able to connect to you; you
    can still call them.

SefaVoice itself adds no firewall rule, does not ask for administrator permission
and does not touch your modem settings.


5. Checking that the file has not changed (SHA-256 fingerprint)
---------------------------------------------------------------
The SHA256SUMS file contains the fingerprint of every file in this folder. The
fingerprint changes completely for a file that differs by even a single letter.
To check:

  1. In the SefaVoice folder, right-click on an empty spot while holding Shift.
  2. Choose "Open PowerShell window here" (or "Open in Terminal").
  3. Type this command and press Enter:

       Get-FileHash .\SefaVoice.exe -Algorithm SHA256

  4. Compare the long string of letters and digits on the screen with the
     SefaVoice.exe line in the SHA256SUMS file (upper/lower case does not matter).

Important: because the SHA256SUMS file comes with the folder, someone who changes
the folder can change it too. For real assurance, get the SefaVoice.exe
fingerprint from the person who sent the program BY A SECOND WAY (for example by
reading it out on the phone or in a separate message) and compare with that. If
the values differ, do not open the program.


6. Privacy
----------
SefaVoice asks for no account, sends no telemetry and records no audio. The sound
goes only between the two computers, encrypted. The outside address discovery
(STUN) feature is off by default and is used only if you give your consent.

During pairing, four words are shown on both sides. Compare these words with the
other side on the phone or face to face; if they are not the same, do not confirm
the pairing.


7. License
----------
SefaVoice is MIT licensed (licenses\SefaVoice-LICENSE.txt). The licenses of the
other open-source parts used are in the licenses\ folder.
