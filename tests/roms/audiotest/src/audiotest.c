// audiotest.z64: Starfruit's audio golden (MIT). It plays a known stream through the AI with
// libdragon's audio subsystem, forever, using the CPU only (no RSP or RDP): stereo frame n has
// left = (n * 1021) mod 65536 and right = its complement (a sawtooth and its mirror), so the
// harness can check every sample the AI plays, in order, and that none is lost or repeated.
// It logs "audiotest: <rate> Hz, <length> frames a buffer" once through ISViewer, and shows a
// counter of the buffers written on screen.

#include <libdragon.h>

int main(void) {
    debug_init(DEBUG_FEATURE_LOG_EMU);
    display_init(RESOLUTION_320x240, DEPTH_16_BPP, 2, GAMMA_NONE, FILTERS_RESAMPLE);
    audio_init(32000, 4);
    debugf("audiotest: %d Hz, %d frames a buffer\n", audio_get_frequency(), audio_get_buffer_length());

    const uint32_t paper = graphics_make_color(0xF4, 0xEF, 0xE3, 255);
    const uint32_t ink = graphics_make_color(0x1A, 0x1A, 0x1A, 255);
    uint32_t n = 0, buffers = 0;
    while (1) {
        while (audio_can_write()) {
            short *buf = audio_write_begin();
            int len = audio_get_buffer_length();
            for (int i = 0; i < len; i++, n++) {
                uint16_t v = (uint16_t)(n * 1021u);
                buf[2 * i] = (short)v;
                buf[2 * i + 1] = (short)~v;
            }
            audio_write_end();
            buffers++;
        }
        surface_t *disp = display_try_get();
        if (disp) {
            graphics_fill_screen(disp, paper);
            graphics_set_color(ink, paper);
            char line[40];
            snprintf(line, sizeof line, "audio buffers %lu", (unsigned long)buffers);
            graphics_draw_text(disp, 100, 116, line);
            display_show(disp);
        }
    }
}
