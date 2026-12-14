# fterm

[English](README.md) | 简体中文

<img src="assets/fterm.png" alt="fterm 应用图标" width="128">

fterm 是一款面向 macOS 和 Linux（原生 Wayland）的本地终端，使用 WarpUI 构建界面，以 Alacritty 作为终端核心。默认打开本地 Shell，也可在同一窗口中使用 tmux 会话。无需登录，没有 AI Agent、云服务或遥测。

## 为什么叫 fterm？

`f` 取自玛丽·雪莱的《科学怪人》（*Frankenstein*），`term` 是 *terminal*（终端）的缩写。这个名字是对小说的致敬：fterm 把 WarpUI 的界面和 Alacritty 的终端核心「缝合」在一起。

## 功能

- **纵向标签**：在可折叠的侧栏中搜索、分组和拖拽排序，右键可新建命名标签。
- **嵌套分屏**：每个窗格运行独立的 Shell，可拖动分隔线调整大小。
- **终端查找**：在当前窗格的屏幕内容和滚动历史中搜索。
- **实验性 tmux 模式**：在同一窗口中切换多个会话，使用 fterm 的原生侧栏、标签和分屏，不显示嵌套的 tmux 界面。
- **本地设置**：可配置主题、等宽字体、字号、行距和启动 Shell。应用自身无需联网运行。

## tmux 模式（实验性）

安装 tmux 3.8 后，点击侧栏顶部的会话选择器，选择 **New tmux Session…**。也可以在这里切换到其他 tmux 会话或 **Local Terminal**，无需打开新窗口。Ubuntu 24.04 自带的 tmux 3.4 缺少此模式依赖的 `capture-pane -L`。

| tmux | fterm 中的对应项 |
| --- | --- |
| Session（会话） | 侧栏选择器中的一项；切换会话会切换整组标签 |
| Window（窗口） | 一个侧栏标签，例如 `API (5 panes)` |
| Pane（窗格） | 标签内的一个分屏窗格 |

tmux 窗口名 `项目 :: API` 会显示为「项目」组下的 `API` 标签，只识别第一个两侧带空格的 ` :: `。把标签拖到另一个组的标题上，会更新 tmux 窗口名，重连时按名称恢复分组。

fterm 使用独立的 `fterm` socket，不影响默认 tmux server。可从命令行创建、列出或连接会话：

```sh
fterm --tmux "Project A"
tmux -L fterm list-sessions
tmux -L fterm attach -t '=Project A'
```

退出 fterm 只断开连接，不结束 tmux 会话。下次启动会尝试重连退出时正在使用的会话；如果会话已不存在（例如系统重启后），就打开一个新的本地终端。本地终端的标签、分组、分屏和工作目录不会跨重启恢复，Shell 自己的命令历史不受影响。

## 从源码运行

两个平台都需要 Rust，首次构建需要下载 Cargo 依赖。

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
| `make release` | 构建优化版本 |
| `make bundle` | macOS：构建并打包 `.app`，完成后输出应用路径 |
| `make dmg` | macOS：构建安装镜像 `target/fterm.dmg`，打开后可将 fterm 拖到「应用程序」 |

默认使用 ad hoc 签名打包应用。若要在 App Store 之外公开分发，请运行 `make dmg SIGN_IDENTITY='Developer ID Application: 证书名称 (TEAMID)'`，为应用和 DMG 签名，再手动提交 Apple 公证。

## 常用快捷键

| 操作 | macOS | Linux |
| --- | --- | --- |
| 新建窗口 / 标签 | `⌘N` / `⌘T` | `Ctrl+Shift+N` / `Ctrl+Shift+T` |
| 向右 / 向下分屏 | `⌘D` / `⌘⇧D` | `Ctrl+Shift+D` / `Ctrl+Shift+Alt+D` |
| 关闭当前窗格 | `⌘W` | `Ctrl+Shift+W` |
| 在当前窗格中查找 | `⌘F` | `Ctrl+Shift+F` |
| 打开设置 | `⌘,` | `Ctrl+Shift+,` |
| 复制 / 粘贴 | `⌘C` / `⌘V` | `Ctrl+Shift+C` / `Ctrl+Shift+V` |

在终端里双击选词并自动复制到剪贴板，中键点击窗格可粘贴剪贴板内容。双击后拖动可按词扩选，再用快捷键或右键 **Copy** 复制扩选后的内容。若 Vim 等程序接管了鼠标，按住 `Shift` 双击或中键点击可在 fterm 内执行对应操作。

两个平台都可用 `Ctrl+B` 再按方向键切换 tmux 窗格，或再按 `%` / `"` 向右 / 向下分屏。

从 **Settings → About** 或 macOS 菜单栏的 **fterm → About fterm** 可查看版本和许可证。更多交互与实现细节见 [SPEC.md](SPEC.md)。

## 许可证

fterm 以 [AGPL-3.0-only](LICENSE) 发布，因为它不只使用 WarpUI，还直接编译了 [Warp 应用源码](vendor/warp/app/src/)中的纵向标签布局、标签分组、分屏树和 ANSI 调色板。构建也会引入 [sum_tree](vendor/warp/crates/sum_tree/Cargo.toml) 等继承 [Warp 工作区 AGPL-3.0-only 许可](vendor/warp/Cargo.toml)的依赖。因此，虽然 WarpUI 本身使用 MIT 许可，包含这些 AGPL 代码的完整应用不能仅按 MIT 许可分发。`-only` 表示适用 AGPL 第 3 版，不包含自动采用后续版本的许可。

第三方组件保留各自的许可证，包括 [WarpUI（MIT）](vendor/warp/LICENSE-MIT) 和 [Alacritty（Apache-2.0 / MIT）](vendor/alacritty/)。分发二进制时，请按 AGPL 要求向接收者提供对应源码，并保留第三方许可声明。
