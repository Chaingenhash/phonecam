# phonecam on your phone

phonecam turns an Android phone into a webcam for your computer. This page
covers the phone. The computer part is in [INSTALL-windows.md](INSTALL-windows.md).

**You need:** an Android phone with **Android 13 or newer**
(Settings → About phone → Android version), on the same WiFi as the computer.

## 1. Install the app

1. Copy the file `phonecam-1.0.0.apk` to the phone (for example, send it to
   yourself in a chat app or via a USB cable) and open it.
2. Android asks whether the app you opened it with (Files, Chrome, WhatsApp, …)
   may **install unknown apps**. Allow it for that app, then go back.
3. Tap **Install**. If Play Protect warns about an unknown developer, choose
   **Install anyway**: the app is not in the Play Store, so Google does not know it.

## 2. First start

1. Open **phonecam**.
2. Allow **Camera** and **Notifications** when asked. The camera is only used
   while your computer is in a call that uses the phone as its camera.

## 3. One-time settings (so it works after a restart)

On the main screen, under **Start after reboot – one-time settings**, every line
has an **Open** button. Tap each one and switch the setting on:

- **Display over other apps** → on
- **Battery: no restrictions** → Allow (or "Unrestricted")
- Xiaomi/Redmi/POCO phones show three more lines: **Autostart**, **pop-ups while
  in background** and **show on lock screen** → all on

✓ means done; ? means the app cannot check it itself, so just make sure it is on.

If your phone has a screen lock with a PIN, pattern or password, unlock it once
after every restart; phonecam starts after that.

## 4. Pair with your computer

1. On the phone, tap **Pair new PC**. A countdown starts.
2. On the computer, right-click the phonecam icon (next to the clock) →
   **Pair phone…** → **Continue**. It shows a 6-digit code.
3. Type that code on the phone and tap **Pair**. The phone then shows
   "Paired with: <computer name>".

From now on: open a call (Meet, Teams, …) on the computer and choose the camera
**Phone Camera (Windows Virtual Camera)** there; the phone's back camera turns
on by itself. Point the back
camera at you, for example with the phone on a stand.

## Good to know

- The phone can stay with its screen off; it is fine to keep it on a charger.
- If the main screen says **Horizon lock not available on this phone**, the
  picture still works; it just won't straighten itself when the phone is tilted.
- If the computer reports that the phone camera is blocked (for example a test
  picture saying so), open the phonecam app on the phone once; the picture comes
  back by itself.
- **Updates:** a newer `phonecam-x.y.z.apk` installs over the old one and keeps
  the pairing.
