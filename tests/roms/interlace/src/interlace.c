// interlace.z64: Starfruit's interlace test ROM (MIT). A 640x480 interlaced, 16-bit framebuffer
// without filters: every even line Paper, every odd line Ink, a Seed bar at the top left and a
// label in a Paper box. Each field shows one parity of lines, so the TV picture alternates field
// by field. It logs the VI_V_CURRENT field bit for the first 8 fields through ISViewer
// ("field N: B"), then "interlace: main loop".

#include <libdragon.h>

#define VI_V_CURRENT ((volatile uint32_t *)0xA4400010)

static uint32_t rgb(int r, int g, int b) { return graphics_make_color(r, g, b, 255); }

int main(void) {
    debug_init(DEBUG_FEATURE_LOG_EMU);
    display_init(RESOLUTION_640x480, DEPTH_16_BPP, 2, GAMMA_NONE, FILTERS_DISABLED);

    const uint32_t paper = rgb(0xF4, 0xEF, 0xE3);
    const uint32_t ink = rgb(0x1A, 0x1A, 0x1A);
    const uint32_t seed = rgb(0xC8, 0x32, 0x2A);

    // The field bit, sampled at the start of 8 fields in a row.
    for (int i = 0; i < 8; i++) {
        // Past the middle of a field, then at the start of the next one.
        while (*VI_V_CURRENT < 100) {}
        while (*VI_V_CURRENT >= 4) {}
        debugf("field %d: %lu\n", i, (unsigned long)(*VI_V_CURRENT & 1));
    }
    debugf("interlace: main loop\n");
    uint32_t frame = 0;
    while (1) {
        surface_t *disp = display_get();
        for (int y = 0; y < 480; y++) {
            graphics_draw_box(disp, 0, y, 640, 1, (y & 1) ? ink : paper);
        }
        graphics_draw_box(disp, 16, 16, 128, 32, seed);
        graphics_draw_box(disp, 240, 216, 160, 48, paper);
        graphics_set_color(ink, paper);
        graphics_draw_text(disp, 256, 224, "INTERLACE");
        char line[32];
        snprintf(line, sizeof line, "frame %lu", (unsigned long)frame++);
        graphics_draw_text(disp, 256, 240, line);
        display_show(disp);
    }
}
