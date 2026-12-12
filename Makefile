# Glanz - build and install.  `make && sudo make install`
#
# Variables: PREFIX (/usr/local), LIBEXECDIR ($(PREFIX)/libexec; Arch uses $(PREFIX)/lib),
#            DESTDIR (staging root for packagers), CARGO (cargo).
# The polkit policy and the systemd unit get the real helper path substituted at install time.

PREFIX      ?= /usr/local
BINDIR      ?= $(PREFIX)/bin
LIBEXECDIR  ?= $(PREFIX)/libexec
DATADIR     ?= $(PREFIX)/share
SYSTEMDDIR  ?= $(shell pkg-config --variable=systemdsystemunitdir systemd 2>/dev/null || echo /usr/lib/systemd/system)
POLKITDIR   ?= /usr/share/polkit-1/actions
CARGO       ?= cargo

APP_ID   := io.github.Pranav_P_S.Glanz
POLICY   := io.github.pranav-p-s.glanz.policy
HELPER   := $(LIBEXECDIR)/glanz/glanz-helper
RELEASE  := target/release

.PHONY: all build test lint fmt run probe install install-helper uninstall clean deb rpm

all: build

build:
	$(CARGO) build --release --locked

test:
	$(CARGO) test --locked

lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --all-targets --locked -- -D warnings

fmt:
	$(CARGO) fmt --all

run:
	$(CARGO) run --release

probe:
	$(CARGO) run --release -- --probe

# Everything: app, desktop entry, icon, metainfo, and the privileged helper.
install: install-helper
	install -Dm755 $(RELEASE)/glanz $(DESTDIR)$(BINDIR)/glanz
	install -Dm644 data/$(APP_ID).desktop $(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop
	install -Dm644 data/$(APP_ID).metainfo.xml $(DESTDIR)$(DATADIR)/metainfo/$(APP_ID).metainfo.xml
	install -Dm644 data/icons/hicolor/scalable/apps/$(APP_ID).svg $(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg
	-[ -z "$(DESTDIR)" ] && gtk-update-icon-cache -q -t $(DATADIR)/icons/hicolor 2>/dev/null; true

# Helper + polkit policy + restore unit (battery charge limits survive reboots, one password prompt).
install-helper:
	install -Dm755 $(RELEASE)/glanz-helper $(DESTDIR)$(HELPER)
	install -d $(DESTDIR)$(POLKITDIR) $(DESTDIR)$(SYSTEMDDIR)
	sed 's#/usr/libexec/glanz/glanz-helper#$(HELPER)#' data/polkit/$(POLICY) > $(DESTDIR)$(POLKITDIR)/$(POLICY)
	chmod 644 $(DESTDIR)$(POLKITDIR)/$(POLICY)
	sed 's#/usr/libexec/glanz/glanz-helper#$(HELPER)#' data/systemd/glanz-restore.service > $(DESTDIR)$(SYSTEMDDIR)/glanz-restore.service
	chmod 644 $(DESTDIR)$(SYSTEMDDIR)/glanz-restore.service
	-[ -z "$(DESTDIR)" ] && command -v systemctl >/dev/null && systemctl daemon-reload && systemctl enable glanz-restore.service; true

uninstall:
	-[ -z "$(DESTDIR)" ] && command -v systemctl >/dev/null && systemctl disable glanz-restore.service; true
	rm -f $(DESTDIR)$(BINDIR)/glanz $(DESTDIR)$(HELPER)
	-rmdir $(DESTDIR)$(LIBEXECDIR)/glanz 2>/dev/null; true
	rm -f $(DESTDIR)$(POLKITDIR)/$(POLICY) $(DESTDIR)$(SYSTEMDDIR)/glanz-restore.service
	rm -f $(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop $(DESTDIR)$(DATADIR)/metainfo/$(APP_ID).metainfo.xml
	rm -f $(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg
	@echo "Saved charge settings stay in /etc/glanz (remove that folder to forget them)."

# Packages (need `cargo install cargo-deb cargo-generate-rpm`)
deb: build
	$(CARGO) deb -p glanz --no-build

rpm: build
	$(CARGO) generate-rpm -p crates/glanz

clean:
	$(CARGO) clean
