# aifina_client

A new Flutter project.

## Getting Started

This project is a starting point for a Flutter application.

A few resources to get you started if this is your first Flutter project:

- [Learn Flutter](https://docs.flutter.dev/get-started/learn-flutter)
- [Write your first Flutter app](https://docs.flutter.dev/get-started/codelab)
- [Flutter learning resources](https://docs.flutter.dev/reference/learning-resources)

For help getting started with Flutter development, view the
[online documentation](https://docs.flutter.dev/), which offers tutorials,
samples, guidance on mobile development, and a full API reference.

## Linux Desktop System Dependencies (Ubuntu 26.04 LTS `resolute`)

| Packages | Required by |
|---|---|
| `pkg-config`, `libgtk-3-dev`, `libx11-dev`, `libxi-dev`, `clang`, `cmake`, `ninja-build` | Flutter Linux desktop runner & `cnativeapi` native assets (`flutter test` / `flutter run -d linux`) |
| `libsoup-3.0-dev`, `libsecret-1-dev` | `telosnex_inappwebview_linux` (`wpe-webkit-2.0.pc` and secret-service build-time pkg-config dependencies) |
| `glib-networking`, `gstreamer1.0-gl`, `gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-good`, `libenchant-2-2`, `libevdev2`, `libgstreamer-gl1.0-0`, `libgstreamer-plugins-base1.0-0`, `libgudev-1.0-0`, `libhyphen0`, `libinput10`, `libmtdev1t64`, `liborc-0.4-0t64`, `libsoup-3.0-0`, `libwacom9`, `libwebpdemux2`, `libwebpmux3`, `xdg-dbus-proxy` | `telosnex_inappwebview_linux` pinned WPE SDK (`ubuntu-26.04-x64`) runtime libraries |

Install all in one command on Ubuntu 26.04:

```bash
sudo apt-get install -y --no-install-recommends \
  pkg-config libgtk-3-dev libx11-dev libxi-dev clang cmake ninja-build libsoup-3.0-dev libsecret-1-dev \
  glib-networking gstreamer1.0-gl gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  libenchant-2-2 libevdev2 libgstreamer-gl1.0-0 libgstreamer-plugins-base1.0-0 \
  libgudev-1.0-0 libhyphen0 libinput10 libmtdev1t64 liborc-0.4-0t64 \
  libsoup-3.0-0 libwacom9 libwebpdemux2 libwebpmux3 xdg-dbus-proxy
```
