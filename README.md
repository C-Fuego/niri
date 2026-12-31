# Niri Spicy

## Differences from [Niri 26.12](https://github.com/niri-wm/niri/tree/v26.12)

- **[Vulkan renderer](docs/wiki/Configuration:-Debug-Options.md#vulkan-renderer)** — Enable `vulkan-renderer` in the `debug` block to render the desktop with Vulkan instead of OpenGL ES. This includes blur, custom shaders, screenshots and screencasting.
- **[HDR](docs/wiki/Configuration:-Outputs.md#hdr)** — Enable HDR per display, switch automatically for fullscreen HDR content, and adjust SDR white and peak brightness.
- **Frame timing** — Explicit GPU synchronization, Wayland FIFO and commit timing, plus asynchronous frame fence waits on NVIDIA.
- **[Tearing control](docs/wiki/Configuration:-Outputs.md#allow-tearing)** — Choose which tearing requests each display honors. By default, Niri honors requests only from the focused fullscreen window.
- **[Window minimization](docs/wiki/Minimized-Windows.md)** — Minimize with `Mod+Alt+H`. Click a thumbnail to restore a window, or press `Mod+Alt+Shift+H` to restore the most recently minimized one.

## Install on Arch Linux

```sh
sudo pacman -S --needed base-devel git
git clone https://github.com/ColdLemonTea/niri-spicy.git
cd niri-spicy/packaging/arch
makepkg -si
```

The [PKGBUILD](packaging/arch/PKGBUILD) fetches matching revisions of Niri and [Smithay Spicy](https://github.com/ColdLemonTea/smithay-spicy). When prompted, confirm replacing `niri` with `niri-spicy-git`.

Log out and select **Niri** at the login screen, or run `niri-session` from a TTY.
