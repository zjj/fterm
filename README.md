# fterm

English | [简体中文](README.zh-CN.md)

<img src="assets/fterm.png" alt="fterm app icon" width="128">

fterm is a terminal for macOS and Linux (native Wayland). It uses WarpUI for the interface and Alacritty for the terminal core. Organize shells and tmux sessions in local or SSH workspaces. No app sign-in, AI agents, cloud services, or telemetry.

![fterm on macOS with vertical tabs and three terminal panes for a dev server, tests, and logs](assets/app.png)

## Why fterm?

The `f` comes from Mary Shelley's *Frankenstein*, and `term` is short for *terminal*. The name is a nod to the novel: fterm stitches WarpUI's interface together with Alacritty's terminal core.

## Features

- **Vertical tabs**: Search, group, and drag tabs to reorder them in a collapsible sidebar. Click `+` to create a named tab.
- **Nested splits**: Each pane runs its own shell. Drag the dividers to resize panes.
- **Terminal search**: Search the active pane's screen contents and scrollback.
- **Background bells**: A dot marks an unread tab or its collapsed parent. Bring the tab to the foreground to clear it. Enable **Settings → Window → Notify when a background terminal rings** for one desktop notification per unread tab. Click the notification to return to that tab.
- **Experimental tmux mode**: Switch between sessions in the same window using fterm's own sidebar, tabs, and splits, without a nested tmux interface.
- **Local settings**: Click the gear at the bottom of the sidebar to choose a theme, monospace font, font size, line spacing, and startup shell. The clock beside it shows the local date and time (`YYYY-MM-DD HH:MM`). The app itself works offline.

## Keyboard hints: jump without the mouse

Press **`⌘⇧J`** on macOS or **`Ctrl+Shift+J`** on Linux to label visible workspaces, tabs, groups, tmux sessions, and split panes. Type the full label to activate its target without pressing Enter. In the example below, **`E`** focuses the test runner while **`B`** switches to the other terminal tab.

![The same fterm window with yellow keyboard hints A–C on sidebar rows and D–F on split panes](assets/keyboard-hints.png)

Use **Backspace** to undo the last letter, or press **Esc** or the shortcut again to exit. Hint keystrokes never reach the shell. To change the binding, open **Settings → Shortcuts → Show keyboard hints**.

## Workspaces

Click **New Workspace…** or `+` next to **Workspaces**, choose **Local** or **Remote (SSH)** and enter a name. For SSH, enter a host or SSH config alias. Leave user and port blank to use OpenSSH defaults. Use Tab to move between fields and Return to create.

Set **Working Directory** to choose where new terminals and tmux sessions start. Use an absolute path, `~`, or a path starting with `~/`; leave it blank for the target user's home directory. The folder button lets you browse on the local or remote host, and the saved directory appears next to the workspace name.

Right-click a workspace header or blank space inside its border for workspace details and management actions. Choose **Edit Workspace…** to change the name or default directory without affecting running terminals, SSH connections, or tmux sessions.

Choose **Delete Workspace** to remove an unused workspace. A disconnected SSH workspace can be removed without reconnecting. This deletes only its local configuration and restore records. Remote tmux sessions keep running, but recreating the workspace gives it a new socket and won't rediscover those sessions.

Right-click a workspace, terminal, or tmux session to move it up or down among its peers. A tmux session carries its own order while it exists, without changing its name; ordinary terminal order lasts for the current window.

Choose **New Terminal** or **New Terminal with Name…** from a workspace’s `+` menu. **Settings → Shell → Session Persistence** defaults to **Automatic**: fterm uses tmux on the target host when available, or a regular shell on that same host if tmux is missing. Choose **Disabled** for regular shells by default. Changing this setting does not affect running or saved sessions. New tabs and splits in an existing terminal keep its type.

Persistent tabs appear directly under the workspace. Select **Connect Persistent Terminals** to reconnect without adding a tab. Use **Advanced → New Plain Terminal** for a one-off regular shell or **Advanced → New tmux Session…** for a separate named session. Right-click a tab to create a group.

Switching keeps background terminals running. Each workspace has its own tmux socket, so session names can repeat even on the same host.

### Remote (SSH)

Creating or opening a remote workspace connects through system OpenSSH. It uses your SSH config, keys and agent. When input is needed, OpenSSH opens an authentication dialog. macOS includes a fallback dialog; on Linux install an SSH askpass helper and configure `SSH_ASKPASS` if necessary. Passwords and passphrases are not saved by fterm. Cancel and click the folder to retry.

Within a window, terminals, splits and tmux share the workspace connection. Remote tmux must be on the remote command path. Ordinary shells are not restored. Restarting fterm never connects over SSH until you open a remote workspace, even when a tmux session was active.

## tmux mode (experimental)

With tmux (3.8 recommended), quitting fterm or closing an app window leaves tasks running. Explicitly closing a tab or pane ends its processes. This is not a backup: recovery requires the original session and server to remain alive. Connected named sessions have their own `+` to create a tmux window.

On attach or reconnect, each pane restores up to 10,000 recent lines of scrollback retained by tmux, locally or over SSH. Scroll up, search, or copy as usual. Alternate-screen programs and failed history captures restore only the visible screen.

| tmux | In fterm |
| --- | --- |
| Session | A row in its workspace alongside ordinary terminals |
| Window | A tab under its session, such as `API (5 panes)`; simple single-window sessions occupy just one row |
| Pane | A split pane within a tab |

A tmux window named `Project :: API` appears as the `API` tab in the `Project` group. Only the first ` :: ` separator, with spaces on both sides, is recognized. Dragging a tab onto another group's header updates the tmux window name. On reconnect, fterm restores groups from those names.

`--tmux` creates or reuses a workspace for the original `fterm` socket, leaving the default tmux server alone:

```sh
fterm --tmux "Project A"
tmux -L fterm list-sessions
tmux -L fterm attach -t '=Project A'
```

Quitting fterm disconnects from tmux without ending its sessions. Local sessions reconnect on launch; remote sessions reconnect when you select their workspace. Missing sessions are not recreated. Local terminal tabs, groups, splits, and working directories are not restored across app launches. Your shell's own command history is unaffected.

## Build and run from source

Both platforms require Rust. The first build downloads Cargo dependencies.

- **macOS**: Requires the full Xcode installation and the Metal Toolchain.
- **Linux**: Requires a native Wayland session (no X11 or XWayland), an OpenGL driver that supports offscreen EGL contexts, and a Vulkan or OpenGL ES driver for WarpUI. Fonts are discovered through system Fontconfig. fterm uses the installed sans-serif and monospace fonts without requiring a separate `FONTCONFIG_FILE` setting. On Debian or Ubuntu, for example:

  ```sh
  sudo apt install build-essential cmake pkg-config libclang-dev libfontconfig1-dev \
    libfreetype-dev libwayland-dev libxkbcommon-dev libegl1 libgl1 \
    libgles2 libvulkan1 mesa-vulkan-drivers
  ```

  On Linux, fterm uses WarpUI's system clipboard integration, which requires compositor support for Wayland's `ext-data-control` or `wlr-data-control`.

From the repository root, run:

```sh
make
./target/debug/fterm
```

On Linux Wayland, launch with `./target/debug/fterm --borderless` to hide the native title bar without entering fullscreen. This applies to every window opened during that run. Compositor-drawn borders and focus highlights are still controlled by the compositor.

| Command | Purpose |
| --- | --- |
| `make test` | Run library tests |
| `make test-gui` | Run GUI tests for the current platform (requires a macOS graphical session or a native Wayland session) |
| `make release` | Build an optimized binary |
| `make bundle` | macOS: build the `.app` bundle and print its path |
| `make dmg` | macOS: create `target/fterm-<version>-macos-<arch>.dmg`; open it and drag fterm to Applications to install |
| `make signed-dmg` | macOS: create the same image and sign both the app and the DMG with Developer ID |
| `make tar.gz` | Linux: create `target/fterm-<version>-linux-<arch>.tar.gz` with the executable, documentation, and licenses |

To prepare a release, run `sh bump-version.sh 0.5.2` (replace `0.5.2` with the next version) and commit the resulting changes. The script updates the Cargo version, lockfile, and specification, and increments the macOS bundle build number. Build each archive on its target platform.

By default, `make dmg` packages an ad hoc-signed app. To distribute it publicly outside the App Store, run `make signed-dmg`, then submit the signed DMG to Apple for notarization manually. The target automatically uses the only valid Developer ID Application identity in your keychain. If more than one exists, list them with `security find-identity -v -p codesigning` and pass the desired name or hash as `SIGN_IDENTITY`.

## Common keyboard shortcuts

Open **Settings → Shortcuts** for the complete fterm shortcut reference for your platform, including text fields, terminal search, and tmux.

| Action | macOS | Linux |
| --- | --- | --- |
| New window / tab | `⌘N` / `⌘T` | `Ctrl+Shift+N` / `Ctrl+Shift+T` |
| Split right / down | `⌘D` / `⌘⇧D` | `Ctrl+Shift+D` / `Ctrl+Shift+Alt+D` |
| Close the active pane | `⌘W` | `Ctrl+Shift+W` |
| Search the active pane | `⌘F` | `Ctrl+Shift+F` |
| Show keyboard hints for workspaces, tabs, groups, tmux sessions, and split panes (change in Settings → Shortcuts) | `⌘⇧J` | `Ctrl+Shift+J` |
| Open Settings | `⌘,` | `Ctrl+Shift+,` |
| Copy / paste | `⌘C` / `⌘V` | `Ctrl+Shift+C` / `Ctrl+Shift+V` |

Runtime errors such as SSH disconnections appear in a dialog. Drag to select text and use the copy shortcut to copy the selection, or the full message if nothing is selected. **Copy** always copies the full message. Press Esc to dismiss it. `Shift` + right-click text in the sidebar, menus, settings, or dialogs to copy it.

Drag to select text, double-click to select a word, or double-click and drag to select whole words. Releasing the left mouse button copies the selected text to the clipboard. Middle-click to paste. If a program such as Vim has captured the mouse, hold `Shift` to select or paste in fterm.

Hover over a link to check its actual target, then **⌘-click** on macOS or **Ctrl-click** on Linux to open it. HTTP, HTTPS, mailto and OSC 8 links are supported. Local workspaces also recognize existing files and directories, including `~/`, relative paths and `src/main.rs:42` (opens the file, not the line). SSH workspaces never open local paths. Hold `Shift` to select instead.

On both platforms, press `Ctrl+B` followed by an arrow key to switch tmux panes, or press `Ctrl+B` followed by `%` or `"` to split right or down, respectively.

See **Settings → About**, or **fterm → About fterm** in the macOS menu bar, for the version, license, GitHub repository, and **Report an issue** link. For more details on behavior and implementation, see the [specification (in Chinese)](SPEC.md).

## License

fterm is released under the [AGPL-3.0-only](LICENSE) license. It uses more than WarpUI: it also compiles the vertical tab layout, tab grouping, split tree, and ANSI palettes directly from the [Warp application source](vendor/warp/app/src/). The build includes dependencies such as [sum_tree](vendor/warp/crates/sum_tree/Cargo.toml) that inherit the [Warp workspace's AGPL-3.0-only license](vendor/warp/Cargo.toml). Although WarpUI itself is MIT-licensed, the complete app includes AGPL code and cannot be distributed under MIT alone. The `-only` suffix means version 3 applies, with no automatic option to use a later version.

Third-party components retain their respective licenses, including [WarpUI (MIT)](vendor/warp/LICENSE-MIT) and [Alacritty (Apache-2.0 / MIT)](vendor/alacritty/). When distributing binaries, provide recipients with the corresponding source code as required by the AGPL and retain third-party license notices.
