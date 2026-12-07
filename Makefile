PREFIX ?= /usr/local
DESTDIR ?=
RELEASE ?=
DESTINATION ?=
MAGUMU_PROFILE ?= release
PYTHON ?= python3
DRY_RUN ?= 0
ROOT := $(dir $(abspath $(lastword $(MAKEFILE_LIST))))
export PREFIX DESTDIR RELEASE DESTINATION MAGUMU_PROFILE

.PHONY: install uninstall package check dev sweep

dev sweep:
	@"$(PYTHON)" "$(ROOT)packages/app/dev_maintenance.py" $@ \
		$(if $(filter 1,$(DRY_RUN)),--dry-run,)

install:
	@set -eu; \
	if [ -n "$$RELEASE" ]; then \
		"$(PYTHON)" "$(ROOT)packages/app/install.py" install \
			--prefix "$$PREFIX" --destdir "$$DESTDIR" \
			--release "$$RELEASE"; \
	else \
		stage=$$(mktemp -d); \
		trap 'rm -rf "$$stage"' EXIT; \
		sh "$(ROOT)packages/app/package.sh" "$$stage/release"; \
		"$(PYTHON)" "$(ROOT)packages/app/install.py" install \
			--prefix "$$PREFIX" --destdir "$$DESTDIR" \
			--release "$$stage/release"; \
	fi

uninstall:
	@"$(PYTHON)" "$(ROOT)packages/app/install.py" uninstall \
		--prefix "$$PREFIX" --destdir "$$DESTDIR"

package:
	@test -n "$$DESTINATION" || { echo '请设置 DESTINATION' >&2; exit 2; }
	@sh "$(ROOT)packages/app/package.sh" "$$DESTINATION"

check:
	python3 "$(ROOT)scripts/check_line_length.py"
	python3 "$(ROOT)scripts/check_workspace_architecture.py"
	python3 "$(ROOT)app/tests/workspace_architecture.py"
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	ast-grep scan \
		--filter '^rust-component-inline-control-flow$$' \
		--error=rust-component-inline-control-flow \
		--report-style short
