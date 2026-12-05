# Minimized Windows

A minimized window stays in its workspace and column as an in-place placeholder. It is hidden from the normal layout, but remains represented by a cell in the Grid Overview. Restoring it puts it back in that same position.

## Minimizing

```kdl
binds {
    Mod+Alt+H { minimize-window; }
    Mod+Alt+Shift+H { unminimize-window; }
}
```

`minimize-window` minimizes the focused window. `unminimize-window` restores the most recently minimized window; use `niri msg action unminimize-window --id <id>` to restore a specific one. `toggle-window-minimized` minimizes a normal window or restores a minimized one.

When a minimized window is in the Grid Overview, its placeholder has a cell of its own. Activating that cell restores it in place. Pressing the minimize shortcut on the selected minimized cell also restores it without closing the Grid Overview.

## Restoring

- **Grid Overview:** open it with Mod tap, then select the minimized cell. The preview is live while the grid is open.
- **Taskbar:** minimized windows are reported through `wlr-foreign-toplevel-management`; activating one restores and focuses it.
- **Keybind or IPC:** use `unminimize-window`, optionally with `--id`.

`niri msg windows` reports `is_minimized: true` while the window remains associated with its workspace.

## Windows minimizing themselves

Clients can request minimization with `xdg_toplevel.set_minimized`. This can be undesirable for fullscreen games under Wine or Proton, which may minimize themselves when they lose focus.

Use the `block-minimize` window rule to ignore only the client's own request:

```kdl
window-rule {
    match app-id=r#"^game\.exe$"#
    block-minimize true
}
```

Keybinds, IPC, and taskbar requests still minimize or restore the window normally. The separate `open-minimized` rule starts a new window minimized.

## Configuration migration

The on-screen minimized thumbnail strip has been removed. The old `minimized-windows { ... }` configuration block is accepted for one compatibility cycle, but its settings are ignored and a warning is logged. Remove that block from your config; minimized windows are now restored from the Grid Overview, taskbar, keybind, or IPC.
