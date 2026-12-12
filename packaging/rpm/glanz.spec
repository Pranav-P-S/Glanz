# Fedora / openSUSE / RHEL spec (e.g. for COPR). Needs network access for crates at build time.
Name:           glanz
Version:        0.2.0
Release:        1%{?dist}
Summary:        A light, smooth hardware monitor for Linux
License:        MIT
URL:            https://github.com/Pranav-P-S/Glanz
Source0:        %{url}/archive/refs/tags/v%{version}.tar.gz

BuildRequires:  cargo >= 1.95
BuildRequires:  rust >= 1.95
BuildRequires:  make
BuildRequires:  systemd-rpm-macros
Requires:       polkit
Requires:       mesa-libGL
Requires:       libxkbcommon
Recommends:     power-profiles-daemon
Recommends:     upower
Recommends:     hwdata

%description
Glanz shows CPU, GPU (NVIDIA, AMD, Intel), NPU, memory, storage, network, sensors and battery at a
glance. It detects the hardware at start-up, only shows what is there, and can set battery charge
limits, power profiles and the keyboard backlight through polkit.

%prep
%autosetup -n Glanz-%{version}

%build
cargo build --release --locked

%check
cargo test --locked

%install
make install DESTDIR=%{buildroot} PREFIX=%{_prefix} LIBEXECDIR=%{_libexecdir} SYSTEMDDIR=%{_unitdir}

%post
%systemd_post glanz-restore.service
systemctl enable glanz-restore.service >/dev/null 2>&1 || :

%preun
%systemd_preun glanz-restore.service

%postun
%systemd_postun glanz-restore.service

%files
%license LICENSE
%doc README.md
%{_bindir}/glanz
%{_libexecdir}/glanz/glanz-helper
%{_datadir}/polkit-1/actions/io.github.pranav-p-s.glanz.policy
%{_unitdir}/glanz-restore.service
%{_datadir}/applications/io.github.Pranav_P_S.Glanz.desktop
%{_datadir}/metainfo/io.github.Pranav_P_S.Glanz.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.Pranav_P_S.Glanz.svg

%changelog
* Sat Dec 12 2026 Pranav P S - 0.2.0-1
- Rust rewrite with hardware auto-detection
