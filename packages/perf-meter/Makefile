# Independent build: intentionally ignore ambient compiler and linker flags.
OUT ?= /tmp/magumu-perf-meter-build-20261212
PYTHON ?= python3
override export LC_ALL := C
.PHONY: all check verify disassemble
all:
	$(PYTHON) build.py --out "$(OUT)"
verify: all
	"$(OUT)/perf-meter" verify
disassemble: all
	$(PYTHON) selftest.py --out "$(OUT)" --disassemble-only
check: all
	$(PYTHON) selftest.py --out "$(OUT)"
