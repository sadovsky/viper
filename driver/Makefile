# viper sound driver build.
#   make            -> build/driver.bin build/driver.sym build/smoke.nsf
#   make size       -> report driver code size against the 1 KB target
CA65 ?= ca65
LD65 ?= ld65
PY   ?= python3

B := build
DRIVER_OBJS := $(B)/driver.o
SMOKE_OBJS  := $(B)/driver.o $(B)/smoke.o

.PHONY: all size clean tables samples

all: $(B)/driver.bin $(B)/driver.sym $(B)/smoke.nsf size

$(B):
	mkdir -p $(B)

period_table.inc: tools/mktables.py
	$(PY) tools/mktables.py $@

samples/kick.dmc samples/snare.dmc samples/hat.dmc: tools/mkdmc.py
	$(PY) tools/mkdmc.py samples

$(B)/driver.o: driver.s period_table.inc | $(B)
	$(CA65) -g -o $@ $<

$(B)/smoke.o: smoke.s samples/kick.dmc samples/snare.dmc | $(B)
	$(CA65) -g -o $@ $<

# driver.bin + driver.sym come from the same link: the sym file is ld65's
# VICE label output (`al <hex addr> .<name>`), which is what viper reads.
$(B)/driver.bin $(B)/driver.sym: $(DRIVER_OBJS) driver.cfg
	$(LD65) -C driver.cfg -o $(B)/driver.bin -Ln $(B)/driver.sym $(DRIVER_OBJS)

$(B)/smoke.nsf: $(SMOKE_OBJS) nsf.cfg
	$(LD65) -C nsf.cfg -o $@ $(SMOKE_OBJS)

size: $(B)/driver.bin
	@s=$$(stat -c %s $(B)/driver.bin); \
	 if [ $$s -le 1024 ]; then echo "driver.bin: $$s bytes (target <= 1024)"; \
	 else echo "driver.bin: $$s bytes — OVER the 1 KB target"; fi

clean:
	rm -rf $(B)
