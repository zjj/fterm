# fterm

[English](README.md) | 简体中文

<img src="assets/fterm.png" alt="fterm 应用图标" width="128">

fterm 是一款面向 macOS 和 Linux（原生 Wayland）的终端工作区，使用 WarpUI 构建界面，以 Alacritty 作为终端核心，本地和 SSH 终端默认通过 tmux 持久化。无需应用登录，没有 AI Agent、云服务或遥测。

![macOS 上的 fterm：左侧是纵向标签，右侧三个窗格分别显示开发服务、测试和日志](assets/app.png)

## 为什么叫 fterm？

`f` 取自玛丽·雪莱的《科学怪人》（*Frankenstein*），`term` 是 *terminal*（终端）的缩写。这个名字是对小说的致敬：fterm 把 WarpUI 的界面和 Alacritty 的终端核心「缝合」在一起。

## 功能

- **持久化终端**：使用 tmux 时，关闭窗口或退出 fterm 不会中断任务。重连后仍使用 fterm 的侧栏、标签和分屏，无需进入嵌套的 tmux 界面。
- **纵向标签**：在可折叠的侧栏中搜索、分组和拖拽排序，点击 `+` 可新建命名标签。
- **嵌套分屏**：每个窗格运行独立的 Shell，可拖动分隔线调整大小。
- **终端查找**：在当前窗格的屏幕内容和滚动历史中搜索。
- **后台响铃**：后台标签收到响铃时，在标签或折叠的上级行显示未读圆点。切到前台查看后清除。可在 **Settings → Window → Notify when a background terminal rings** 开启系统通知；每个标签未读期间只通知一次，点击通知返回对应标签。
- **本地设置**：点击侧栏底部的齿轮配置主题、等宽字体、字号、行距和启动 Shell。旁边的时钟显示本机日期和时间（`YYYY-MM-DD HH:MM`）。应用自身无需联网运行。

## 键盘提示：不用鼠标，直接跳转

macOS 按 **`⌘⇧J`**，Linux 按 **`Ctrl+Shift+J`**，可见的工作区、标签、分组、tmux 会话和分屏窗格就会显示字母提示。输入目标的完整提示即可执行对应操作，不用按回车。**View options** 旁的侧栏开关也会显示提示，方便收起侧栏给终端腾出空间；收起后再次进入提示模式，就能用提示键展开。

![同一个 fterm 窗口开启键盘提示后，黄色 A–C 标出侧栏条目，D–F 标出分屏窗格](assets/keyboard-hints.png)

按 **Backspace** 撤回上一个字母，按 **Esc** 或再次按快捷键退出。提示模式下的按键不会发送给 Shell。可在 **Settings → Shortcuts → Show keyboard hints** 修改快捷键。

## 工作区

点击 **New Workspace…** 或 **Workspaces** 右侧的 `+`，选择 **Local** 或 **Remote (SSH)**，输入名称。远程工作区还需填写主机或 SSH 配置别名，用户名和端口留空时沿用 OpenSSH 配置。按 Tab 切换字段，回车创建。

在 **Working Directory** 中设置新终端和新 tmux 会话的默认启动目录。可填写绝对路径、`~` 或以 `~/` 开头的路径；留空使用目标用户的主目录。点击文件夹按钮可浏览本地或远程主机上的目录，保存的路径会显示在工作区名称旁。

在工作区的 `+` 菜单或空态中选择 **New Terminal**。**New Terminal with Name…** 只为新标签命名，不另外创建 tmux 会话。两个入口都遵循[会话持久化设置](#持久化终端)。切换工作区不会中断后台终端。

右键点击工作区标题或边框内的空白处可查看工作区信息和管理操作。选择 **Edit Workspace…** 可修改名称或默认启动目录。工作区新终端（包括自动 tmux 会话中的新标签）使用更新后的目录，不影响现有终端、SSH 连接或 tmux 会话。

在同一菜单选择 **Delete Workspace** 可删除未使用的工作区。SSH 未连接时无需重连，只删除本地配置和恢复记录。远端 tmux 会话仍会运行，但重新创建工作区会使用新的 socket，不会自动发现原会话。

右键工作区、普通终端或 tmux 会话，可在各自同类条目中上移、下移。tmux 会话在存活期间自带排序信息，无需改名；普通终端的顺序只在当前窗口保留。

### 远程工作区（SSH）

创建或打开远程工作区时，系统 OpenSSH 使用已有 SSH 配置、密钥和 Agent，需交互时才弹出认证框。macOS 的内置认证框默认遮挡密码，可点眼睛显示或重新隐藏；若使用外部 `SSH_ASKPASS` 助手，则由助手决定界面。Linux 可按需安装 SSH askpass 助手。fterm 不保存密码或密钥口令。断线后点 **Retry** 可重新连接工作区，恢复仍在运行的当前 tmux 会话，不会重复新建终端或传输文件。上传中断且无法清理时，错误提示会列出需要检查的远端路径。

同一个应用窗口内，工作区的普通终端和 tmux 共用 SSH 连接。fterm 启动时不主动连接 SSH；打开远程工作区后才建立连接或恢复会话。

## 持久化终端

**Settings → Shell → Session Persistence** 默认为 **Automatic**。**New Terminal** 使用实际运行 Shell 的主机上的 tmux（推荐 3.8）。SSH 工作区需要在远端安装 tmux，并让非交互 SSH 命令能够找到它。

只有确认找不到 tmux 时，fterm 才会在同一主机打开普通 Shell 并提示。其他 tmux 或 SSH 错误会显示原因，不会静默切换。选择 **Disabled** 可让新终端默认使用普通 Shell；只想临时开一个，可在工作区的 `+` 菜单选择 **Advanced → New Plain Terminal**。现有终端和恢复记录不会受影响；在已有终端内新增标签或分屏会沿用当前类型。`-e` / `--command` 仍在独立的临时普通终端中执行指定命令。

每个工作区使用独立的 tmux socket，不占用 tmux 的默认 socket。第一个持久化标签会启动该工作区的默认会话，之后每次 **New Terminal** 只增加一个标签。默认会话的标签直接显示在工作区下。会话仍在运行但尚未连接时，选择 **Connect Persistent Terminals** 可重连而不新增标签。

| tmux | fterm 中的对应项 |
| --- | --- |
| Session（会话） | 默认会话不单独占一行。用 **Advanced → New tmux Session…** 创建的命名会话单独显示，连接后有自己的 `+` 菜单。 |
| Window（窗口） | 一个标签，显示在工作区或所属命名会话下。 |
| Pane（窗格） | 标签内的一个分屏窗格 |

右键点击标签可创建分组。tmux 窗口名 `项目 :: API` 会显示为「项目」组下的 `API` 标签，只识别第一个两侧带空格的 ` :: `。把标签拖到另一个组的标题上，会更新 tmux 窗口名，重连时按名称恢复分组。

### 关闭与恢复

关闭应用窗口或退出 fterm 只断开客户端，tmux 任务继续运行。主动关闭标签或窗格则会结束对应的 tmux window 或 pane。

退出 fterm 或关闭最后一个应用窗口时，fterm 记录各窗口当前显示的 tmux 会话。下次启动时，客户端会重连已记录的本地会话；已记录的 SSH 会话要等你打开对应工作区才会重连。如果本地 tmux 已没有会话（例如电脑重启后），fterm 会在原工作区显示说明和 **New Terminal** 按钮，不弹出重试框，也不自动启动 Shell。其他恢复失败仍会提示，不自动创建替代会话。

没有恢复记录时，如果首个工作区是本地工作区，fterm 直接连接其中按侧栏顺序排第一的已有 tmux 会话，不新增标签。如果没有会话，就保留空态，等你手动打开终端。

连接或重连时，本地和远程窗格都能从 tmux 恢复最近至多 10,000 行已保留的历史。备用屏幕或历史读取失败时只恢复可见画面。这不是磁盘备份，原 tmux 服务端和会话必须仍在运行。普通终端不会在 fterm 退出后恢复，Shell 自己的命令历史不受影响。

### 兼容旧版 `--tmux`

使用持久化终端不需要传 `--tmux`。这个参数用于在原有的 `fterm` socket 上创建或重连命名会话，与常规工作区分开：

```sh
fterm --tmux "Project A"
tmux -L fterm list-sessions
tmux -L fterm attach -t '=Project A'
```

## 从源码运行

两个平台都需要 Rust，首次构建需要下载 Cargo 依赖。tmux 是持久化功能的运行时依赖，构建 fterm 和使用普通终端不需要 tmux。

- **macOS**：需要完整的 Xcode 和 Metal Toolchain。
- **Linux**：需要原生 Wayland 会话（不支持 X11/XWayland）、支持 EGL 离屏上下文的 OpenGL 驱动，以及 WarpUI 使用的 Vulkan 或 OpenGL ES 驱动。字体从系统 Fontconfig 自动发现，使用已安装的无衬线和等宽字体，不需要单独设置 `FONTCONFIG_FILE`。以 Debian/Ubuntu 为例：

  ```sh
  sudo apt install build-essential cmake pkg-config libclang-dev libfontconfig1-dev \
    libfreetype-dev libwayland-dev libxkbcommon-dev libegl1 libgl1 \
    libgles2 libvulkan1 mesa-vulkan-drivers
  ```

  Linux 的系统剪贴板沿用 WarpUI，需要合成器支持 Wayland 的 `ext-data-control` 或 `wlr-data-control`。

在仓库根目录执行：

```sh
make
./target/debug/fterm
```

Linux Wayland 下，可用 `./target/debug/fterm --borderless` 启动，不显示原生标题栏，也不进入全屏。同一次启动打开的所有窗口均生效；合成器绘制的边框和焦点高亮仍由合成器配置。

| 命令 | 用途 |
| --- | --- |
| `make test` | 运行库测试 |
| `make test-gui` | 运行当前平台的 GUI 测试（需要 macOS 图形会话或原生 Wayland 会话） |
| `make check-native` | 构建、运行库测试及使用独立 tmux 目录的 GUI 测试，最后运行四窗格基准。需要 tmux 和图形会话。 |
| `make release` | 构建优化版本 |
| `make bundle` | macOS：构建并打包 `.app`，完成后输出应用路径 |
| `make dmg` | macOS：构建安装镜像 `target/fterm-<版本>-macos-<架构>.dmg`，打开后可将 fterm 拖到「应用程序」 |
| `make signed-dmg` | macOS：构建同名镜像，用 Developer ID 为应用和 DMG 签名 |
| `make tar.gz` | Linux：构建 `target/fterm-<版本>-linux-<架构>.tar.gz`，包含可执行文件、文档和许可证 |

准备发布时，运行 `sh bump-version.sh 0.5.2`（替换为下一版本号）并提交改动。脚本会更新 Cargo 版本、锁文件和规格文档，并递增 macOS 构建号。在各自的目标平台上打包。

`make dmg` 默认打包使用 ad hoc 签名的应用。若要在 App Store 之外公开分发，请运行 `make signed-dmg`，再手动将签名后的 DMG 提交 Apple 公证。该目标自动使用钥匙串中唯一有效的 Developer ID Application 签名身份。有多个时，可用 `security find-identity -v -p codesigning` 列出身份，通过 `SIGN_IDENTITY` 指定所需的名称或哈希。

## 常用快捷键

在 **Settings → Shortcuts** 可查看当前平台的完整 fterm 快捷键列表，包括文本输入、终端查找和 tmux 操作。

| 操作 | macOS | Linux |
| --- | --- | --- |
| 新建窗口 / 标签 | `⌘N` / `⌘T` | `Ctrl+Shift+N` / `Ctrl+Shift+T` |
| 向右 / 向下分屏 | `⌘D` / `⌘⇧D` | `Ctrl+Shift+D` / `Ctrl+Shift+Alt+D` |
| 关闭当前窗格 | `⌘W` | `Ctrl+Shift+W` |
| 在当前窗格中查找 | `⌘F` | `Ctrl+Shift+F` |
| 显示键盘提示（侧栏开关、工作区、标签、分组、tmux 会话、分屏窗格，可在 Settings → Shortcuts 修改） | `⌘⇧J` | `Ctrl+Shift+J` |
| 打开设置 | `⌘,` | `Ctrl+Shift+,` |
| 复制 / 粘贴 | `⌘C` / `⌘V` | `Ctrl+Shift+C` / `Ctrl+Shift+V` |

SSH 断线等运行错误会弹窗提示。拖选文字后使用复制快捷键可复制选区，不选则复制全文。**Copy** 始终复制整条消息，按 Esc 关闭。要复制侧栏、菜单、设置或弹窗中的文字，按住 `Shift` 并右键点击文字即可。

在终端里拖动选择文本、双击选词或双击后拖动按词扩选。松开左键时自动复制选中的文本，点击中键即可粘贴。若 Vim 等程序接管了鼠标，按住 `Shift` 可在 fterm 内选择文本或中键粘贴。

悬停查看链接的实际目标，按住 **⌘**（macOS）或 **Ctrl**（Linux）单击即可打开。支持 HTTP、HTTPS、mailto 和 OSC 8 链接。本地工作区还会识别存在的文件和目录，包括 `~/`、相对路径和 `src/main.rs:42`（只打开文件，不定位行号）。按住 `Shift` 优先选择文本。

在 fterm 的 SSH 工作区中，悬停在纯文本绝对路径上会用 SFTP 核对它是不是配置主机上的文件。确认后显示下划线和 `主机:/路径`；悬停本身不会打开或传输文件。

右键点击 SSH 终端，在菜单底部选择 **Upload File…** 上传或 **Download File…** 下载。悬停确认文件、出现下划线后，靠上的 **Download This File…** 直接打开保存位置。右键尚未确认的绝对路径时，底部的 **Download File…** 仍可在源文件页预选该文件。

内置选择器支持用 ↑/↓ 和回车浏览，双击源文件可直接进入下一步。**Go to…**（macOS `⌘L` / Linux `Ctrl+L`）在源文件页可粘贴文件或目录路径，在目标页可粘贴目录路径。目标页用 Tab 在列表与文件名之间切换，**Save as** 实时显示最终路径，**Change Source…** 可返回重选源文件。传输复用现有 SSH 连接，显示进度、可取消，不覆盖已有文件。普通 SSH 终端和远程 tmux 窗格均支持；不识别手动 SSH 或二次跳转。

从文件管理器把文件或文件夹拖进本地终端，可插入已转义的绝对路径，不会自动回车。拖一个文件或文件夹进 fterm 的 SSH 终端，会先显示待上传项和远程目标。可在 **To** 输入远端绝对路径或 `~/` 路径，也可点 **To** 旁的文件夹图标选择同一台 SSH 主机上的目录，不改变文件名或文件夹名。手动输入以 `/` 结尾时保留原名。选完目录只更新 **To**，点击 **Upload** 才通过 SFTP 上传。tmux 默认使用落点窗格的当前目录，普通 SSH 使用工作区启动目录（默认远端主目录）。文件夹会递归上传，包含空子目录，不跟随符号链接或复制特殊文件；传输显示进度、可取消，不合并同名目录。

两个平台都可用 `Ctrl+B` 再按方向键切换 tmux 窗格，或再按 `%` / `"` 向右 / 向下分屏。

从 **Settings → About** 或 macOS 菜单栏的 **fterm → About fterm** 可查看版本和许可证，也可打开 GitHub 仓库或通过 **Report an issue** 提交问题。更多交互与实现细节见 [SPEC.md](SPEC.md)。

在 **Settings → About** 或 macOS 的 **fterm** 菜单中选择 **Check for Updates…** 可手动检查，结果显示在 **Settings → About**。开启 **Automatically check for updates** 后，应用在后台最多每天查询一次 GitHub Releases，默认关闭。发现新版后点 **View Release** 打开 GitHub，下载和安装由用户完成。

## 许可证

fterm 以 [AGPL-3.0-only](LICENSE) 发布，因为它不只使用 WarpUI，还直接编译了 [Warp 应用源码](vendor/warp/app/src/)中的纵向标签布局、标签分组、分屏树和 ANSI 调色板。构建也会引入 [sum_tree](vendor/warp/crates/sum_tree/Cargo.toml) 等继承 [Warp 工作区 AGPL-3.0-only 许可](vendor/warp/Cargo.toml)的依赖。因此，虽然 WarpUI 本身使用 MIT 许可，包含这些 AGPL 代码的完整应用不能仅按 MIT 许可分发。`-only` 表示适用 AGPL 第 3 版，不包含自动采用后续版本的许可。

第三方组件保留各自的许可证，包括 [WarpUI（MIT）](vendor/warp/LICENSE-MIT) 和 [Alacritty（Apache-2.0 / MIT）](vendor/alacritty/)。分发二进制时，请按 AGPL 要求向接收者提供对应源码，并保留第三方许可声明。
