# fterm

English | [简体中文](README.zh-CN.md)

<img src="assets/fterm.png" alt="fterm app icon" width="128">

fterm is a terminal workspace for macOS and Linux (native Wayland). It combines WarpUI's interface and Alacritty's terminal core with tmux for persistent sessions by default, both locally and over SSH. No app sign-in, AI agents, cloud services, or telemetry.

![fterm on macOS with vertical tabs and three terminal panes for a dev server, tests, and logs](assets/app.png)

## Why fterm?

The `f` comes from Mary Shelley's *Frankenstein*, and `term` is short for *terminal*. The name is a nod to the novel: fterm stitches WarpUI's interface together with Alacritty's terminal core.

## Features

- **Persistent terminals**: With tmux, close a window or quit fterm without stopping your tasks. Reconnect to the same tabs and panes using fterm's interface, without a nested tmux UI.
- **Vertical tabs**: Search, group, and drag tabs to reorder them in a collapsible sidebar. Click `+` to create a named tab.
- **Nested splits**: Each pane runs its own shell. Drag the dividers to resize panes.
- **Terminal search**: Search the active pane's screen contents and scrollback.
- **Background bells**: A dot marks an unread tab or its collapsed parent. Bring the tab to the foreground to clear it. Enable **Settings → Window → Notify when a background terminal rings** for one desktop notification per unread tab. Click the notification to return to that tab.
- **Local settings**: Click the gear at the bottom of the sidebar to choose a theme, monospace font, font size, line spacing, and startup shell. The clock beside it shows the local date and time (`YYYY-MM-DD HH:MM`). The app itself works offline.

## Keyboard hints: jump without the mouse

Press **`⌘⇧J`** on macOS or **`Ctrl+Shift+J`** on Linux to label visible workspaces, tabs, groups, tmux sessions, and split panes. Type the full label to activate its target without pressing Enter. The sidebar toggle next to **View options** also gets a label so you can give the terminal more space. After collapsing the sidebar, enter hint mode again to label the expand button.

![The same fterm window with yellow keyboard hints A–C on sidebar rows and D–F on split panes](assets/keyboard-hints.png)

Use **Backspace** to undo the last letter, or press **Esc** or the shortcut again to exit. Hint keystrokes never reach the shell. To change the binding, open **Settings → Shortcuts → Show keyboard hints**.

## Workspaces

Click **New Workspace…** or `+` next to **Workspaces**, choose **Local** or **Remote (SSH)** and enter a name. For SSH, enter a host or SSH config alias. Leave user and port blank to use OpenSSH defaults. Use Tab to move between fields and Return to create.

Set **Working Directory** to choose where new terminals and tmux sessions start. Use an absolute path, `~`, or a path starting with `~/`; leave it blank for the target user's home directory. The folder button lets you browse on the local or remote host, and the saved directory appears next to the workspace name.

Choose **New Terminal** from the workspace's `+` menu or the empty workspace view. **New Terminal with Name…** names the tab, not a separate tmux session. Both follow the [Session Persistence](#persistent-terminals) setting. Switching workspaces keeps background terminals running.

Right-click a workspace header or blank space inside its border for workspace details and management actions. Choose **Edit Workspace…** to change the name or default directory. New workspace terminals use the updated directory, including new tabs in the automatic tmux session. Running terminals, SSH connections, and tmux sessions are unchanged.

Choose **Delete Workspace** to remove an unused workspace. A disconnected SSH workspace can be removed without reconnecting. This deletes only its local configuration and restore records. Remote tmux sessions keep running, but recreating the workspace gives it a new socket and won't rediscover those sessions.

Right-click a workspace, terminal, or tmux session to move it up or down among its peers. A tmux session carries its own order while it exists, without changing its name; ordinary terminal order lasts for the current window.

### Remote (SSH)

Creating or opening a remote workspace connects through system OpenSSH. It uses your SSH config, keys and agent. When input is needed, OpenSSH opens an authentication dialog. The built-in macOS dialog hides the password by default; click the eye to show or hide it. An external `SSH_ASKPASS` helper supplies its own dialog. On Linux, install one if needed. Passwords and passphrases are not saved by fterm. Cancel and click the folder to retry.

Within an app window, plain terminals and tmux share the workspace's SSH connection. fterm does not connect over SSH at startup; open the remote workspace to connect or resume its saved session. After a disconnect, **Retry** reconnects to that workspace and reattaches the active tmux session if it still exists. It does not repeat a pending terminal creation or file transfer. If an interrupted upload cannot be cleaned up, the error identifies the remote path to check.

## Persistent terminals

**Settings → Shell → Session Persistence** defaults to **Automatic**. **New Terminal** uses tmux on the host where the shell runs. Install tmux there (3.8 recommended); for SSH workspaces, it must be available to non-interactive commands on the remote host.

If fterm confirms that tmux is missing, it opens a plain shell on that same host and shows a notice. Other tmux or SSH failures are reported rather than silently switching backends. Choose **Disabled** to default to plain shells, or **Advanced → New Plain Terminal** in the workspace's `+` menu to open just one. Existing terminals and restore records are unaffected; adding a tab or split from an existing terminal keeps its backend. `-e` / `--command` still runs an explicit command in a temporary plain terminal.

Each workspace has a dedicated tmux socket, separate from the default tmux socket. The first persistent tab starts the workspace's default session, and each subsequent **New Terminal** adds a tab to it. Its tabs appear directly under the workspace. If that session is still running but not connected, choose **Connect Persistent Terminals** to reconnect without adding a tab.

| tmux | In fterm |
| --- | --- |
| Session | The workspace's default session has no separate row. Sessions created with **Advanced → New tmux Session…** appear as named rows with their own `+` menu when connected. |
| Window | A tab directly under the workspace for the default session, or under its named session. |
| Pane | A split pane within a tab |

Right-click a tab to create a group. A tmux window named `Project :: API` appears as the `API` tab in the `Project` group. Only the first ` :: ` separator, with spaces on both sides, is recognized. Dragging a tab onto another group's header updates the tmux window name. On reconnect, fterm restores groups from those names.

### Reconnect and recovery

Closing an app window or quitting fterm disconnects the client and leaves tmux tasks running. Closing a tab or pane instead ends the corresponding tmux window or pane.

When you quit or close the last app window, fterm records the active tmux session in each window, if any. On launch it reconnects the recorded local sessions; saved SSH sessions wait until you open their workspace. If local tmux has no sessions left, for example after a reboot, fterm shows an explanation and a **New Terminal** button in the original workspace instead of a retry dialog. No shell starts until you request one. Other restore failures are still reported and never automatically create a replacement session.

With nothing saved to restore, if the first workspace is local, fterm attaches to its first existing tmux session in sidebar order without adding a tab. If there is no session, it leaves the workspace empty until you open a terminal.

On connect or reconnect, each pane restores up to 10,000 recent lines retained by tmux, locally or over SSH. Alternate-screen programs and failed history captures restore only the visible screen. This is not a disk backup: the original tmux server and session must still be running. Plain terminals are not restored after fterm exits. Your shell's own command history is unaffected.

### Legacy `--tmux` option

You do not need `--tmux` for persistent terminals. It creates or reconnects to a named session on the original `fterm` socket for compatibility, separate from regular workspaces:

```sh
fterm --tmux "Project A"
tmux -L fterm list-sessions
tmux -L fterm attach -t '=Project A'
```

## Build and run from source

Both platforms require Rust. The first build downloads Cargo dependencies. tmux is needed at runtime for persistence, not to build fterm or run plain terminals.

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
| `make check-native` | Build, run library and GUI tests with an isolated GUI tmux directory, then benchmark four panes. Requires tmux and a graphical session. |
| `make release` | Build an optimized binary |
| `make bundle` | macOS: build the `.app` bundle and print its path |
| `make dmg` | macOS: create `target/fterm-<version>-macos-<arch>.dmg`; open it and drag fterm to Applications to install |
| `make signed-dmg` | macOS: create the same image and sign both the app and the DMG with Developer ID |
| `make tar.gz` | Linux: create `target/fterm-<version>-linux-<arch>.tar.gz` with the executable, documentation, and licenses |

CI builds and runs library tests on macOS and Linux, and compiles the GUI tests and benchmark. Before release, run `make check-native` on both desktops. Live SSH and SFTP checks require a [dedicated test host](SPEC.md#ssh-验收).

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
| Show keyboard hints for the sidebar toggle, workspaces, tabs, groups, tmux sessions, and split panes (change in Settings → Shortcuts) | `⌘⇧J` | `Ctrl+Shift+J` |
| Open Settings | `⌘,` | `Ctrl+Shift+,` |
| Copy / paste | `⌘C` / `⌘V` | `Ctrl+Shift+C` / `Ctrl+Shift+V` |

Runtime errors such as SSH disconnections appear in a dialog. Drag to select text and use the copy shortcut to copy the selection, or the full message if nothing is selected. **Copy** always copies the full message. Press Esc to dismiss it. `Shift` + right-click text in the sidebar, menus, settings, or dialogs to copy it.

Drag to select text, double-click to select a word, or double-click and drag to select whole words. Releasing the left mouse button copies the selected text to the clipboard. Middle-click to paste. If a program such as Vim has captured the mouse, hold `Shift` to select or paste in fterm.

Hover over a link to check its actual target, then **⌘-click** on macOS or **Ctrl-click** on Linux to open it. HTTP, HTTPS, mailto and OSC 8 links are supported. Local workspaces also recognize existing files and directories, including `~/`, relative paths and `src/main.rs:42` (opens the file, not the line). Hold `Shift` to select instead.

In an fterm SSH workspace, hovering over a plain-text absolute path checks via SFTP whether it is a file on the configured host. Confirmed files are underlined and show `host:/path`; hovering alone never transfers or opens a file.

Right-click an SSH terminal and choose **Upload File…** or **Download File…** at the bottom of its menu. If the file under the pointer is underlined after hover, **Download This File…** appears near the top and opens the destination directly. An unverified absolute path can still be preselected on the source step of **Download File…**.

Use ↑/↓ and Return to browse, or double-click a source file to continue. **Go to…** (`⌘L` / `Ctrl+L` on Linux) accepts a pasted file or folder path on the source step and a folder path on the destination step. On the destination step, use Tab to switch between the list and the filename, review the full **Save as** path, or choose **Change Source…** to go back. Transfers reuse the SSH connection, show progress, support cancellation, and never overwrite an existing destination. This works in plain SSH terminals and remote tmux panes, not in manual or nested SSH sessions.

Drop files or folders from the file manager onto a local terminal to insert shell-quoted absolute paths without pressing Return. On an fterm SSH terminal, dropping one file or folder shows the item and its remote destination. Edit **To** using an absolute path or a path starting with `~/`, or click the folder icon beside **To** to choose a folder on that SSH host without changing the item name. Ending a typed path with `/` keeps the original name. Choosing a folder only updates **To**; click **Upload** to start the SFTP transfer. The default destination is the target tmux pane's current directory, or the workspace's starting directory (remote home by default) for a plain SSH terminal. Folder uploads include empty subfolders and reject symbolic links and special files. Transfers show progress, can be cancelled, and don't merge with an existing folder.

On both platforms, press `Ctrl+B` followed by an arrow key to switch tmux panes, or press `Ctrl+B` followed by `%` or `"` to split right or down, respectively.

See **Settings → About**, or **fterm → About fterm** in the macOS menu bar, for the version, license, GitHub repository, and **Report an issue** link. For more details on behavior and implementation, see the [specification (in Chinese)](SPEC.md).

Use **Check for Updates…** in **Settings → About** or in the macOS **fterm** menu. Either starts a manual check and shows the result in **Settings → About**. Turn on **Automatically check for updates** to check GitHub Releases in the background at most once every 24 hours. This is off by default. **View Release** opens GitHub so you can download and install the update yourself.

## License

fterm is released under the [AGPL-3.0-only](LICENSE) license. It uses more than WarpUI: it also compiles the vertical tab layout, tab grouping, split tree, and ANSI palettes directly from the [Warp application source](vendor/warp/app/src/). The build includes dependencies such as [sum_tree](vendor/warp/crates/sum_tree/Cargo.toml) that inherit the [Warp workspace's AGPL-3.0-only license](vendor/warp/Cargo.toml). Although WarpUI itself is MIT-licensed, the complete app includes AGPL code and cannot be distributed under MIT alone. The `-only` suffix means version 3 applies, with no automatic option to use a later version.

Third-party components retain their respective licenses, including [WarpUI (MIT)](vendor/warp/LICENSE-MIT) and [Alacritty (Apache-2.0 / MIT)](vendor/alacritty/). When distributing binaries, provide recipients with the corresponding source code as required by the AGPL and retain third-party license notices.
