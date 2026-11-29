PREFIX ?= /usr/local
DESTDIR ?=
RELEASE ?=
DESTINATION ?=
MAGUMU_PROFILE ?= release
PYTHON ?= python3
ROOT := $(dir $(abspath $(lastword $(MAKEFILE_LIST))))
export PREFIX DESTDIR RELEASE DESTINATION MAGUMU_PROFILE

.PHONY: install uninstall package

install:
	@set -eu; \
	if [ -n "$$RELEASE" ]; then \
		"$(PYTHON)" "$(ROOT)app/install.py" install \
			--prefix "$$PREFIX" --destdir "$$DESTDIR" \
			--release "$$RELEASE"; \
	else \
		stage=$$(mktemp -d); \
		trap 'rm -rf "$$stage"' EXIT; \
		sh "$(ROOT)app/package.sh" "$$stage/release"; \
		"$(PYTHON)" "$(ROOT)app/install.py" install \
			--prefix "$$PREFIX" --destdir "$$DESTDIR" \
			--release "$$stage/release"; \
	fi

uninstall:
	@"$(PYTHON)" "$(ROOT)app/install.py" uninstall \
		--prefix "$$PREFIX" --destdir "$$DESTDIR"

package:
	@test -n "$$DESTINATION" || { echo '请设置 DESTINATION' >&2; exit 2; }
	@sh "$(ROOT)app/package.sh" "$$DESTINATION"
