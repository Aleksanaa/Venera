# RemoteApp menu backdrops on KDE Wayland

On KDE 6.8 with Windows Modern Corners, a FreeRDP dropdown can have a dark rectangle around the Microsoft Pinyin candidate strip or a Notepad menu even when its X11 bounding shape is correct. The effect paints the menu backdrop over the entire window. This optional Linux helper changes the X11 type hint to `UTILITY` only on already inset, override-redirect RAIL dropdowns belonging to one `xfreerdp` PID. It does not resize the window, change hit testing, or disable desktop effects. It requires the guest `railcorners.exe` helper (or another source of inset bounding shapes); it cannot fix a missing clip or truncated RDP surface.

Build with a C++17 compiler, `pkg-config`, and the X11/Xext development headers. Run as the desktop user on the same `DISPLAY` as `xfreerdp` (Linux 5.3+ for `pidfd_open`):

```sh
c++ -std=c++17 -O2 tools/rail-popups.cpp -o rail-popups $(pkg-config --cflags --libs x11 xext)
pgrep -x xfreerdp
./rail-popups XFREERDP_PID
```

Replace `XFREERDP_PID` with the client PID, not the Windows process ID. For a launcher that starts `xfreerdp` directly in the background, pass `$!` immediately after launching it. The helper watches map, shape and type changes without polling the screen. It restores the hint on unmap or normal shutdown (Ctrl+C or SIGTERM), and exits when that client exits. Start it again for each new client process.

To check on KDE, open a Pinyin candidate strip over a blank editor, type more letters, press Esc and reopen it. Repeat with Notepad's File menu. The area outside each popup should show the underlying editor. `xprop -id XID WM_CLASS _NET_WM_WINDOW_TYPE` should show `RAIL:…` and `UTILITY` while the clipped popup is visible; the main window should remain `NORMAL`.
