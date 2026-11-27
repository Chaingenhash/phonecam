# phonecam on your Windows computer

phonecam turns an Android phone into a webcam for your computer. This page
covers the computer; the phone part is in [INSTALL-phone.md](INSTALL-phone.md).

**You need:** **Windows 11** (Start → Settings → System → About shows
"Windows 11"), and the phone on the **same WiFi** as the computer.

## 1. Install

1. Double-click `phonecam-setup-1.0.0.exe`.
2. Windows may say **"Windows protected your PC"**: click **More info**, then
   **Run anyway**. (phonecam is not from a store, so Windows does not know it.)
3. Answer **Yes** when Windows asks whether the app may make changes.
4. Click through the setup. On the last page leave **Start phonecam** ticked
   and click **Finish**.

A small camera icon appears in the taskbar's notification area, at the right
next to the clock. If you don't see it, click the little **^** arrow there.
phonecam starts by itself every time you sign in to Windows.

## 2. Make your WiFi "Private"

Windows blocks the picture from the phone on networks it calls **Public**.
Settings → Network & internet → Wi-Fi → click your network → set
**Network profile type** to **Private network**.

## 3. Pair with your phone

1. On the phone, open **phonecam** and tap **Pair new PC**.
2. On the computer, right-click the phonecam icon → **Pair phone…** →
   **Continue**.
3. The computer shows a 6-digit code. Type it on the phone and tap **Pair**.
   The computer says **Paired with <your phone>**.

## 4. Use it

In Google Meet, Microsoft Teams or any other call app, choose the camera
called **Phone Camera (Windows Virtual Camera)** (in Meet: the three dots →
Settings → Video; in Teams: your picture → Camera). The phone's back camera
starts by itself and stops about 10 seconds after the call ends.

## What the phonecam icon says

Right-click the icon; the first line tells you what is happening:

- **Not paired** — do step 3.
- **Looking for <phone>…** — the phone is not found: is phonecam running on the
  phone, is it on the same WiFi, is your WiFi set to Private (step 2)?
- **<phone> – ready** — all good; the camera starts when a call uses it.
- **<phone> – streaming** — a call is using the camera now.
- **<phone> – camera blocked, open phonecam on the phone** — open the phonecam
  app on the phone once; the picture comes back by itself.
- **Phone rejected this PC – pair again** — do step 3 again.

## Settings

Right-click the icon → **Settings…**:

- **Picture size** — 1280 × 720 (default) or 1920 × 1080 (sharper, needs a
  faster computer).
- **Horizon lock** — keeps the picture level when the phone is tilted;
  **Smoothing** calms small shakes.
- **Quality** — Lower if the picture stutters, High on a good WiFi.
- **Advanced → Phone address** — only if the phone is never found: type the
  phone's IP address (on the phone: Settings → About phone → Status → IP
  address).

Changes made during a call apply at the next call.

## If something goes wrong

Right-click the icon → **Status…** shows the details; **Open log folder**
opens the log files — send `phonecam.log` to whoever gave you phonecam.

## Updates and removing

- **Update:** run the newer `phonecam-setup-x.y.z.exe`; the pairing is kept.
  Setup closes phonecam (for every Windows account on the computer) and
  starts it again for you; other accounts get it back when they next sign in.
  A call that is using the camera loses the picture while setup runs.
- **Remove:** Settings → Apps → Installed apps → phonecam → Uninstall. Tick
  **Also remove settings and pairing** to remove everything (for every
  Windows account on the computer).
