// SPDX-License-Identifier: MIT
// Measure changes of one logical pixel at the center of an unobscured Venera uibench RAIL window.
// CLOCK_MONOTONIC timestamps are PipeWire callback times after KWin composition, not physical scanout.
// stdout: one ns timestamp per transition. stderr on success: KW_TIMING <start_ns> <end_ns>.
// stream_region follows screen coordinates, not the window; keep Wayland overlays away from the sample.
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <limits.h>
#include <math.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <xcb/xcb.h>
#include <wayland-client.h>
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include "cast.h"

static xcb_connection_t *xc;
static xcb_window_t win, root;
static xcb_atom_t active, name;
static int32_t x, y;
static double scale = 1;
static struct zkde_screencast_unstable_v1 *cast;
static struct pw_loop *loop;
static struct pw_stream *stream;
static bool format_ok, have, stopping;
static uint8_t previous[3];
static uint64_t serial;
static uint32_t node = PW_ID_ANY;
static volatile sig_atomic_t interrupted;
static int rc;
static int64_t start_ns, deadline_ns, duration_ns;

static int64_t now_ns(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static void stop(int s)
{
    interrupted = 1;
}
static void fail(const char *msg)
{
    if (stopping)
        return;
    fprintf(stderr, "%s\n", msg);
    stopping = true;
    rc = 1;
}
static xcb_atom_t atom(const char *s)
{
    xcb_intern_atom_reply_t *r = xcb_intern_atom_reply(xc, xcb_intern_atom(xc, 1, strlen(s), s), NULL);
    xcb_atom_t a = r ? r->atom : XCB_NONE;
    free(r);
    return a;
}
static bool allowed(void)
{
    /* Only the supplied RAIL window's metadata, plus the root's active XID. */
    xcb_get_property_cookie_t ac = xcb_get_property(xc, 0, root, active, XCB_ATOM_WINDOW, 0, 1);
    xcb_get_property_cookie_t tc = xcb_get_property(xc, 0, win, name, XCB_ATOM_ANY, 0, 64);
    xcb_get_property_cookie_t cc = xcb_get_property(xc, 0, win, XCB_ATOM_WM_CLASS, XCB_ATOM_STRING, 0, 64);
    xcb_get_window_attributes_cookie_t wc = xcb_get_window_attributes(xc, win);
    xcb_get_geometry_cookie_t gc = xcb_get_geometry(xc, win);
    xcb_translate_coordinates_cookie_t pc = xcb_translate_coordinates(xc, win, root, 0, 0);
    xcb_get_property_reply_t *a = xcb_get_property_reply(xc, ac, NULL);
    xcb_get_property_reply_t *t = xcb_get_property_reply(xc, tc, NULL);
    if (t && t->type == XCB_ATOM_NONE && name != XCB_ATOM_WM_NAME) {
        free(t);
        name = XCB_ATOM_WM_NAME;
        t = xcb_get_property_reply(xc, xcb_get_property(xc, 0, win, name, XCB_ATOM_ANY, 0, 64), NULL);
    }
    xcb_get_window_attributes_reply_t *w = xcb_get_window_attributes_reply(xc, wc, NULL);
    xcb_get_geometry_reply_t *g = xcb_get_geometry_reply(xc, gc, NULL);
    xcb_translate_coordinates_reply_t *p = xcb_translate_coordinates_reply(xc, pc, NULL);
    xcb_get_property_reply_t *c = xcb_get_property_reply(xc, cc, NULL);
    if (t && t->type == XCB_NONE && name != XCB_ATOM_WM_NAME) {
        free(t);
        t = xcb_get_property_reply(xc, xcb_get_property(xc, 0, win, XCB_ATOM_WM_NAME, XCB_ATOM_ANY, 0, 64), NULL);
    }
    const char title[] = "Venera uibench";
    const char rail[] = "RAIL\0RAIL:";
    bool ok = a && a->format == 32 && a->value_len == 1 && !memcmp(xcb_get_property_value(a), &win, 4) && t &&
              t->format == 8 && !t->bytes_after && t->value_len == sizeof(title) - 1 &&
              !memcmp(xcb_get_property_value(t), title, sizeof(title) - 1) && c && c->format == 8 &&
              c->value_len >= sizeof(rail) && !memcmp(xcb_get_property_value(c), rail, sizeof(rail) - 1) && w &&
              w->map_state == XCB_MAP_STATE_VIEWABLE && g && g->width >= 32 && g->height >= 32 && p && p->same_screen &&
              fabs((x + .5) * scale - p->dst_x - .5 * g->width) <= 2 * scale &&
              fabs((y + .5) * scale - p->dst_y - .5 * g->height) <= 2 * scale;
    free(a);
    free(t);
    free(c);
    free(w);
    free(g);
    free(p);
    xcb_generic_event_t *ev;
    while ((ev = xcb_poll_for_event(xc))) {
        int kind = ev->response_type & 127;
        if (!kind || kind == XCB_UNMAP_NOTIFY || kind == XCB_DESTROY_NOTIFY ||
            (kind == XCB_VISIBILITY_NOTIFY &&
             ((xcb_visibility_notify_event_t *)ev)->state != XCB_VISIBILITY_UNOBSCURED))
            ok = false;
        free(ev);
    }
    if (!ok || xcb_connection_has_error(xc))
        fail("Stopped: expected mapped foreground Venera uibench at this center.");
    return !stopping && !interrupted;
}
static void global(void *d, struct wl_registry *r, uint32_t id, const char *interface, uint32_t version)
{
    if (!cast && !strcmp(interface, zkde_screencast_unstable_v1_interface.name) && version >= 3) {
        const struct wl_interface *iface = &zkde_screencast_unstable_v1_interface;
        const uint32_t supported = iface->version;
        cast = wl_registry_bind(r, id, iface, version < supported ? version : supported);
    }
}
static void removed(void *d, struct wl_registry *r, uint32_t id) {}
static const struct wl_registry_listener registry_events = {global, removed};
static void closed(void *d, struct zkde_screencast_stream_unstable_v1 *s)
{
    fail("KWin closed the stream.");
}
static void created(void *d, struct zkde_screencast_stream_unstable_v1 *s, uint32_t n)
{
    node = n;
}
static void failed(void *d, struct zkde_screencast_stream_unstable_v1 *s, const char *e)
{
    fail("KWin refused or failed to create the region stream.");
}
#ifdef ZKDE_SCREENCAST_STREAM_UNSTABLE_V1_SERIAL_SINCE_VERSION
static void on_serial(void *d, struct zkde_screencast_stream_unstable_v1 *s, uint32_t hi, uint32_t lo)
{
    serial = (uint64_t)hi << 32 | lo;
}
#endif
static const struct zkde_screencast_stream_unstable_v1_listener feed_events = {
    .closed = closed,
    .created = created,
    .failed = failed,
#ifdef ZKDE_SCREENCAST_STREAM_UNSTABLE_V1_SERIAL_SINCE_VERSION
    .serial = on_serial,
#endif
};
static void on_state(void *d, enum pw_stream_state old, enum pw_stream_state state, const char *error)
{
    if (state == PW_STREAM_STATE_ERROR || (state == PW_STREAM_STATE_UNCONNECTED && old > PW_STREAM_STATE_UNCONNECTED))
        fail("PipeWire stream unavailable or disconnected.");
}
static void on_param(void *d, uint32_t id, const struct spa_pod *pod)
{
    if (id != SPA_PARAM_Format)
        return;
    format_ok = false;
    if (!pod) {
        if (start_ns)
            fail("PipeWire format lost during sampling.");
        return;
    }
    struct spa_video_info_raw v = {0};
    if (spa_format_video_raw_parse(pod, &v) < 0 || v.size.width != 1 || v.size.height != 1 ||
        !(v.format == SPA_VIDEO_FORMAT_BGRx || v.format == SPA_VIDEO_FORMAT_BGRA || v.format == SPA_VIDEO_FORMAT_RGBA ||
          v.format == SPA_VIDEO_FORMAT_RGBx)) {
        fail("Rejected non-1x1 or unsupported PipeWire format.");
        return;
    }
    format_ok = true;
    have = false;
}
static void process(void *d)
{
    int64_t ts = now_ns();
    struct pw_buffer *b = pw_stream_dequeue_buffer(stream);
    if (!b)
        return;
    if (stopping || interrupted || !format_ok || !allowed())
        goto out;
    struct spa_buffer *buf = b->buffer;
    if (!buf || buf->n_datas != 1)
        goto out;
    struct spa_data *v = &buf->datas[0];
    if (!v->chunk || v->chunk->size < 4 || (v->chunk->flags & (SPA_CHUNK_FLAG_EMPTY | SPA_CHUNK_FLAG_CORRUPTED)))
        goto out;
    if (!v->data || v->maxsize < 4 || v->chunk->offset > v->maxsize - 4) {
        fail("No readable 1x1 mapped PipeWire buffer.");
        goto out;
    }
    const uint8_t *pixel = (const uint8_t *)v->data + v->chunk->offset;
    // Exclude setup and negotiation. The first valid buffer establishes the baseline, not a transition.
    if (!start_ns) {
        start_ns = ts;
        deadline_ns = ts + duration_ns;
    }
    if (have && memcmp(previous, pixel, 3)) {
        printf("%" PRId64 "\n", ts);
        fflush(stdout);
    }
    memcpy(previous, pixel, 3);
    have = true;
out:
    pw_stream_queue_buffer(stream, b);
}
static const struct pw_stream_events pw_events = {PW_VERSION_STREAM_EVENTS, .state_changed = on_state,
                                                  .param_changed = on_param, .process = process};
static void connect_node(void)
{
    struct pw_properties *props = pw_properties_new(PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture",
                                                    PW_KEY_MEDIA_ROLE, "Screen", "node.dont-fallback", "true", NULL);
    if (serial)
        pw_properties_setf(props, PW_KEY_TARGET_OBJECT, "%" PRIu64, serial);
    stream = pw_stream_new_simple(loop, "Venera uibench 1px timing", props, &pw_events, NULL);
    if (!stream) {
        fail("PipeWire stream creation failed.");
        return;
    }
    uint8_t tmp[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(tmp, sizeof(tmp));
    struct spa_rectangle size = SPA_RECTANGLE(1, 1);
    const struct spa_pod *param = spa_pod_builder_add_object(
        &b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat, SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&size),
        SPA_FORMAT_VIDEO_format,
        SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA,
                               SPA_VIDEO_FORMAT_RGBA, SPA_VIDEO_FORMAT_RGBx));
    if (pw_stream_connect(stream, PW_DIRECTION_INPUT, serial ? PW_ID_ANY : node,
                          PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DONT_RECONNECT |
                              PW_STREAM_FLAG_NO_CONVERT,
                          &param, 1) < 0)
        fail("PipeWire refused stream connection.");
}

static int64_t number(const char *s, int base, int64_t lo, int64_t hi)
{
    char *end;
    errno = 0;
    int64_t n = strtoll(s, &end, base);
    if (errno || !*s || *end || n < lo || n > hi) {
        fprintf(stderr, "Invalid argument.\n");
        exit(2);
    }
    return n;
}
int main(int argc, char **argv)
{
    if (argc < 4 || argc > 6) {
        fprintf(stderr, "Usage: kwin-fps XID LOGICAL_X LOGICAL_Y [SECONDS=10] [X11_UNITS_PER_LOGICAL=1]\nOnly for a "
                        "foreground, unobscured Venera uibench RAIL window. Output: CLOCK_MONOTONIC ns on changes at "
                        "PipeWire receipt, not physical scanout.\n");
        return argc == 2 && !strcmp(argv[1], "--help") ? 0 : 2;
    }
    win = number(argv[1], 0, 1, UINT32_MAX);
    x = number(argv[2], 10, INT32_MIN, INT32_MAX - 1);
    y = number(argv[3], 10, INT32_MIN, INT32_MAX - 1);
    duration_ns = (argc >= 5 ? number(argv[4], 10, 1, 120) : 10) * 1000000000LL;
    if (argc >= 6) {
        char *end;
        scale = strtod(argv[5], &end);
        if (*end || !(scale >= 0.5 && scale <= 4))
            return 2;
    }
    if (setrlimit(RLIMIT_CORE, &(struct rlimit){0, 0}))
        return 1;
    signal(SIGINT, stop);
    signal(SIGTERM, stop);
    int screen;
    xc = xcb_connect(NULL, &screen);
    if (xcb_connection_has_error(xc)) {
        fprintf(stderr, "No XWayland connection for target checks.\n");
        return 1;
    }
    xcb_screen_iterator_t it = xcb_setup_roots_iterator(xcb_get_setup(xc));
    while (screen-- && it.rem)
        xcb_screen_next(&it);
    if (!it.rem)
        return 1;
    root = it.data->root;
    active = atom("_NET_ACTIVE_WINDOW");
    name = atom("_NET_WM_NAME");
    if (!name)
        name = XCB_ATOM_WM_NAME;
    uint32_t mask = XCB_EVENT_MASK_STRUCTURE_NOTIFY | XCB_EVENT_MASK_VISIBILITY_CHANGE;
    xcb_change_window_attributes(xc, win, XCB_CW_EVENT_MASK, &mask);
    if (!allowed())
        return 1;
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) {
        fprintf(stderr, "Wayland connection unavailable.\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(display);
    wl_registry_add_listener(reg, &registry_events, NULL);
    if (wl_display_roundtrip(display) < 0 || !cast) {
        fprintf(stderr, "KWin did not expose zkde_screencast_unstable_v1 v3+ to this client; stopping.\n");
        return 1;
    }
    pw_init(NULL, NULL);
    loop = pw_loop_new(NULL);
    if (!loop || !allowed())
        return 1;
    pw_loop_enter(loop);
    struct zkde_screencast_stream_unstable_v1 *feed = zkde_screencast_unstable_v1_stream_region(
        cast, x, y, 1, 1, wl_fixed_from_int(1), ZKDE_SCREENCAST_UNSTABLE_V1_POINTER_HIDDEN);
    if (!feed)
        return 1;
    zkde_screencast_stream_unstable_v1_add_listener(feed, &feed_events, NULL);
    deadline_ns = now_ns() + 10000000000LL; // Allow 10 s to receive the first valid pixel.
    struct pollfd fd[] = {{wl_display_get_fd(display), POLLIN, 0},
                          {pw_loop_get_fd(loop), POLLIN, 0},
                          {xcb_get_file_descriptor(xc), POLLIN, 0}};
    while (!stopping && !interrupted) {
        int64_t remaining = deadline_ns - now_ns();
        if (remaining <= 0)
            break;
        if (wl_display_flush(display) < 0 && errno != EAGAIN) {
            fail("Wayland flush failed.");
            break;
        }
        int timeout_ms = (remaining + 999999) / 1000000;
        int n = poll(fd, 3, timeout_ms < 25 ? timeout_ms : 25);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0 || ((fd[0].revents | fd[1].revents | fd[2].revents) & (POLLHUP | POLLERR | POLLNVAL))) {
            fail("Session connection lost.");
            break;
        }
        if ((fd[0].revents & POLLIN) && wl_display_dispatch(display) < 0) {
            fail("KWin disconnected or denied capture.");
            break;
        }
        if (stopping || !allowed())
            break;
        if (!stream && (serial || node != PW_ID_ANY))
            connect_node();
        if (!stopping && pw_loop_iterate(loop, 0) < 0)
            fail("PipeWire loop failed.");
    }
    if (!stopping && !interrupted && allowed()) {
        if (!start_ns)
            fail("No usable 1x1 frames received within 10 seconds.");
        else
            fprintf(stderr, "KW_TIMING %" PRId64 " %" PRId64 "\n", start_ns, now_ns());
    }
    stopping = true;
    if (stream)
        pw_stream_destroy(stream);
    explicit_bzero(previous, sizeof(previous));
    zkde_screencast_stream_unstable_v1_close(feed);
    zkde_screencast_unstable_v1_destroy(cast);
    wl_registry_destroy(reg);
    wl_display_flush(display);
    wl_display_disconnect(display);
    pw_loop_leave(loop);
    pw_loop_destroy(loop);
    pw_deinit();
    xcb_disconnect(xc);
    return interrupted ? 1 : rc;
}
