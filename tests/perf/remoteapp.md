# RemoteApp frame pacing

`railbench.exe` measures hardware D3D11 `Present(1)` in Windows. It does not measure what the user sees. The x64 build produces `build\win\tests\win\railbench.exe`. In the test guest, `venera-test.ps1 Install` stages it at `C:\venera\railbench.exe`. To update just the benchmark, copy the executable there manually. The RemoteApp user needs write access to the report directory.

Move any previous `C:\venera\live-rail.txt` aside before each run. Start the host sampler **before** launching `C:\venera\railbench.exe` as a FreeRDP RemoteApp. After it exits, require a new report with a `present_fps=` line, matching client DPI and `venera=1 venus=1`. Use the same build for both sides of a comparison: a single color ramp can return to the same value across a skipped frame at a turning point.

On KDE Wayland, install the PipeWire, Wayland and XCB development files, `pkg-config`, `wayland-scanner` and `plasma-wayland-protocols`. If the XML isn't in the data search path, set `PLASMA_WAYLAND_PROTOCOLS_DIR` to the directory containing `zkde-screencast-unstable-v1.xml`.

```sh
helper=$(tests/perf/build-kwin-fps.sh) || exit 1
since=@$(date +%s)
python3 tests/perf/rail-fps.py --kwin-helper "$helper" --x11-scale 1.5 \
    --wait-seconds 90 --warm-up 2 --seconds 10 --minimum-1pct-low 30 \
    --timestamps kwin-seconds.txt
```

For a continuous 60-second test, launch `railbench.exe --d3d11-seconds 65` and change the sampler to `--seconds 60`. With FreeRDP 3.34 pass the entire `/app:program:C:\venera\railbench.exe,cmd:--d3d11-seconds 65` as one argument. The default benchmark runs for 14 seconds, including warm-up. If the server ignores application arguments the sampler must fail on early window closure.

For this example XWayland has 1.5 coordinate units per KWin logical pixel (1920×1080 vs 1280×720). Use the actual ratio, not necessarily the desktop scale. Keep the window focused, stationary and unobscured, including by Wayland overlays. The sampler requests only its center pixel from KWin. Timestamps are monotonic seconds at PipeWire delivery, not physical scanout. A missing stream or lost target is a measurement error, not a pass. Omit both `--kwin-helper` and `--x11-scale` for a separate pre-composition X11 measurement. By default the sampler waits for a unique mapped `Venera uibench` RAIL window and its first transition. An explicit XID must match the same class and title; add `--wait-for-transition` to include the warm-up in this mode. Unmapping the target invalidates the run even if it remaps immediately.

1% low is the reciprocal of the mean of the slowest 1% of frame intervals, rounded up to a whole number of intervals. A stall at either edge counts if its observed portion is longer than an interval in that tail. The threshold requires at least 100 complete intervals. `--minimum-fps 57` separately checks **each full second**, not the average.

After disconnecting and allowing time for teardown, run `tests/perf/host-stalls.sh "$since"` in the same shell. Check both exit codes. Repeat from a new connection under comparable load. Compare the guest's `refresh_period_qpc`, `present_low_1pct_fps`, and RemoteFX Graphics output with `low_1pct_fps` on the host. A clean journal does not rule out short stalls, and the steady-state sample excludes window creation and destruction.

## Testing the RDP compositor interval

For a local VM, compare the existing setting with a shorter interval. This can raise CPU and GPU load and affects **all RDP connections to the guest**. It is not a driver default. In elevated Windows PowerShell, inspect the current value first. The example assumes it is 15 ms; the script refuses to create an absent override or overwrite a different value.

```powershell
.\rdp-interval.ps1
.\rdp-interval.ps1 -Expected 15 -Interval 6
# Disconnect and reconnect, run the benchmark, then restore and reconnect again.
.\rdp-interval.ps1 -Expected 6 -Interval 15
```

Use `-WhatIf` to preview. Compare the same client options first; separately try appending `-gfx -compression` to a FreeRDP 3.34 LAN connection. These are client requests, not proof of the negotiated codec. On this version advanced RemoteApp can still negotiate RDPGFX 10.7 with AVC disabled. Do not disable high-definition RemoteApp (`hidef:off`): the guest can keep presenting without any visible updates. Check actual output after every reconnect.
