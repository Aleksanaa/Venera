#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Measure FreeRDP RAIL updates before composition or at KWin capture, not scanout.

Supply the XID of, or wait for, the mapped RAIL window titled exactly
"Venera uibench": rail-fps.py --seconds 10 --minimum-1pct-low 30
For KWin, add --kwin-helper /path/to/kwin-fps --x11-scale 1.5 (at 150%
XWayland scale). Keep the benchmark in front and unobscured throughout.
"""
import argparse
import ctypes as ct
import ctypes.util
import glob
import math
import subprocess
import sys
import time

RAIL_TITLE = b"Venera uibench"
RAIL_CLASS = b"RAIL"


def one_percent_low(gaps, edges=()):
    """FPS from the mean duration of the slowest 1% of frame intervals, rounded up."""
    n = (len(gaps) + 99) // 100
    return n / sum(sorted([*gaps, *edges], reverse=True)[:n]) if n else 0.0


def load_x11():
    candidates = [ctypes.util.find_library("X11")]
    candidates.extend(glob.glob("/nix/store/*-libx11-*/lib/libX11.so.6"))
    for library in filter(None, candidates):
        try:
            return ct.CDLL(library)
        except OSError:
            pass
    raise RuntimeError("a compatible libX11 was not found")


def capture_kwin(helper, xid, x, y, seconds, scale):
    """Use the helper's monotonic interval, excluding PipeWire negotiation and shutdown."""
    cmd = [helper, hex(xid), str(math.floor(x / scale)), str(math.floor(y / scale)),
           str(int(seconds)), str(scale)]
    try:
        result = subprocess.run(cmd, capture_output=True, text=True, timeout=seconds + 15)
    except subprocess.TimeoutExpired as error:
        raise RuntimeError('KWin capture timed out') from error
    if result.returncode:
        raise RuntimeError(f'KWin capture failed ({result.returncode}): {result.stderr.strip()}')
    try:
        timing, = [line for line in result.stderr.splitlines() if line.startswith('KW_TIMING ')]
        start, end = (int(n) for n in timing.split()[1:])
        changes = [int(n) for n in result.stdout.splitlines()]
    except ValueError as error:
        raise RuntimeError('invalid KWin capture output') from error
    if end - start < seconds * 1e9 or any(b <= a for a, b in zip([start, *changes], [*changes, end])):
        raise RuntimeError('incomplete or unordered KWin capture')
    return start / 1e9, end / 1e9, [t / 1e9 for t in changes]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("window", nargs="?", help="XID (hex or decimal); omit for automatic discovery")
    parser.add_argument("--wait-seconds", type=float, default=30.0)
    parser.add_argument("--seconds", type=float, default=10.0, help="measurement duration after warm-up")
    parser.add_argument("--warm-up", type=float, default=2.0, help="automatic mode: seconds after first pixel transition")
    parser.add_argument("--minimum-fps", type=float, default=0.0)
    parser.add_argument("--minimum-1pct-low", type=float, default=0.0,
                        help="require this 1%% low FPS and at least 100 complete intervals")
    parser.add_argument("--timestamps", help="write monotonic pixel transition times (seconds) after sampling")
    parser.add_argument("--wait-for-transition", action="store_true", help="explicit XID: wait for first pixel transition before warm-up")
    parser.add_argument('--kwin-helper', help='use kwin-fps for foreground composited uibench updates instead of XGetImage')
    parser.add_argument('--x11-scale', type=float, help='X11 units per KWin logical pixel (required with --kwin-helper)')
    args = parser.parse_args()
    if not all(map(math.isfinite, (args.seconds, args.warm_up, args.wait_seconds, args.minimum_fps,
                                   args.minimum_1pct_low))):
        parser.error('durations and thresholds must be finite')
    if args.minimum_fps and args.seconds < 1:
        parser.error('--minimum-fps requires at least one full second')
    if args.kwin_helper:
        if not args.seconds.is_integer() or not 1 <= args.seconds <= 120:
            parser.error('KWin capture requires 1 to 120 whole seconds')
        if args.x11_scale is None or not 0.5 <= args.x11_scale <= 4:
            parser.error('KWin capture requires --x11-scale between 0.5 and 4')
    elif args.x11_scale is not None:
        parser.error('--x11-scale requires --kwin-helper')
    automatic = not args.window
    if args.window:
        try:
            xid = int(args.window, 0)
        except ValueError:
            parser.error("window must be a hexadecimal or decimal XID")
        if not 0 < xid <= 0xffffffff:
            parser.error("window must be a positive 32-bit XID")
    else:
        xid = None
    if args.seconds <= 0 or args.warm_up < 0 or args.wait_seconds <= 0 or args.minimum_fps < 0 or args.minimum_1pct_low < 0:
        parser.error("seconds and wait-seconds must be > 0; warm-up and thresholds must be >= 0")

    try:
        x11 = load_x11()
    except RuntimeError as error:
        print("FAIL: " + str(error), file=sys.stderr)
        return 2
    x11.XOpenDisplay.argtypes = [ct.c_char_p]
    x11.XOpenDisplay.restype = ct.c_void_p
    display = x11.XOpenDisplay(None)
    if not display:
        print("FAIL: cannot open the current X display", file=sys.stderr)
        return 2

    ulong = ct.c_ulong
    x_error_handler_type = ct.CFUNCTYPE(ct.c_int, ct.c_void_p, ct.c_void_p)
    x_error_handler = x_error_handler_type(lambda _display, _event: 0)
    x11.XSetErrorHandler.argtypes = [x_error_handler_type]
    x11.XSetErrorHandler.restype = ct.c_void_p
    # Ignore asynchronous X errors (destroyed windows, transient RAIL reparenting); validate every operation.
    x11.XSetErrorHandler(x_error_handler)
    x11.XSync.argtypes = [ct.c_void_p, ct.c_int]
    x11.XSelectInput.argtypes = [ct.c_void_p, ulong, ct.c_long]
    x11.XPending.argtypes = [ct.c_void_p]
    x11.XNextEvent.argtypes = [ct.c_void_p, ct.c_void_p]
    x11.XDefaultRootWindow.argtypes = [ct.c_void_p]
    x11.XDefaultRootWindow.restype = ulong
    x11.XQueryTree.argtypes = [ct.c_void_p, ulong, ct.POINTER(ulong), ct.POINTER(ulong),
                               ct.POINTER(ct.POINTER(ulong)), ct.POINTER(ct.c_uint)]
    x11.XQueryTree.restype = ct.c_int
    x11.XFree.argtypes = [ct.c_void_p]
    x11.XGetWindowAttributes.argtypes = [ct.c_void_p, ulong, ct.c_void_p]
    x11.XGetWindowAttributes.restype = ct.c_int
    x11.XFetchName.argtypes = [ct.c_void_p, ulong, ct.POINTER(ct.c_void_p)]
    x11.XFetchName.restype = ct.c_int
    x11.XGetClassHint.argtypes = [ct.c_void_p, ulong, ct.c_void_p]
    x11.XGetClassHint.restype = ct.c_int
    x11.XGetGeometry.argtypes = [ct.c_void_p, ulong, ct.POINTER(ulong), ct.POINTER(ct.c_int), ct.POINTER(ct.c_int),
                                 ct.POINTER(ct.c_uint), ct.POINTER(ct.c_uint), ct.POINTER(ct.c_uint), ct.POINTER(ct.c_uint)]
    x11.XGetGeometry.restype = ct.c_int
    x11.XGetImage.argtypes = [ct.c_void_p, ulong, ct.c_int, ct.c_int, ct.c_uint, ct.c_uint, ulong, ct.c_int]
    x11.XGetImage.restype = ct.c_void_p
    x11.XGetPixel.argtypes = [ct.c_void_p, ct.c_int, ct.c_int]
    x11.XGetPixel.restype = ulong
    x11.XDestroyImage.argtypes = [ct.c_void_p]
    x11.XCloseDisplay.argtypes = [ct.c_void_p]

    class Attributes(ct.Structure):
        _fields_ = [("x", ct.c_int), ("y", ct.c_int), ("width", ct.c_int), ("height", ct.c_int),
                    ("border_width", ct.c_int), ("depth", ct.c_int), ("visual", ct.c_void_p),
                    ("root", ulong), ("class", ct.c_int), ("bit_gravity", ct.c_int),
                    ("win_gravity", ct.c_int), ("backing_store", ct.c_int),
                    ("backing_planes", ulong), ("backing_pixel", ulong), ("save_under", ct.c_int),
                    ("colormap", ulong), ("map_installed", ct.c_int), ("map_state", ct.c_int),
                    ("all_event_masks", ct.c_long), ("your_event_mask", ct.c_long),
                    ("do_not_propagate_mask", ct.c_long), ("override_redirect", ct.c_int), ("screen", ct.c_void_p)]

    class ClassHint(ct.Structure):
        _fields_ = [("res_name", ct.c_void_p), ("res_class", ct.c_void_p)]

    def title(window):
        pointer = ct.c_void_p()
        if not x11.XFetchName(display, window, ct.byref(pointer)) or not pointer.value:
            return None
        try:
            return ct.string_at(pointer.value)
        finally:
            x11.XFree(pointer)

    def is_mapped(window):
        attrs = Attributes()
        return bool(x11.XGetWindowAttributes(display, window, ct.byref(attrs)) and attrs.map_state == 2)

    def is_target(window):
        if not is_mapped(window):
            return False
        hint = ClassHint()
        if not x11.XGetClassHint(display, window, ct.byref(hint)):
            return False
        try:
            name = ct.string_at(hint.res_name) if hint.res_name else b""
            klass = ct.string_at(hint.res_class) if hint.res_class else b""
        finally:
            if hint.res_name:
                x11.XFree(hint.res_name)
            if hint.res_class:
                x11.XFree(hint.res_class)
        return klass.startswith(b"RAIL:") and name == RAIL_CLASS and title(window) == RAIL_TITLE

    def descendants(parent):
        found = []
        pending = [parent]
        while pending:
            current = pending.pop()
            current_children = children(current)
            found.extend(current_children)
            pending.extend(current_children)
        return found

    def children(parent):
        root_return, parent_return = ulong(), ulong()
        pointer, count = ct.POINTER(ulong)(), ct.c_uint()
        if not x11.XQueryTree(display, parent, ct.byref(root_return), ct.byref(parent_return),
                              ct.byref(pointer), ct.byref(count)):
            return []
        try:
            return [pointer[i] for i in range(count.value)]
        finally:
            if pointer:
                x11.XFree(pointer)

    try:
        if xid is None:
            deadline = time.monotonic() + args.wait_seconds
            while xid is None:
                x11.XSync(display, 0)
                matches = [window for window in descendants(x11.XDefaultRootWindow(display)) if is_target(window)]
                if len(matches) == 1:
                    xid = matches[0]
                    break
                if len(matches) > 1:
                    raise RuntimeError("more than one mapped window matches the exact RAIL class and title")
                if time.monotonic() >= deadline:
                    raise RuntimeError("timed out waiting for the mapped RAIL window titled 'Venera uibench'")
                time.sleep(0.1)

        # Listen before validating the XID. A viewability check alone misses a
        # fast unmap/remap during warm-up, capture, or a blocked XGetImage.
        structure_notify, property_change = 1 << 17, 1 << 22
        x11.XSelectInput(display, xid, structure_notify | property_change)
        event = (ct.c_long * 24)()  # XEvent's ABI padding

        def check_target(validate=False):
            while x11.XPending(display):
                x11.XNextEvent(display, ct.byref(event))
                kind = ct.c_int.from_buffer(event).value
                if kind in (17, 18):  # DestroyNotify, UnmapNotify
                    raise RuntimeError('RAIL window destroyed or unmapped during sampling')
                if kind == 28:  # PropertyNotify, including WM_CLASS and WM_NAME
                    validate = True
            if validate and not is_target(xid):
                raise RuntimeError('expected a mapped RAIL window titled exactly Venera uibench')

        check_target(validate=True)

        root, x, y = ulong(), ct.c_int(), ct.c_int()
        width, height, border, depth = ct.c_uint(), ct.c_uint(), ct.c_uint(), ct.c_uint()
        if not x11.XGetGeometry(display, xid, ct.byref(root), ct.byref(x), ct.byref(y),
                                ct.byref(width), ct.byref(height), ct.byref(border), ct.byref(depth)):
            raise RuntimeError("window disappeared before sampling")
        if width.value < 1 or height.value < 1:
            raise RuntimeError("window has no sampleable pixels")
        px, py = width.value // 2, height.value // 2

        def sample():
            check_target()
            image = x11.XGetImage(display, xid, px, py, 1, 1, ulong(-1).value, 2)
            if not image:
                raise RuntimeError("window disappeared or XGetImage failed")
            try:
                return x11.XGetPixel(image, 0, 0)
            finally:
                x11.XDestroyImage(image)

        if automatic or args.wait_for_transition or not args.kwin_helper:
            previous = sample()
        effective_warmup = args.warm_up if automatic or args.wait_for_transition else 0.0
        if automatic or args.wait_for_transition:
            transition_deadline = time.monotonic() + args.wait_seconds
            while time.monotonic() < transition_deadline:
                time.sleep(0.002)
                pixel = sample()
                if pixel != previous:
                    previous = pixel
                    break
            else:
                raise RuntimeError("timed out waiting for the first pixel transition")
            warmup_end = time.monotonic() + args.warm_up
            while time.monotonic() < warmup_end:
                time.sleep(min(0.01, max(0.0, warmup_end - time.monotonic())))
                previous = sample()
        if args.kwin_helper:
            check_target(validate=True)
            x11.XTranslateCoordinates.argtypes = [ct.c_void_p, ulong, ulong, ct.c_int, ct.c_int,
                                                  ct.POINTER(ct.c_int), ct.POINTER(ct.c_int), ct.POINTER(ulong)]
            child = ulong()
            if not x11.XTranslateCoordinates(display, xid, root, px, py, ct.byref(x), ct.byref(y), ct.byref(child)):
                raise RuntimeError('cannot translate the benchmark center to root coordinates')
            start, last_sample, times = capture_kwin(args.kwin_helper, xid, x.value, y.value,
                                                     args.seconds, args.x11_scale)
            source = 'KWin'
            sampling = ''
        else:
            start = time.monotonic()
            end = start + args.seconds
            last_sample = start
            max_sample_gap = 0.0
            times = []
            while last_sample < end:
                time.sleep(min(0.002, max(0.0, end - last_sample)))
                pixel = sample()
                # XGetImage is synchronous and can block behind GPU work.
                now = time.monotonic()
                max_sample_gap = max(max_sample_gap, now - last_sample)
                if pixel != previous:
                    times.append(now)
                previous = pixel
                last_sample = now
            source = 'RAIL'
            sampling = f'max_sample_gap={max_sample_gap:.4f}s '
        per_second = [0] * int(args.seconds)
        for t in times:
            second = int(t - start)
            if second < len(per_second):
                per_second[second] += 1
        x11.XSync(display, 0)
        check_target(validate=True)
        if args.timestamps:
            with open(args.timestamps, 'w') as stream:
                stream.writelines(f'{t:.9f}\n' for t in times)
        elapsed = last_sample - start
        transitions = len(times)
        fps = transitions / elapsed
        minimum = min(per_second) if per_second else 0
        gaps = [b - a for a, b in zip(times, times[1:])]
        # A freeze running into either boundary has no complete interval. Include
        # its observed lower bound if it is slower than the measured tail.
        edges = (times[0] - start, last_sample - times[-1]) if times else (elapsed,)
        low = one_percent_low(gaps, edges)
        max_frame_gap = max(*edges, max(gaps, default=0.0))
        print(f"{source} 0x{xid:x} size={width.value}x{height.value} sampled_pixel={px},{py} "
              f"warmup={effective_warmup:.2f}s duration={elapsed:.3f}s transitions={transitions} "
              f"visual_fps={fps:.2f} min_1s_visual_updates={minimum} per_second={per_second} "
              f"low_1pct_fps={low:.2f} {sampling}max_frame_gap={max_frame_gap:.4f}s")
        if args.minimum_1pct_low:
            if len(gaps) < 100:
                raise RuntimeError("need at least 100 complete frame intervals for a 1% low check")
            if low < args.minimum_1pct_low:
                print(f"FAIL: 1% low {low:.2f} < {args.minimum_1pct_low} FPS", file=sys.stderr)
                return 1
        if args.minimum_fps and minimum < args.minimum_fps:
            print(f"FAIL: minimum full-second visual updates {minimum} < {args.minimum_fps}", file=sys.stderr)
            return 1
        print(f'PASS: {source} visual update-rate thresholds met' if args.minimum_fps or args.minimum_1pct_low
              else f'PASS: {source} sampling completed')
        return 0
    except (RuntimeError, OSError) as error:
        print("FAIL: " + str(error), file=sys.stderr)
        return 2
    finally:
        x11.XCloseDisplay(display)


if __name__ == "__main__":
    raise SystemExit(main())
