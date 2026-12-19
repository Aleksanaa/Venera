// SPDX-License-Identifier: MIT
// XWayland workaround for effects that paint a rectangular backdrop outside a RAIL popup's X Shape.
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/shape.h>
#include <cerrno>
#include <climits>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <poll.h>
#include <set>
#include <sys/syscall.h>
#include <unistd.h>

namespace {
Display* display;
Atom window_type, dropdown, utility, wm_pid;
unsigned long pid;
std::set<Window> watched, changed;
volatile sig_atomic_t stopping;

unsigned long property(Window window, Atom key, Atom type)
{
    Atom actual;
    int format;
    unsigned long count, remaining;
    unsigned char* data = nullptr;
    unsigned long value = 0;
    if (XGetWindowProperty(display, window, key, 0, 1, False, type, &actual, &format, &count, &remaining, &data) ==
            Success && actual == type && format == 32 && count == 1 && !remaining)
        value = *reinterpret_cast<unsigned long*>(data);
    XFree(data);
    return value;
}

bool rail_popup(Window window)
{
    XWindowAttributes attr;
    if (!XGetWindowAttributes(display, window, &attr) || !attr.override_redirect || attr.map_state != IsViewable ||
        property(window, wm_pid, XA_CARDINAL) != pid)
        return false;
    XClassHint hint{};
    if (!XGetClassHint(display, window, &hint))
        return false;
    bool rail = hint.res_name && hint.res_class && !strcmp(hint.res_name, "RAIL") &&
                !strncmp(hint.res_class, "RAIL:", 5);
    XFree(hint.res_name);
    XFree(hint.res_class);
    return rail;
}

void restore(Window window)
{
    if (changed.erase(window) && property(window, wm_pid, XA_CARDINAL) == pid &&
        property(window, window_type, XA_ATOM) == utility)
        XChangeProperty(display, window, window_type, XA_ATOM, 32, PropModeReplace,
                        reinterpret_cast<unsigned char*>(&dropdown), 1);
}

void update(Window window)
{
    Atom type = property(window, window_type, XA_ATOM);
    if (type != dropdown && !(type == utility && changed.count(window))) {
        changed.erase(window);
        return;
    }
    Bool shaped, clip;
    int x, y, cx, cy;
    unsigned w, h, cw, ch;
    if (!XShapeQueryExtents(display, window, &shaped, &x, &y, &w, &h, &clip, &cx, &cy, &cw, &ch))
        return;
    // railcorners supplies the inset. Never guess a margin or change the input/bounding region.
    if (!shaped || x <= 0 || y <= 0 || !w || !h) {
        restore(window);
    } else if (type == dropdown) {
        XChangeProperty(display, window, window_type, XA_ATOM, 32, PropModeReplace,
                        reinterpret_cast<unsigned char*>(&utility), 1);
        changed.insert(window);
    }
}

void watch(Window window)
{
    if (!rail_popup(window))
        return;
    // FreeRDP can send the type and shape after mapping, or reuse the same XID on the next opening.
    watched.insert(window);
    XShapeSelectInput(display, window, ShapeNotifyMask);
    XSelectInput(display, window, PropertyChangeMask);
    update(window);
}
} // namespace

int main(int argc, char** argv)
{
    char* end = nullptr;
    if (argc != 2 || !(pid = std::strtoul(argv[1], &end, 10)) || *end || pid > INT_MAX) {
        std::fprintf(stderr, "Usage: rail-popups XFREERDP_PID\n");
        return 2;
    }
    int client = syscall(SYS_pidfd_open, static_cast<int>(pid), 0);
    if (client < 0) {
        std::perror("pidfd_open");
        return 1;
    }
    int shape, error;
    display = XOpenDisplay(nullptr);
    if (!display || !XShapeQueryExtension(display, &shape, &error)) {
        std::fprintf(stderr, "X11 display with Shape extension required\n");
        return 1;
    }
    XSetErrorHandler([](Display* d, XErrorEvent* e) {
        if (e->error_code != BadWindow) { // Short-lived popups can disappear during a query.
            char text[256];
            XGetErrorText(d, e->error_code, text, sizeof(text));
            std::fprintf(stderr, "X11: %s\n", text);
        }
        return 0;
    });
    window_type = XInternAtom(display, "_NET_WM_WINDOW_TYPE", False);
    dropdown = XInternAtom(display, "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU", False);
    utility = XInternAtom(display, "_NET_WM_WINDOW_TYPE_UTILITY", False);
    wm_pid = XInternAtom(display, "_NET_WM_PID", False);
    std::signal(SIGINT, [](int) { stopping = 1; });
    std::signal(SIGTERM, [](int) { stopping = 1; });
    Window root = DefaultRootWindow(display), parent, returned_root, *windows = nullptr;
    unsigned count;
    XSelectInput(display, root, SubstructureNotifyMask);
    if (XQueryTree(display, root, &returned_root, &parent, &windows, &count)) {
        for (unsigned i = 0; i < count; ++i)
            watch(windows[i]);
        XFree(windows);
    }
    pollfd fds[] = {{ConnectionNumber(display), POLLIN, 0}, {client, POLLIN, 0}};
    while (!stopping) {
        if (!XPending(display)) {
            if (poll(fds, 2, -1) < 0) {
                if (errno == EINTR)
                    continue;
                std::perror("poll");
                return 1;
            }
            if (fds[1].revents)
                break;
            continue;
        }
        XEvent event;
        XNextEvent(display, &event);
        if (event.type == MapNotify && event.xmap.override_redirect)
            watch(event.xmap.window);
        else if (event.type == UnmapNotify) {
            Window window = event.xunmap.window;
            if (watched.erase(window)) {
                XShapeSelectInput(display, window, 0);
                XSelectInput(display, window, 0);
                restore(window);
            }
        } else if (event.type == DestroyNotify) {
            watched.erase(event.xdestroywindow.window);
            changed.erase(event.xdestroywindow.window);
        } else if ((event.type == shape + ShapeNotify ||
                    (event.type == PropertyNotify && event.xproperty.atom == window_type)) &&
                   watched.count(event.xany.window)) {
            update(event.xany.window);
        }
    }
    while (!changed.empty())
        restore(*changed.begin());
    XCloseDisplay(display);
    close(client);
}
