# AuraArc RPM spec. Sources are staged by build_linux_packages.sh into
# rpmbuild SOURCES (prebuilt binary + desktop file + icon).
Name:           auraarc
Version:        %{_aura_version}
Release:        1%{?dist}
Summary:        Archive manager for .aura, 7z, zip, tar and more
License:        LicenseRef-AuraArc
URL:            https://github.com/ByteBudda/auraarc
BuildArch:      x86_64
ExclusiveArch:  x86_64

%description
AuraArc is a fast archive manager built around the .aura format (HYBR
codec, optional ML-KEM-768 post-quantum encryption and deduplication),
with read/write support for 7z, zip and the tar family.

%prep
true

%build

%install
install -Dm755 %{_sourcedir}/auraarc %{buildroot}%{_bindir}/auraarc
install -Dm644 %{_sourcedir}/auraarc.desktop %{buildroot}%{_datadir}/applications/auraarc.desktop
install -Dm644 %{_sourcedir}/auraarc.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/auraarc.png
install -Dm644 %{_sourcedir}/io.github.bytebudda.auraarc.metainfo.xml %{buildroot}%{_datadir}/metainfo/io.github.bytebudda.auraarc.metainfo.xml
install -Dm644 %{_sourcedir}/License.md %{buildroot}%{_datadir}/doc/%{name}/License.md || true

%files
%{_bindir}/auraarc
%{_datadir}/doc/%{name}/License.md
%{_datadir}/applications/auraarc.desktop
%{_datadir}/icons/hicolor/256x256/apps/auraarc.png
%{_datadir}/metainfo/io.github.bytebudda.auraarc.metainfo.xml

%changelog
* Sun Dec 13 2026 Bytebudda <bytebudda@localhost> - 0.3.1-1
- Initial RPM package (prebuilt GPUI binary).
