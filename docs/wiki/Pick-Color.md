# Pick Color

`niri msg pick-color` starts an interactive screen color picker. Move the pointer over a color and left-click to select it. The live magnifier shows the sampled pixel and its hexadecimal value; use the scroll wheel to zoom in or out. Right-click or Escape cancels.

When started through `niri msg pick-color`, the selected color is returned by IPC and copied to the Wayland clipboard as `#rrggbb`. Screenshot portal pick-color requests use the same magnifier but return the color through the portal response without changing the clipboard.

The picker samples the output under the pointer. It follows live content and is unavailable while the session is locked or the screenshot selection UI is open.
