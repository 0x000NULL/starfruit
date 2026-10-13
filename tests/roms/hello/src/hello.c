// hello.z64: Starfruit's app golden (MIT). It draws with the CPU only (no RSP or RDP), so it runs
// as soon as the VR4300, the VI and the boot do: Paper background, Ink text, five Seed points.
// It logs "hello: main loop" once through the emulator log (ISViewer), then redraws forever.

#include <libdragon.h>

static uint32_t rgb(int r, int g, int b) { return graphics_make_color(r, g, b, 255); }

int main(void) {
    debug_init(DEBUG_FEATURE_LOG_EMU);
    display_init(RESOLUTION_320x240, DEPTH_16_BPP, 2, GAMMA_NONE, FILTERS_RESAMPLE);

    const uint32_t paper = rgb(0xF4, 0xEF, 0xE3);
    const uint32_t ink = rgb(0x1A, 0x1A, 0x1A);
    const uint32_t seed = rgb(0xC8, 0x32, 0x2A);
    // Five seed points around the centre, 3x3 pixels each.
    static const int seeds[5][2] = {{160, 96}, {178, 110}, {171, 131}, {149, 131}, {142, 110}};

    debugf("hello: main loop\n");
    uint32_t frame = 0;
    while (1) {
        surface_t *disp = display_get();
        graphics_fill_screen(disp, paper);
        graphics_set_color(ink, paper);
        graphics_draw_text(disp, 124, 60, "STARFRUIT");
        graphics_draw_text(disp, 112, 160, "hello, N64");
        for (int i = 0; i < 5; i++) {
            graphics_draw_box(disp, seeds[i][0] - 1, seeds[i][1] - 1, 3, 3, seed);
        }
        char line[32];
        snprintf(line, sizeof line, "frame %lu", (unsigned long)frame++);
        graphics_draw_text(disp, 124, 200, line);
        display_show(disp);
    }
}
