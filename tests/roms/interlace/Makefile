ROMNAME := interlace
BUILD_DIR = build

include $(N64_INST)/include/n64.mk

all: $(ROMNAME).z64
.PHONY: all

OBJS := $(BUILD_DIR)/src/interlace.o

$(BUILD_DIR)/$(ROMNAME).elf: $(OBJS)

$(ROMNAME).z64: N64_ROM_TITLE = "STARFRUIT INTERLACE"

clean:
	$(RM) -r $(BUILD_DIR) *.z64
.PHONY: clean
