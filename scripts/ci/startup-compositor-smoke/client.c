#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

#define WIDTH 640
#define HEIGHT 480
#define SIZE (WIDTH * HEIGHT * 4)

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static int configured;

static void global(void *data, struct wl_registry *r, uint32_t name,
                   const char *interface, uint32_t version)
{
    (void)data;
    (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(r, name, &wl_compositor_interface, 1);
    if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    if (!strcmp(interface, "xdg_wm_base"))
        wm = wl_registry_bind(r, name, &xdg_wm_base_interface, 1);
}

static void removed(void *data, struct wl_registry *r, uint32_t name)
{
    (void)data;
    (void)r;
    (void)name;
}

static void ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
    (void)data;
    xdg_wm_base_pong(base, serial);
}

static void configure(void *data, struct xdg_surface *surface, uint32_t serial)
{
    (void)data;
    xdg_surface_ack_configure(surface, serial);
    configured = 1;
}

static void toplevel_configure(void *data, struct xdg_toplevel *top,
                               int32_t width, int32_t height, struct wl_array *states)
{
    (void)data;
    (void)top;
    (void)width;
    (void)height;
    (void)states;
}

static void toplevel_close(void *data, struct xdg_toplevel *top)
{
    (void)data;
    (void)top;
    _Exit(4);
}

static const struct wl_registry_listener registry_listener = {global, removed};
static const struct xdg_surface_listener surface_listener = {configure};
static const struct xdg_wm_base_listener base_listener = {ping};
static const struct xdg_toplevel_listener top_listener = {
    .configure = toplevel_configure,
    .close = toplevel_close,
};

static struct wl_buffer *buffer(int useful)
{
    const uint32_t colors[2][2] = {{0x173b73, 0xd04e26}, {0x3e9c62, 0xb82a83}};
    int fd = memfd_create("startup-smoke", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, SIZE))
        _Exit(3);
    uint32_t *pixels = mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        _Exit(3);
    memset(pixels, 0, SIZE);
    if (useful)
        for (int y = 0; y < 16; y++)
            for (int x = 0; x < 16; x++)
                pixels[(256 + y) * WIDTH + 384 + x] = colors[y / 8][x / 8];
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, SIZE);
    struct wl_buffer *result = wl_shm_pool_create_buffer(pool, 0, WIDTH, HEIGHT,
                                                         4 * WIDTH, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    munmap(pixels, SIZE);
    close(fd);
    return result;
}

static void paint(struct wl_surface *surface, int useful)
{
    wl_surface_attach(surface, buffer(useful), 0, 0);
    wl_surface_damage(surface, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(surface);
}

int main(int argc, char **argv)
{
    if (argc != 2 || (strcmp(argv[1], "owner") && strcmp(argv[1], "foreign")))
        return 2;
    if (getchar() != 'G')
        return 2;
    struct wl_display *display = wl_display_connect(NULL);
    if (!display)
        return 3;
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !wm || !compositor || !shm)
        return 3;
    xdg_wm_base_add_listener(wm, &base_listener, NULL);
    struct wl_surface *surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(wm, surface);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_surface_add_listener(xdg, &surface_listener, NULL);
    xdg_toplevel_add_listener(top, &top_listener, NULL);
    xdg_toplevel_set_fullscreen(top, NULL);
    wl_surface_commit(surface);
    while (!configured)
        if (wl_display_dispatch(display) < 0)
            return 3;
    struct wl_region *region = wl_compositor_create_region(compositor);
    wl_region_add(region, 0, 0, WIDTH, HEIGHT);
    wl_surface_set_opaque_region(surface, region);
    wl_region_destroy(region);
    paint(surface, !strcmp(argv[1], "foreign"));
    if (wl_display_roundtrip(display) < 0)
        return 3;
    for (;;) {
        int command = getchar();
        if (command == 'P')
            paint(surface, 1);
        else if (command == 'U') {
            wl_surface_attach(surface, NULL, 0, 0);
            wl_surface_commit(surface);
        } else if (command == 'Q' || command == EOF) {
            wl_display_disconnect(display);
            return 0;
        } else
            return 2;
        if (wl_display_roundtrip(display) < 0)
            return 3;
    }
}
