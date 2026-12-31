# Convenience wrapper around cargo for installing a session. `make install` as root (or with
# DESTDIR/PREFIX) puts uwc, uwc-session and the display-manager entry in place.
PREFIX ?= /usr/local
DATADIR ?= $(PREFIX)/share
CARGO ?= cargo

all:
	UWC_COMMIT=$$(git rev-parse --short HEAD 2>/dev/null) $(CARGO) build --release

check:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets -- -D warnings
	$(CARGO) test

# What CI does: also drawing and real programs in Xvfb, and a real session in a virtual machine (what to install is at
# the top of the scripts; what is missing is skipped).
check-all: check
	$(CARGO) build --bins --examples
	python3 tests/nested.py
	python3 tests/real.py
	python3 tests/vm.py

install:
	test -x target/release/uwc || { echo "run 'make' first (as your user, not root)"; exit 1; }
	mkdir -p $(DESTDIR)$(PREFIX)/bin $(DESTDIR)$(DATADIR)/wayland-sessions $(DESTDIR)$(DATADIR)/xdg-desktop-portal $(DESTDIR)$(DATADIR)/uwc \
		$(DESTDIR)$(PREFIX)/lib/systemd/user
	install -m 755 target/release/uwc $(DESTDIR)$(PREFIX)/bin/uwc
	sed 's|@PREFIX@|$(PREFIX)|g' uwc-session > $(DESTDIR)$(PREFIX)/bin/uwc-session
	chmod 755 $(DESTDIR)$(PREFIX)/bin/uwc-session
	sed 's|@PREFIX@|$(PREFIX)|g' uwc.desktop > $(DESTDIR)$(DATADIR)/wayland-sessions/uwc.desktop
	chmod 644 $(DESTDIR)$(DATADIR)/wayland-sessions/uwc.desktop
	sed 's|@PREFIX@|$(PREFIX)|g' uwc-session.service > $(DESTDIR)$(PREFIX)/lib/systemd/user/uwc-session.service
	chmod 644 $(DESTDIR)$(PREFIX)/lib/systemd/user/uwc-session.service
	install -m 644 uwc-session-end.target $(DESTDIR)$(PREFIX)/lib/systemd/user/uwc-session-end.target
	install -m 644 uwc-portals.conf $(DESTDIR)$(DATADIR)/xdg-desktop-portal/uwc-portals.conf
	install -m 644 config.def.kdl $(DESTDIR)$(DATADIR)/uwc/config.def.kdl
	install -D -m 644 uwc.svg $(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/uwc.svg
	cp -r shaders themes $(DESTDIR)$(DATADIR)/uwc/
	mkdir -p $(DESTDIR)$(DATADIR)/bash-completion/completions $(DESTDIR)$(DATADIR)/zsh/site-functions \
		$(DESTDIR)$(DATADIR)/fish/vendor_completions.d
	target/release/uwc completions bash > $(DESTDIR)$(DATADIR)/bash-completion/completions/uwc
	target/release/uwc completions zsh > $(DESTDIR)$(DATADIR)/zsh/site-functions/_uwc
	target/release/uwc completions fish > $(DESTDIR)$(DATADIR)/fish/vendor_completions.d/uwc.fish
	chmod 644 $(DESTDIR)$(DATADIR)/bash-completion/completions/uwc $(DESTDIR)$(DATADIR)/zsh/site-functions/_uwc \
		$(DESTDIR)$(DATADIR)/fish/vendor_completions.d/uwc.fish

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/uwc $(DESTDIR)$(PREFIX)/bin/uwc-session \
		$(DESTDIR)$(PREFIX)/lib/systemd/user/uwc-session.service \
		$(DESTDIR)$(PREFIX)/lib/systemd/user/uwc-session-end.target \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/uwc.svg \
		$(DESTDIR)$(DATADIR)/wayland-sessions/uwc.desktop $(DESTDIR)$(DATADIR)/xdg-desktop-portal/uwc-portals.conf \
		$(DESTDIR)$(DATADIR)/bash-completion/completions/uwc $(DESTDIR)$(DATADIR)/zsh/site-functions/_uwc \
		$(DESTDIR)$(DATADIR)/fish/vendor_completions.d/uwc.fish
	rm -rf $(DESTDIR)$(DATADIR)/uwc

.PHONY: all check check-all install uninstall
